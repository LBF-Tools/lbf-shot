// SPDX-License-Identifier: MIT
//! Hidden main window: tray icon, global hotkey, OCR results.

use crate::capture::Image;
use crate::ocr::OcrError;
use crate::overlay::{self, Mode};
use crate::{MSG_OCR_DONE, MSG_SCROLL_DONE, TOOL, WINDOW_CLASS, pin};
use lbf_core::{AppPaths, settings as cfg};
use lbf_i18n::{Arg, tr, tr_args};
use lbf_ui::dialogs::{self, Icon};
use lbf_ui::hotkey::{self, Hotkey};
use lbf_ui::layout::Rect;
use lbf_ui::tray::{self, TrayIcon};
use lbf_ui::window::{self, WindowSpec};
use lbf_ui::{Ctl, EditOpts, Flow, Handler, Win};
use lbf_win::registry::{HKEY_CURRENT_USER, RegKey};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{LPARAM, WPARAM};

const MSG_TRAY: u32 = lbf_ui::WM_TOOL + 1;
const MSG_START: u32 = lbf_ui::WM_TOOL + 2;
const HOTKEY_ID: i32 = 1;
const TIMER_TRAY: usize = 1;
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "LBF Shot";
const FALLBACK_HOTKEYS: [&str; 3] = ["PrintScreen", "Ctrl+PrintScreen", "Win+Alt+S"];

const M_REGION: u16 = 900;
const M_SCREEN: u16 = 901;
const M_OCR: u16 = 902;
const M_SCROLL: u16 = 906;
const M_PINS: u16 = 903;
const M_AUTOSTART: u16 = 904;
const M_PRTSC: u16 = 905;
const M_ABOUT: u16 = 930;
const M_EXIT: u16 = 999;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    hotkey: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { hotkey: "PrintScreen".into() }
    }
}

struct App {
    settings: Settings,
    tray: Option<TrayIcon>,
    hotkey: Option<Hotkey>,
    taskbar_created: u32,
    start_args: Vec<String>,
    /// `--scroll-test … --out file`: save the scrolling capture there and exit (used by tests).
    test_out: Option<std::path::PathBuf>,
}

pub fn run(paths: AppPaths, args: Vec<String>) {
    let settings: Settings = cfg::load(&paths.settings_file());
    let app = App { settings, tray: None, hotkey: None, taskbar_created: tray::taskbar_created_message(), start_args: args, test_out: None };
    let spec = WindowSpec {
        class: WINDOW_CLASS.into(),
        title: tr("app-title"),
        width: 10,
        height: 10,
        min_width: 1,
        min_height: 1,
        accept_files: false,
        main: true,
        popup: true,
    };
    if window::create(spec, Box::new(app)).is_ok() {
        lbf_ui::run();
    }
}

/// Windows' own "Print screen opens screen capture" setting (it owns the key while on).
fn windows_owns_printscreen() -> bool {
    lbf_win::registry::read_dword(HKEY_CURRENT_USER, r"Control Panel\Keyboard", "PrintScreenKeyForSnippingEnabled").unwrap_or(0) == 1
}

impl App {
    fn register_hotkey(&mut self, w: Win) {
        hotkey::unregister(w.hwnd, HOTKEY_ID);
        self.hotkey = None;
        let candidates = std::iter::once(self.settings.hotkey.as_str()).chain(FALLBACK_HOTKEYS);
        for c in candidates {
            if c == "PrintScreen" && windows_owns_printscreen() {
                continue;
            }
            if let Some(h) = Hotkey::parse(c)
                && hotkey::register(w.hwnd, HOTKEY_ID, h)
            {
                self.hotkey = Some(h);
                break;
            }
        }
    }

    /// From now on reachable: the key and the icon next to the clock.
    fn stay(&mut self, w: Win) {
        self.register_hotkey(w);
        self.tray = Some(TrayIcon::add(w.hwnd, 1, MSG_TRAY, window::app_icon(true, w.dpi()), &self.tip()));
    }

    fn tip(&self) -> String {
        match &self.hotkey {
            Some(h) => tr_args("tray-tip", &[("hotkey", Arg::from(h.label()))]),
            None => tr("app-title"),
        }
    }

    fn autostart_enabled() -> bool {
        lbf_win::registry::read_string(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE).is_some()
    }

    fn set_autostart(on: bool) {
        if let Ok(k) = RegKey::create(HKEY_CURRENT_USER, RUN_KEY) {
            if on {
                let exe = lbf_win::process::current_exe().display().to_string();
                let _ = k.set_string(RUN_VALUE, &format!("\"{exe}\" --background"));
            } else {
                let _ = k.delete_value(RUN_VALUE);
            }
        }
    }

