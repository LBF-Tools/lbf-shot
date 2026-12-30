// SPDX-License-Identifier: MIT
//! Pinned screenshots: borderless top-most windows; drag to move, wheel to zoom,
//! Ctrl+wheel for opacity, double-click or Esc to close, right-click for a menu.

use crate::capture::{Canvas, Image};
use lbf_i18n::tr;
use lbf_ui::tray;
use lbf_ui::window::{self, WindowSpec};
use lbf_ui::{Handler, Win};
use std::cell::RefCell;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, ReleaseCapture, VK_CONTROL};
use windows::Win32::UI::WindowsAndMessaging::*;

const M_COPY: u16 = 1;
const M_SAVE: u16 = 2;
const M_ZOOM1: u16 = 3;
const M_CLOSE: u16 = 4;
const M_CLOSE_ALL: u16 = 5;

thread_local! {
    static PINS: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
}

struct Pin {
    img: Image,
    canvas: Option<Canvas>,
    zoom: f64,
    alpha: u8,
}

/// Pins `img` at physical screen position (x, y).
pub fn pin(img: Image, x: i32, y: i32) {
    let (w, h) = (img.w, img.h);
    let spec = WindowSpec {
        class: "LBF.Shot.Pin".into(),
        title: tr("pin-title"),
        width: 100,
        height: 100,
        min_width: 8,
        min_height: 8,
        accept_files: false,
        main: false,
        popup: true,
    };
    if let Ok(win) = window::create(spec, Box::new(Pin { img, canvas: None, zoom: 1.0, alpha: 255 })) {
        win.keep_ltr();
        // SAFETY: style tweaks on our own window.
        unsafe {
            let style = GetWindowLongW(win.hwnd, GWL_STYLE) as u32 & !WS_THICKFRAME.0;
            SetWindowLongW(win.hwnd, GWL_STYLE, style as i32);
            let ex = GetWindowLongW(win.hwnd, GWL_EXSTYLE) as u32 | WS_EX_LAYERED.0;
            SetWindowLongW(win.hwnd, GWL_EXSTYLE, ex as i32);
            let _ = SetLayeredWindowAttributes(win.hwnd, windows::Win32::Foundation::COLORREF(0), 255, LWA_ALPHA);
            let _ = SetWindowPos(win.hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_SHOWWINDOW | SWP_FRAMECHANGED);
        }
        PINS.with(|p| p.borrow_mut().push(win.hwnd));
    }
}

impl Pin {
    fn resize(&self, w: Win) {
        let (cw, ch) = ((self.img.w as f64 * self.zoom).round() as i32, (self.img.h as f64 * self.zoom).round() as i32);
        let mut r = windows::Win32::Foundation::RECT::default();
        // SAFETY: own window.
        unsafe {
            let _ = GetWindowRect(w.hwnd, &mut r);
            let _ = SetWindowPos(w.hwnd, None, r.left, r.top, cw.max(8), ch.max(8), SWP_NOZORDER | SWP_NOACTIVATE);
        }
        w.invalidate();
    }

    fn set_alpha(&self, w: Win) {
        // SAFETY: own layered window.
        unsafe {
            let _ = SetLayeredWindowAttributes(w.hwnd, windows::Win32::Foundation::COLORREF(0), self.alpha, LWA_ALPHA);
        }
    }
}

impl Handler for Pin {
    fn on_create(&mut self, _w: Win) {
        let Some(c) = Canvas::new(self.img.w, self.img.h) else { return };
        // SAFETY: copy pixels into the DIB section (same size and layout).
        unsafe {
            std::ptr::copy_nonoverlapping(self.img.bgra.as_ptr(), c.bits, self.img.bgra.len());
        }
        self.canvas = Some(c);
    }

    fn on_command(&mut self, w: Win, id: u16, _code: u16) {
        if id == 2 {
            w.close(); // Esc
        }
    }

    fn on_message(&mut self, w: Win, msg: u32, wparam: WPARAM, _lparam: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let r = w.client_rect();
                // SAFETY: standard paint cycle.
                unsafe {
                    let dc = BeginPaint(w.hwnd, &mut ps);
                    if let Some(c) = &self.canvas {
                        SetStretchBltMode(dc, if self.zoom < 1.0 { HALFTONE } else { COLORONCOLOR });
                        let _ = StretchBlt(dc, 0, 0, r.w, r.h, Some(c.dc), 0, 0, c.w, c.h, SRCCOPY);
                    }
                    // Thin accent frame so the pin is distinguishable from the screen.
                    let b = CreateSolidBrush(lbf_ui::theme::palette().accent);
                    let _ = FrameRect(dc, &windows::Win32::Foundation::RECT { left: 0, top: 0, right: r.w, bottom: r.h }, b);
                    let _ = DeleteObject(HGDIOBJ(b.0));
                    let _ = EndPaint(w.hwnd, &ps);
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN => {
                // SAFETY: start a system move loop.
                unsafe {
                    let _ = ReleaseCapture();
                    SendMessageW(w.hwnd, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(LPARAM(0)));
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONDBLCLK => {
                w.close();
                Some(LRESULT(0))
            }
            WM_MOUSEWHEEL => {
                let up = ((wparam.0 >> 16) & 0xFFFF) as i16 > 0;
                // SAFETY: key-state query.
                if unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0 {
                    self.alpha = if up { self.alpha.saturating_add(25) } else { self.alpha.saturating_sub(25).max(40) };
                    self.set_alpha(w);
                } else {
                    self.zoom = (if up { self.zoom * 1.1 } else { self.zoom / 1.1 }).clamp(0.1, 8.0);
                    self.resize(w);
                }
                Some(LRESULT(0))
            }
            WM_RBUTTONUP => {
                let items = [
                    Some((M_COPY, tr("action-copy"))),
                    Some((M_SAVE, tr("action-save"))),
                    Some((M_ZOOM1, tr("pin-zoom-reset"))),
                    None,
                    Some((M_CLOSE, tr("pin-close"))),
                    Some((M_CLOSE_ALL, tr("pin-close-all"))),
                ];
                let refs: Vec<tray::MenuItem> = items.iter().map(|i| i.as_ref().map(|(id, s)| (*id, s.as_str()))).collect();
                match tray::popup_menu(w.hwnd, &refs) {
                    Some(M_COPY) => {
                        self.img.copy_to_clipboard(Some(w.hwnd));
                    }
                    Some(M_SAVE) => {
                        crate::overlay::save_dialog(Some(w.hwnd), &self.img);
                    }
                    Some(M_ZOOM1) => {
                        self.zoom = 1.0;
                        self.alpha = 255;
                        self.set_alpha(w);
                        self.resize(w);
                    }
                    Some(M_CLOSE) => w.close(),
                    Some(M_CLOSE_ALL) => close_all(),
                    _ => {}
                }
                Some(LRESULT(0))
            }
            WM_ERASEBKGND => Some(LRESULT(1)),
            // One pixel of the picture is one pixel on every monitor.
            WM_DPICHANGED => Some(LRESULT(0)),
            _ => None,
        }
    }

    fn on_destroy(&mut self, w: Win) {
        PINS.with(|p| p.borrow_mut().retain(|h| *h != w.hwnd));
        self.canvas = None;
    }
}

pub fn close_all() {
    for h in PINS.with(|p| p.borrow().clone()) {
        // SAFETY: posting WM_CLOSE to our own pin windows.
        unsafe {
            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn count() -> usize {
    PINS.with(|p| p.borrow().len())
}