    fn handle_args(&mut self, w: Win, args: &[String]) {
        // --scroll-test <hwnd> <x> <y> <w> <h> --out <file>: no overlay, a given window and screen region.
        if let Some(i) = args.iter().position(|a| a == "--scroll-test") {
            let n: Vec<i64> = args[i + 1..].iter().take(5).filter_map(|s| s.parse().ok()).collect();
            self.test_out = args.iter().position(|a| a == "--out").and_then(|j| args.get(j + 1)).map(Into::into);
            if n.len() == 5 {
                let top = windows::Win32::Foundation::HWND(n[0] as isize as *mut _);
                overlay::start_scroll(Some(top), Rect::new(n[1] as i32, n[2] as i32, n[3] as i32, n[4] as i32), w.handle());
            }
            return;
        }
        let mode = if args.iter().any(|a| a == "--screen") {
            Some(Mode::Screen)
        } else if args.iter().any(|a| a == "--ocr") {
            Some(Mode::Ocr)
        } else if args.iter().any(|a| a == "--scroll") {
            Some(Mode::Scroll)
        } else if args.iter().any(|a| a == "--background") {
            None
        } else {
            Some(Mode::Region)
        };
        if let Some(m) = mode {
            overlay::start(m, w.handle());
        }
    }

    fn menu(&mut self, w: Win) {
        let check = |b: bool, s: String| if b { format!("✓ {s}") } else { s };
        let label = |key: &str| match (&self.hotkey, key) {
            (Some(h), "menu-region") => format!("{}\t{}", tr(key), h.label()),
            _ => tr(key),
        };
        let mut items = vec![
            Some((M_REGION, label("menu-region"))),
            Some((M_SCREEN, tr("menu-screen"))),
            Some((M_OCR, tr("menu-ocr"))),
            Some((M_SCROLL, tr("menu-scroll"))),
        ];
        if pin::count() > 0 {
            items.push(Some((M_PINS, tr("menu-close-pins"))));
        }
        items.push(None);
        items.push(Some((M_AUTOSTART, check(Self::autostart_enabled(), tr("menu-autostart")))));
        // Newer versions of Windows take the key without the setting being there.
        if windows_owns_printscreen() || (self.settings.hotkey == "PrintScreen" && self.hotkey.is_none_or(|h| h.vk != 0x2C || h.ctrl)) {
            items.push(Some((M_PRTSC, tr("menu-printscreen"))));
        }
        items.push(None);
        items.push(Some((M_ABOUT, tr("menu-about"))));
        items.push(Some((M_EXIT, tr("menu-exit"))));
        let refs: Vec<tray::MenuItem> = items.iter().map(|i| i.as_ref().map(|(id, s)| (*id, s.as_str()))).collect();
        match tray::popup_menu(w.hwnd, &refs) {
            Some(M_REGION) => overlay::start(Mode::Region, w.handle()),
            Some(M_SCREEN) => overlay::start(Mode::Screen, w.handle()),
            Some(M_OCR) => overlay::start(Mode::Ocr, w.handle()),
            Some(M_SCROLL) => overlay::start(Mode::Scroll, w.handle()),
            Some(M_PINS) => pin::close_all(),
            Some(M_AUTOSTART) => Self::set_autostart(!Self::autostart_enabled()),
            Some(M_PRTSC) => {
                let _ = lbf_win::process::open_with_shell("ms-settings:easeofaccess-keyboard");
            }
            Some(M_ABOUT) => {
                let text = tr_args("about-text", &[("name", Arg::from(TOOL.name)), ("version", Arg::from(TOOL.version))]);
                dialogs::message(None, &text, &tr("about"), Icon::Info);
            }
            Some(M_EXIT) => w.close(),
            _ => {}
        }
    }
}

impl Handler for App {
    fn on_create(&mut self, w: Win) {
        w.handle().signal(MSG_START, 0);
    }

    fn on_timer(&mut self, w: Win, id: usize) {
        w.kill_timer(id);
        if id == TIMER_TRAY {
            self.stay(w);
        }
    }

    fn on_hotkey(&mut self, w: Win, _id: i32) {
        overlay::start(Mode::Region, w.handle());
    }

    fn on_forwarded_args(&mut self, w: Win, args: Vec<String>) {
        self.handle_args(w, &args);
    }

    fn on_app(&mut self, w: Win, msg: u32, _wparam: WPARAM, lparam: LPARAM) {
        match msg {
            MSG_START => {
                let args = std::mem::take(&mut self.start_args);
                self.handle_args(w, &args);
                // The frozen screen first: a timer waits until it is drawn.
                w.set_timer(TIMER_TRAY, 10);
            }
            MSG_TRAY => match (lparam.0 & 0xFFFF) as u32 {
                0x0202 | 0x0400 => overlay::start(Mode::Region, w.handle()),
                0x007B | 0x0205 => {
                    // Windows' setting may have changed since start-up.
                    if self.hotkey.is_none_or(|h| h.vk != 0x2C || h.ctrl) && !windows_owns_printscreen() {
                        self.register_hotkey(w);
                        if let Some(t) = &self.tray {
                            t.update(None, Some(&self.tip()));
                        }
                    }
                    self.menu(w)
                }
                _ => {}
            },
            MSG_OCR_DONE => {
                // SAFETY: MSG_OCR_DONE is only posted with this payload type.
                let res = unsafe { lbf_ui::post::take::<Result<String, OcrError>>(lparam) };
                match res {
                    Ok(text) if text.trim().is_empty() => dialogs::message(None, &tr("ocr-empty"), &tr("app-title"), Icon::Info),
                    Ok(text) => show_text(text),
                    Err(OcrError::NoLanguage) => {
                        if dialogs::ask_yes_no(None, &tr("ocr-no-language"), &tr("app-title")) {
                            let _ = lbf_win::process::open_with_shell("ms-settings:regionlanguage");
                        }
                    }
                    Err(OcrError::Failed(e)) => dialogs::message(None, &format!("{}\n{e}", tr("ocr-failed")), &tr("app-title"), Icon::Error),
                }
            }
            MSG_SCROLL_DONE => {
                // SAFETY: MSG_SCROLL_DONE is only posted with this payload type.
                let res = unsafe { lbf_ui::post::take::<Result<Image, String>>(lparam) };
                if let Some(out) = self.test_out.take() {
                    if let Ok(img) = &res {
                        let _ = img.save(&out);
                    }
                    w.close();
                    return;
                }
                match res {
                    Ok(img) => {
                        if !img.copy_to_clipboard(Some(w.hwnd)) {
                            dialogs::message(None, &tr("copy-failed"), &tr("app-title"), Icon::Error);
                        }
                        if let Some(t) = &self.tray {
                            t.notify(&tr("app-title"), &tr_args("scroll-done", &[("w", Arg::from(img.w as i64)), ("h", Arg::from(img.h as i64))]));
                        }
                        overlay::save_dialog(None, &img);
                    }
                    Err(e) => dialogs::message(None, format!("{}\n{e}", tr("scroll-failed")).trim(), &tr("app-title"), Icon::Error),
                }
            }
            m if m == self.taskbar_created => {
                self.tray = Some(TrayIcon::add(w.hwnd, 1, MSG_TRAY, window::app_icon(true, w.dpi()), &self.tip()));
            }
            _ => {}
        }
    }

    fn on_destroy(&mut self, w: Win) {
        hotkey::unregister(w.hwnd, HOTKEY_ID);
        self.tray = None;
    }
}

// ---- OCR result window ------------------------------------------------------

const ID_TEXT: u16 = 100;
const ID_COPY: u16 = 101;
const ID_JOIN: u16 = 102;
const ID_STATUS: u16 = 103;

struct TextWin {
    text: String,
    ui: Option<(Ctl, Ctl, Ctl, Ctl)>,
}

fn show_text(text: String) {
    lbf_win::clipboard::set_text(None, &text);
    let spec = WindowSpec {
        class: "LBF.Shot.Text".into(),
        title: tr("ocr-title"),
        width: 560,
        height: 380,
        min_width: 320,
        min_height: 200,
        accept_files: false,
        main: false,
        popup: false,
    };
    if let Ok(w) = window::create(spec, Box::new(TextWin { text, ui: None })) {
        window::show(w);
        w.activate();
    }
}

impl TextWin {
    fn current(&self) -> String {
        let join = self.ui.as_ref().is_some_and(|u| u.2.checked());
        if join { self.text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ") } else { self.text.clone() }
    }
}

impl Handler for TextWin {
    fn on_create(&mut self, w: Win) {
        let edit = Ctl::edit(w, ID_TEXT, &self.text.replace('\n', "\r\n"), EditOpts { multiline: true, readonly: false, mono: false });
        let copy = Ctl::default_button(w, ID_COPY, &tr("action-copy"));
        let join = Ctl::checkbox(w, ID_JOIN, &tr("ocr-join"), false);
        let status = Ctl::label(w, ID_STATUS, &tr("ocr-copied"));
        status.set_color(Some(lbf_ui::theme::TextColor::Muted));
        self.ui = Some((edit, copy, join, status));
    }

    fn layout(&mut self, w: Win, client: Rect) {
        let Some((edit, copy, join, status)) = &self.ui else { return };
        let mut f = Flow::new(client, w.dpi(), 12, 8);
        let lh = f.line_h();
        let h = (client.h - f.y - lh - f.gap - f.s(12)).max(f.s(60));
        f.place_fill(edit, h);
        f.newline();
        f.place_auto(copy);
        let jw = join.preferred_width() + f.s(8);
        f.place(join, jw, lh);
        f.place_fill(status, lh);
    }

    fn on_command(&mut self, w: Win, id: u16, _code: u16) {
        let Some((edit, _, _, status)) = self.ui else { return };
        match id {
            ID_JOIN => {
                let t = self.current();
                edit.set_text(&t.replace('\n', "\r\n"));
                lbf_win::clipboard::set_text(Some(w.hwnd), &t);
                status.set_text(&tr("ocr-copied"));
            }
            ID_COPY | 1 => {
                lbf_win::clipboard::set_text(Some(w.hwnd), &edit.text().replace("\r\n", "\n"));
                status.set_text(&tr("ocr-copied"));
            }
            2 => w.close(),
            _ => {}
        }
    }
}
