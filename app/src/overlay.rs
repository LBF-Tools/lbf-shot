// SPDX-License-Identifier: MIT
//! Frozen-screen overlay: select a region or window, annotate, then copy/save/pin/OCR.

use crate::capture::{Canvas, Frozen, Image, default_name, window_rects};
use crate::{MSG_OCR_DONE, pin};
use lbf_i18n::tr;
use lbf_ui::dialogs::{self, Filter};
use lbf_ui::layout::Rect;
use lbf_ui::window::{self, WindowSpec};
use lbf_ui::{Handler, UiHandle, Win};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::*;

const COLORS: [u32; 6] = [0x2311E8, 0x00B9FF, 0x3CB44B, 0xD77800, 0x202020, 0xFFFFFF]; // BGR: red, amber, green, blue, black, white

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Region,
    Screen,
    Ocr,
    /// Select a region, then scroll it and stitch the frames.
    Scroll,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tool {
    Select,
    Rect,
    Ellipse,
    Arrow,
    Pen,
    Marker,
    Step,
    Text,
    Pixelate,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Btn {
    Tool(Tool),
    Color,
    Undo,
    Ocr,
    Pin,
    Save,
    Copy,
    Close,
}

const BUTTONS: [Btn; 16] = [
    Btn::Tool(Tool::Select),
    Btn::Tool(Tool::Rect),
    Btn::Tool(Tool::Ellipse),
    Btn::Tool(Tool::Arrow),
    Btn::Tool(Tool::Pen),
    Btn::Tool(Tool::Marker),
    Btn::Tool(Tool::Step),
    Btn::Tool(Tool::Text),
    Btn::Tool(Tool::Pixelate),
    Btn::Color,
    Btn::Undo,
    Btn::Ocr,
    Btn::Pin,
    Btn::Save,
    Btn::Copy,
    Btn::Close,
];

fn btn_label(b: Btn) -> String {
    let (key, sc) = match b {
        Btn::Tool(Tool::Select) => ("tool-select", "S"),
        Btn::Tool(Tool::Rect) => ("tool-rect", "R"),
        Btn::Tool(Tool::Ellipse) => ("tool-ellipse", "E"),
        Btn::Tool(Tool::Arrow) => ("tool-arrow", "A"),
        Btn::Tool(Tool::Pen) => ("tool-pen", "P"),
        Btn::Tool(Tool::Marker) => ("tool-marker", "H"),
        Btn::Tool(Tool::Step) => ("tool-step", "N"),
        Btn::Tool(Tool::Text) => ("tool-text", "X"),
        Btn::Tool(Tool::Pixelate) => ("tool-pixelate", "B"),
        Btn::Color => ("tool-color", "C"),
        Btn::Undo => ("action-undo", "Ctrl+Z"),
        Btn::Ocr => ("action-ocr", "T"),
        Btn::Pin => ("action-pin", "F3"),
        Btn::Save => ("action-save", "Ctrl+S"),
        Btn::Copy => ("action-copy", "Ctrl+C / Enter"),
        Btn::Close => ("action-close", "Esc"),
    };
    format!("{} ({})", tr(key), lbf_i18n::ltr(sc))
}

#[derive(Clone, Debug)]
enum Ann {
    Rect(Rect, u32),
    Ellipse(Rect, u32),
    Arrow((i32, i32), (i32, i32), u32),
    Pen(Vec<(i32, i32)>, u32),
    Marker(Vec<(i32, i32)>, u32),
    Step((i32, i32), u32, u32),
    /// Position (top-left), text, colour, font height in pixels.
    Text((i32, i32), String, u32, i32),
    Pixelate(Rect),
}

#[derive(Clone, Copy, Debug)]
enum Drag {
    None,
    NewSel(i32, i32),
    Move(i32, i32, Rect),
    Resize(u8, Rect),
    Draw(i32, i32),
}

/// Height of the strips in which the window is drawn.
const STRIP: i32 = 128;
/// Side of the magnifier.
const MAGNIFIER: i32 = 120;

/// What looks different after a mouse move.
#[derive(Debug, PartialEq)]
enum Redraw {
    Nothing,
    Area(RECT),
    All,
}

struct Overlay {
    frozen: Frozen,
    /// Where a strip of the window is drawn before it is shown. (A buffer for all monitors would take as much memory as the
    /// frozen screen itself.)
    strip: Option<Canvas>,
    mode: Mode,
    /// Makes the pixelated blocks different in every picture.
    seed: u64,
    windows: Vec<Rect>,
    hover_window: Option<Rect>,
    sel: Option<Rect>,
    editing: bool,
    tool: Tool,
    color: usize,
    anns: Vec<Ann>,
    drawing: Option<Ann>,
    drag: Drag,
    mouse: (i32, i32),
    moved: bool,
    hover_btn: Option<Btn>,
    owner: UiHandle,
    /// The text box being typed into (Text tool) and where it was opened.
    text_edit: Option<(lbf_ui::Ctl, (i32, i32))>,
}

thread_local! {
    /// The overlay on the screen, so that the hotkey does not photograph it.
    static OPEN: std::cell::Cell<HWND> = const { std::cell::Cell::new(HWND(std::ptr::null_mut())) };
}

/// Whether a text starts with a right-to-left letter.
fn starts_rtl(text: &str) -> bool {
    text.chars().find(|c| c.is_alphabetic()).is_some_and(|c| matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF))
}

/// The colour of the highlighter: light enough for the text below.
fn pale(c: u32) -> u32 {
    (0..3).map(|i| ((((c >> (i * 8)) & 0xFF) + 2 * 0xFF) / 3) << (i * 8)).sum()
}

fn norm(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs())
}

fn contains(r: Rect, x: i32, y: i32) -> bool {
    x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
}

fn intersect(a: Rect, b: Rect) -> Rect {
    let (x0, y0) = (a.x.max(b.x), a.y.max(b.y));
    let (x1, y1) = (a.right().min(b.right()), a.bottom().min(b.bottom()));
    Rect::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
}

/// Opens the overlay over a fresh capture of all monitors.
pub fn start(mode: Mode, owner: UiHandle) {
    let open_now = OPEN.get();
    // SAFETY: window queries and activation of our own window.
    unsafe {
        if IsWindowVisible(open_now).as_bool() {
            if !window::no_activate() {
                let _ = SetForegroundWindow(open_now);
            }
            return;
        }
    }
    let Some(frozen) = Frozen::grab() else { return };
    let windows = window_rects((frozen.x, frozen.y), &[]);
    let (x, y) = (frozen.x, frozen.y);
    let ov = Overlay {
        frozen,
        strip: None,
        mode,
        seed: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64 | 1),
        windows,
        hover_window: None,
        sel: None,
        editing: false,
        tool: Tool::Select,
        color: 0,
        anns: vec![],
        drawing: None,
        drag: Drag::None,
        mouse: (-1, -1),
        moved: false,
        hover_btn: None,
        owner,
        text_edit: None,
    };
    if let Some(win) = open(ov, x, y, !window::no_activate()) {
        win.activate();
    }
}

fn open(ov: Overlay, x: i32, y: i32, front: bool) -> Option<Win> {
    let (w, h) = (ov.frozen.w, ov.frozen.h);
    let spec = WindowSpec {
        class: "LBF.Shot.Overlay".into(),
        title: tr("app-title"),
        width: 100,
        height: 100,
        min_width: 1,
        min_height: 1,
        accept_files: false,
        main: false,
        popup: true,
    };
    let win = window::create(spec, Box::new(ov)).ok()?;
    win.keep_ltr();
    OPEN.set(win.hwnd);
    // SAFETY: style tweaks and placement of our own window.
    unsafe {
        let style = GetWindowLongW(win.hwnd, GWL_STYLE) as u32 & !WS_THICKFRAME.0;
        SetWindowLongW(win.hwnd, GWL_STYLE, style as i32);
        let place = SWP_SHOWWINDOW | SWP_FRAMECHANGED | if front { SET_WINDOW_POS_FLAGS(0) } else { SWP_NOACTIVATE };
        let _ = SetWindowPos(win.hwnd, Some(HWND_TOPMOST), x, y, w, h, place);
        if front {
            let _ = SetForegroundWindow(win.hwnd);
        }
    }
    Some(win)
}

/// Runs a scrolling capture of `region` (screen coordinates) on a worker thread; the result goes to `owner`.
/// `top` is the window to capture (found under the region when not given).
pub fn start_scroll(top: Option<HWND>, region: Rect, owner: UiHandle) {
    let top = top.map(|h| h.0 as isize);
    std::thread::spawn(move || {
        // Let the overlay disappear first.
        std::thread::sleep(std::time::Duration::from_millis(150));
        let (cx, cy) = (region.x + region.w / 2, region.y + region.h / 2);
        let res = match top.map(|h| HWND(h as *mut _)).or_else(|| crate::scroll::target_at(cx, cy).map(|t| t.1)) {
            Some(top) => crate::scroll::capture(top, crate::scroll::pane_at(top, cx, cy), region),
            None => Err(String::new()),
        };
        owner.post(crate::MSG_SCROLL_DONE, res);
    });
}

/// Save dialog (PNG/JPEG) with a dated default name. Returns whether the picture was saved.
pub fn save_dialog(owner: Option<HWND>, img: &Image) -> bool {
    let filters: [Filter; 2] = [("PNG", "*.png"), ("JPEG", "*.jpg;*.jpeg")];
    let Some(path) = dialogs::save_file(owner, &tr("action-save"), &default_name("png"), &filters, "png") else { return false };
    let saved = img.save(&path);
    if let Err(e) = &saved {
        dialogs::message(owner, &format!("{}\n{}", tr("save-failed"), e.message()), &tr("app-title"), dialogs::Icon::Error);
    }
    saved.is_ok()
}

/// Recognizes text on a worker thread and posts the result to `owner`.
pub fn run_ocr(img: Image, owner: UiHandle) {
    std::thread::spawn(move || {
        let _com = lbf_win::com::ComGuard::mta();
        let res = crate::ocr::recognize(&img);
        owner.post(MSG_OCR_DONE, res);
    });
}

impl Overlay {
    fn color(&self) -> u32 {
        COLORS[self.color]
    }

    fn toolbar_rect(&self, w: Win) -> Option<Rect> {
        let sel = self.sel.filter(|_| self.editing)?;
        let bs = w.s(34);
        let width = bs * BUTTONS.len() as i32 + w.s(8);
        let h = bs + w.s(8);
        let mon = window::monitor_rect_at(sel.x + self.frozen.x + sel.w / 2, sel.y + self.frozen.y + sel.h / 2);
        let mon = Rect::new(mon.x - self.frozen.x, mon.y - self.frozen.y, mon.w, mon.h);
        let mut x = if lbf_i18n::is_rtl() { sel.x } else { sel.right() - width };
        x = x.clamp(mon.x, (mon.right() - width).max(mon.x));
        let below = sel.bottom() + w.s(8);
        let y = if below + h <= mon.bottom() {
            below
        } else if sel.y - h - w.s(8) >= mon.y {
            sel.y - h - w.s(8)
        } else {
            sel.bottom() - h - w.s(8)
        };
        Some(Rect::new(x, y, width, h))
    }

    fn button_at(&self, w: Win, x: i32, y: i32) -> Option<Btn> {
        let tb = self.toolbar_rect(w)?;
        if !contains(tb, x, y) {
            return None;
        }
        let i = ((x - tb.x - w.s(4)) / w.s(34)) as usize;
        BUTTONS.get(i).copied()
    }

    /// Edge flags (1 left, 2 top, 4 right, 8 bottom) for resizing the selection.
    fn edges_at(&self, w: Win, x: i32, y: i32) -> u8 {
        let Some(s) = self.sel else { return 0 };
        let m = w.s(6);
        if x < s.x - m || x > s.right() + m || y < s.y - m || y > s.bottom() + m {
            return 0;
        }
        let mut e = 0;
        if (x - s.x).abs() <= m {
            e |= 1;
        }
        if (y - s.y).abs() <= m {
            e |= 2;
        }
        if (x - s.right()).abs() <= m {
            e |= 4;
        }
        if (y - s.bottom()).abs() <= m {
            e |= 8;
        }
        e
    }

    /// Line width of the annotations: the same on the screen and in the picture.
    fn unit(w: Win) -> i32 {
        w.s(3).max(1)
    }

    fn output(&self, w: Win) -> Option<Image> {
        let s = self.sel?;
        let c = Canvas::new(s.w.max(1), s.h.max(1))?;
        // SAFETY: copy the selection from the frozen screen, then draw annotations shifted.
        unsafe {
            let _ = BitBlt(c.dc, 0, 0, s.w, s.h, Some(self.frozen.dc), s.x, s.y, SRCCOPY);
        }
        for a in &self.anns {
            self.draw_ann(c.dc, a, s.x, s.y, Self::unit(w));
        }
        Some(c.to_image())
    }

    fn finish(&mut self, w: Win, action: Btn) {
        let Some(img) = self.output(w) else { return };
        let s = self.sel.unwrap_or_default();
        match action {
            Btn::Copy => {
                if !img.copy_to_clipboard(Some(w.hwnd)) {
                    // Another program is using the clipboard. The picture must not be lost.
                    dialogs::message(Some(w.hwnd), &tr("copy-failed"), &tr("app-title"), dialogs::Icon::Error);
                    return;
                }
            }
            Btn::Save => {
                w.set_visible(false);
                if !save_dialog(None, &img) {
                    w.set_visible(true);
                    w.activate();
                    return;
                }
            }
            Btn::Pin => pin::pin(img, s.x + self.frozen.x, s.y + self.frozen.y),
            Btn::Ocr => run_ocr(img, self.owner),
            _ => {}
        }
        w.close();
    }

    fn draw_ann(&self, dc: HDC, a: &Ann, ox: i32, oy: i32, width: i32) {
        // SAFETY: GDI drawing; created objects are restored and deleted.
        unsafe {
            let color = match a {
                Ann::Rect(_, c)
                | Ann::Ellipse(_, c)
                | Ann::Arrow(_, _, c)
                | Ann::Pen(_, c)
                | Ann::Marker(_, c)
                | Ann::Step(_, _, c)
                | Ann::Text(_, _, c, _) => *c,
                Ann::Pixelate(_) => 0,
            };
            let pen = CreatePen(PS_SOLID, width, COLORREF(color));
            let op = SelectObject(dc, HGDIOBJ(pen.0));
            let ob = SelectObject(dc, GetStockObject(NULL_BRUSH));
            match a {
                Ann::Rect(r, _) => {
                    let _ = Rectangle(dc, r.x - ox, r.y - oy, r.right() - ox, r.bottom() - oy);
                }
                Ann::Ellipse(r, _) => {
                    let _ = Ellipse(dc, r.x - ox, r.y - oy, r.right() - ox, r.bottom() - oy);
                }
                Ann::Arrow(p0, p1, _) => {
                    let (x0, y0, x1, y1) = ((p0.0 - ox) as f64, (p0.1 - oy) as f64, (p1.0 - ox) as f64, (p1.1 - oy) as f64);
                    let ang = (y1 - y0).atan2(x1 - x0);
                    let head = (width as f64 * 5.0).max(12.0);
                    let tip = POINT { x: x1 as i32, y: y1 as i32 };
                    let l = POINT { x: (x1 - head * (ang - 0.45).cos()) as i32, y: (y1 - head * (ang - 0.45).sin()) as i32 };
                    let r = POINT { x: (x1 - head * (ang + 0.45).cos()) as i32, y: (y1 - head * (ang + 0.45).sin()) as i32 };
                    let base = ((l.x + r.x) / 2, (l.y + r.y) / 2);
                    let _ = MoveToEx(dc, x0 as i32, y0 as i32, None);
                    let _ = LineTo(dc, base.0, base.1);
                    let br = CreateSolidBrush(COLORREF(color));
                    let ob2 = SelectObject(dc, HGDIOBJ(br.0));
                    let _ = Polygon(dc, &[tip, l, r]);
                    SelectObject(dc, ob2);
                    let _ = DeleteObject(HGDIOBJ(br.0));
                }
                Ann::Pen(pts, _) => {
                    let mut p: Vec<POINT> = pts.iter().map(|(x, y)| POINT { x: x - ox, y: y - oy }).collect();
                    p.extend(p.last().copied()); // a single point would draw nothing
                    let _ = Polyline(dc, &p);
                }
                Ann::Marker(pts, _) => {
                    // Highlighter: AND the colour into the image (text stays readable).
                    let mpen = CreatePen(PS_SOLID, width * 6, COLORREF(pale(color)));
                    let old = SelectObject(dc, HGDIOBJ(mpen.0));
                    let rop = SetROP2(dc, R2_MASKPEN);
                    let p: Vec<POINT> = pts.iter().map(|(x, y)| POINT { x: x - ox, y: y - oy }).collect();
                    let _ = Polyline(dc, &p);
                    SetROP2(dc, R2_MODE(rop));
                    SelectObject(dc, old);
                    let _ = DeleteObject(HGDIOBJ(mpen.0));
                }
                Ann::Step((x, y), n, _) => {
                    let rad = width * 5;
                    let br = CreateSolidBrush(COLORREF(color));
                    let ob2 = SelectObject(dc, HGDIOBJ(br.0));
                    let _ = Ellipse(dc, x - ox - rad, y - oy - rad, x - ox + rad, y - oy + rad);
                    SelectObject(dc, ob2);
                    let _ = DeleteObject(HGDIOBJ(br.0));
                    let face = lbf_win::wide("Segoe UI");
                    let font = CreateFontW(
                        -(rad * 13 / 10),
                        0,
                        0,
                        0,
                        700,
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET,
                        OUT_TT_PRECIS,
                        CLIP_DEFAULT_PRECIS,
                        ANTIALIASED_QUALITY,
                        0,
                        windows::core::PCWSTR(face.as_ptr()),
                    );
                    let of = SelectObject(dc, HGDIOBJ(font.0));
                    SetBkMode(dc, TRANSPARENT);
                    let light = color == 0xFFFFFF || color == 0x00B9FF;
                    SetTextColor(dc, COLORREF(if light { 0 } else { 0xFFFFFF }));
                    let mut t: Vec<u16> = lbf_i18n::num(*n).encode_utf16().collect();
                    let mut rc = RECT { left: x - ox - rad, top: y - oy - rad, right: x - ox + rad, bottom: y - oy + rad };
                    DrawTextW(dc, &mut t, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                    SelectObject(dc, of);
                    let _ = DeleteObject(HGDIOBJ(font.0));
                }
                Ann::Text((x, y), text, _, size) => {
                    let face = lbf_win::wide("Segoe UI Semibold");
                    let font = CreateFontW(
                        -size,
                        0,
                        0,
                        0,
                        600,
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET,
                        OUT_TT_PRECIS,
                        CLIP_DEFAULT_PRECIS,
                        ANTIALIASED_QUALITY,
                        0,
                        windows::core::PCWSTR(face.as_ptr()),
                    );
                    let of = SelectObject(dc, HGDIOBJ(font.0));
                    SetBkMode(dc, TRANSPARENT);
                    SetTextColor(dc, COLORREF(color));
                    let mut t: Vec<u16> = text.encode_utf16().collect();
                    let mut rc = RECT { left: x - ox, top: y - oy, right: x - ox + 4000, bottom: y - oy + 4000 };
                    let order = if starts_rtl(text) { DT_RTLREADING } else { DRAW_TEXT_FORMAT(0) };
                    DrawTextW(dc, &mut t, &mut rc, DT_LEFT | DT_TOP | DT_NOPREFIX | DT_NOCLIP | order);
                    SelectObject(dc, of);
                    let _ = DeleteObject(HGDIOBJ(font.0));
                }
                Ann::Pixelate(r) => {
                    // Larger than the letters of usual text, and every block is a little off: averages alone can be traced
                    // back to the text.
                    let block = (width * 6).max(18);
                    let mut by = r.y;
                    while by < r.bottom() {
                        let mut bx = r.x;
                        while bx < r.right() {
                            let (bw, bh) = (block.min(r.right() - bx), block.min(r.bottom() - by));
                            let to = RECT { left: bx - ox, top: by - oy, right: bx - ox + bw, bottom: by - oy + bh };
                            if !RectVisible(dc, &to).as_bool() {
                                bx += block;
                                continue;
                            }
                            let (mut rs, mut gs, mut bs, mut n) = (0u32, 0u32, 0u32, 0u32);
                            for yy in (by..by + bh).step_by(2) {
                                for xx in (bx..bx + bw).step_by(2) {
                                    if let Some(c) = self.frozen.pixel(xx, yy) {
                                        rs += c >> 16;
                                        gs += (c >> 8) & 0xFF;
                                        bs += c & 0xFF;
                                        n += 1;
                                    }
                                }
                            }
                            if let (Some(ra), Some(ga), Some(ba)) = (rs.checked_div(n), gs.checked_div(n), bs.checked_div(n)) {
                                let mut h = self.seed ^ ((bx as u64) << 32 | by as u32 as u64);
                                h = (h ^ (h >> 31)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                                h = (h ^ (h >> 29)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                                let off = |v: u32| (v as i32 + ((h >> 40) % 33) as i32 - 16).clamp(0, 255) as u32 & 0xF8;
                                let br = CreateSolidBrush(COLORREF(off(ra) | (off(ga) << 8) | (off(ba) << 16)));
                                FillRect(dc, &to, br);
                                let _ = DeleteObject(HGDIOBJ(br.0));
                            }
                            bx += block;
                        }
                        by += block;
                    }
                }
            }
            SelectObject(dc, ob);
            SelectObject(dc, op);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    /// Draws the area `r` of the window to `dc`, strip by strip.
    fn show(&self, w: Win, dc: HDC, r: RECT) {
        let Some(strip) = &self.strip else { return };
        let mut y = r.top;
        while y < r.bottom {
            let h = strip.h.min(r.bottom - y);
            // SAFETY: our own canvas; its coordinates are those of the window while this strip is drawn.
            unsafe {
                let _ = SetViewportOrgEx(strip.dc, 0, -y, None);
                SelectClipRgn(strip.dc, None);
                IntersectClipRect(strip.dc, r.left, y, r.right, y + h);
                self.paint(w, strip.dc);
                let _ = BitBlt(dc, r.left, y, r.right - r.left, h, Some(strip.dc), r.left, y, SRCCOPY);
            }
            y += h;
        }
    }

    /// Draws everything. What lies outside of `dc` costs next to nothing.
    fn paint(&self, w: Win, dc: HDC) {
        let (fw, fh) = (self.frozen.w, self.frozen.h);
        let pal = lbf_ui::theme::palette();
        // SAFETY: GDI drawing in memory; created objects are deleted.
        unsafe {
            let _ = BitBlt(dc, 0, 0, fw, fh, Some(self.frozen.dc), 0, 0, SRCCOPY);
            // Dim everything outside the selection (or the hovered window).
            let focus = self.sel.or(self.hover_window.filter(|_| !self.editing));
            let dim = |r: Rect| {
                if r.w > 0 && r.h > 0 {
                    let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 120, AlphaFormat: 0 };
                    let mem = CreateCompatibleDC(Some(dc));
                    let bmp = CreateCompatibleBitmap(dc, 1, 1);
                    let old = SelectObject(mem, HGDIOBJ(bmp.0));
                    let _ = SetPixel(mem, 0, 0, COLORREF(0));
                    let _ = AlphaBlend(dc, r.x, r.y, r.w, r.h, mem, 0, 0, 1, 1, blend);
                    SelectObject(mem, old);
                    let _ = DeleteObject(HGDIOBJ(bmp.0));
                    let _ = DeleteDC(mem);
                }
            };
            match focus {
                Some(s) => {
                    dim(Rect::new(0, 0, fw, s.y.max(0)));
                    dim(Rect::new(0, s.bottom(), fw, fh - s.bottom()));
                    dim(Rect::new(0, s.y, s.x.max(0), s.h));
                    dim(Rect::new(s.right(), s.y, fw - s.right(), s.h));
                }
                None => dim(Rect::new(0, 0, fw, fh)),
            }
            for a in self.anns.iter().chain(self.drawing.iter()) {
                self.draw_ann(dc, a, 0, 0, Self::unit(w));
            }
            if let Some(s) = focus {
                let pen = CreatePen(PS_SOLID, w.s(2).max(1), pal.accent);
                let op = SelectObject(dc, HGDIOBJ(pen.0));
                let ob = SelectObject(dc, GetStockObject(NULL_BRUSH));
                let _ = Rectangle(dc, s.x - 1, s.y - 1, s.right() + 1, s.bottom() + 1);
                SelectObject(dc, ob);
                SelectObject(dc, op);
                let _ = DeleteObject(HGDIOBJ(pen.0));
                if self.editing {
                    let hs = w.s(4);
                    let br = CreateSolidBrush(pal.accent);
                    for (hx, hy) in [
                        (s.x, s.y),
                        (s.right(), s.y),
                        (s.x, s.bottom()),
                        (s.right(), s.bottom()),
                        (s.x + s.w / 2, s.y),
                        (s.x + s.w / 2, s.bottom()),
                        (s.x, s.y + s.h / 2),
                        (s.right(), s.y + s.h / 2),
                    ] {
                        FillRect(dc, &RECT { left: hx - hs, top: hy - hs, right: hx + hs, bottom: hy + hs }, br);
                    }
                    let _ = DeleteObject(HGDIOBJ(br.0));
                }
                self.tag(w, dc, s.x, s.y - w.s(26), &lbf_i18n::ltr(&format!("{} × {}", s.w, s.h)));
            }
            if !self.editing || matches!(self.drag, Drag::Resize(..)) {
                self.magnifier(w, dc);
            }
            self.paint_toolbar(w, dc);
        }
    }

    /// Small dark label with white text.
    fn tag(&self, w: Win, dc: HDC, x: i32, y: i32, text: &str) {
        // SAFETY: GDI drawing.
        unsafe {
            let font = lbf_ui::font::get(w.dpi(), lbf_ui::font::FontKind::Normal);
            let of = SelectObject(dc, HGDIOBJ(font.0));
            let t: Vec<u16> = text.encode_utf16().collect();
            let mut sz = windows::Win32::Foundation::SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &t, &mut sz);
            let y = y.max(0);
            let r = RECT { left: x, top: y, right: x + sz.cx + w.s(12), bottom: y + sz.cy + w.s(6) };
            let br = CreateSolidBrush(COLORREF(0x202020));
            FillRect(dc, &r, br);
            let _ = DeleteObject(HGDIOBJ(br.0));
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0xFFFFFF));
            let mut rc = r;
            let mut tt = t;
            DrawTextW(dc, &mut tt, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            SelectObject(dc, of);
        }
    }

    /// Where the magnifier is drawn for the current place of the mouse.
    fn magnifier_at(&self, w: Win) -> (i32, i32) {
        let ((mx, my), size) = (self.mouse, w.s(MAGNIFIER));
        let (mut x, mut y) = (mx + w.s(20), my + w.s(20));
        if x + size > self.frozen.w {
            x = mx - w.s(20) - size;
        }
        if y + size + w.s(28) > self.frozen.h {
            y = my - w.s(20) - size - w.s(28);
        }
        (x, y)
    }

    /// The magnifier with the label below it, which can be wider.
    fn magnifier_area(&self, w: Win) -> RECT {
        if self.mouse.0 < 0 {
            return RECT { left: self.frozen.w, top: self.frozen.h, right: 0, bottom: 0 }; // not there yet
        }
        let (x, y) = self.magnifier_at(w);
        let size = w.s(MAGNIFIER);
        RECT { left: x, top: y, right: x + size * 2, bottom: y.max(0) + size + w.s(40) }
    }

    fn magnifier(&self, w: Win, dc: HDC) {
        let (mx, my) = self.mouse;
        if mx < 0 {
            return;
        }
        let src = 15;
        let size = w.s(MAGNIFIER);
        let (x, y) = self.magnifier_at(w);
        // SAFETY: GDI drawing.
        unsafe {
            SetStretchBltMode(dc, COLORONCOLOR);
            let _ = StretchBlt(dc, x, y, size, size, Some(self.frozen.dc), mx - src / 2, my - src / 2, src, src, SRCCOPY);
            let cell = size / src;
            let pen = CreatePen(PS_SOLID, 1, lbf_ui::theme::palette().accent);
            let op = SelectObject(dc, HGDIOBJ(pen.0));
            let ob = SelectObject(dc, GetStockObject(NULL_BRUSH));
            let c0 = x + cell * (src / 2);
            let r0 = y + cell * (src / 2);
            let _ = Rectangle(dc, c0, r0, c0 + cell + 1, r0 + cell + 1);
            let _ = Rectangle(dc, x, y, x + size, y + size);
            SelectObject(dc, ob);
            SelectObject(dc, op);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
        let rgb = self.frozen.pixel(mx, my).unwrap_or(0);
        let text = format!("{}, {}  #{rgb:06X}", mx + self.frozen.x, my + self.frozen.y);
        self.tag(w, dc, x, y + size + w.s(2), &lbf_i18n::ltr(&text));
    }

    fn paint_toolbar(&self, w: Win, dc: HDC) {
        let Some(tb) = self.toolbar_rect(w) else { return };
        let pal = lbf_ui::theme::palette();
        let bs = w.s(34);
        // SAFETY: GDI drawing.
        unsafe {
            let bg = CreateSolidBrush(pal.ctl_bg);
            let border = CreatePen(PS_SOLID, 1, pal.muted);
            let ob = SelectObject(dc, HGDIOBJ(bg.0));
            let op = SelectObject(dc, HGDIOBJ(border.0));
            let _ = RoundRect(dc, tb.x, tb.y, tb.right(), tb.bottom(), w.s(8), w.s(8));
            SelectObject(dc, ob);
            SelectObject(dc, op);
            let _ = DeleteObject(HGDIOBJ(bg.0));
            let _ = DeleteObject(HGDIOBJ(border.0));
            let face = lbf_win::wide("Segoe MDL2 Assets");
            let icons = CreateFontW(
                -w.s(16),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_TT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                windows::core::PCWSTR(face.as_ptr()),
            );
            let of = SelectObject(dc, HGDIOBJ(icons.0));
            SetBkMode(dc, TRANSPARENT);
            for (i, b) in BUTTONS.iter().enumerate() {
                let r = Rect::new(tb.x + w.s(4) + i as i32 * bs, tb.y + w.s(4), bs, bs);
                let active = matches!(b, Btn::Tool(t) if *t == self.tool);
                if active || self.hover_btn == Some(*b) {
                    let br = CreateSolidBrush(if active { pal.accent } else { COLORREF(pal.ctl_bg.0 ^ 0x0018_1818) });
                    let pn = CreatePen(PS_NULL, 0, COLORREF(0));
                    let o1 = SelectObject(dc, HGDIOBJ(br.0));
                    let o2 = SelectObject(dc, HGDIOBJ(pn.0));
                    let _ = RoundRect(dc, r.x + 2, r.y + 2, r.right() - 2, r.bottom() - 2, w.s(6), w.s(6));
                    SelectObject(dc, o1);
                    SelectObject(dc, o2);
                    let _ = DeleteObject(HGDIOBJ(br.0));
                    let _ = DeleteObject(HGDIOBJ(pn.0));
                }
                let fg = if active { COLORREF(0xFFFFFF) } else { pal.fg };
                self.icon(w, dc, *b, r, fg);
            }
            SelectObject(dc, of);
            let _ = DeleteObject(HGDIOBJ(icons.0));
        }
        if let Some(b) = self.hover_btn {
            let y = if tb.y > self.sel.map_or(0, |s| s.y) { tb.bottom() + w.s(4) } else { tb.y - w.s(30) };
            self.tag(w, dc, tb.x, y, &btn_label(b));
        }
    }

    /// Draws one toolbar icon centred in `r` (shapes with GDI, actions with Segoe MDL2 glyphs).
    fn icon(&self, w: Win, dc: HDC, b: Btn, r: Rect, fg: COLORREF) {
        let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
        let k = w.s(7);
        // SAFETY: GDI drawing.
        unsafe {
            let pen = CreatePen(PS_SOLID, w.s(2).max(1), fg);
            let op = SelectObject(dc, HGDIOBJ(pen.0));
            let ob = SelectObject(dc, GetStockObject(NULL_BRUSH));
            let glyph = |g: u16| {
                SetTextColor(dc, fg);
                let mut t = [g];
                let mut rc = RECT { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() };
                DrawTextW(dc, &mut t, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            };
            match b {
                Btn::Tool(Tool::Select) => {
                    let dot = CreatePen(PS_DOT, 1, fg);
                    let o = SelectObject(dc, HGDIOBJ(dot.0));
                    let _ = Rectangle(dc, cx - k, cy - k + 2, cx + k, cy + k - 2);
                    SelectObject(dc, o);
                    let _ = DeleteObject(HGDIOBJ(dot.0));
                }
                Btn::Tool(Tool::Rect) => {
                    let _ = Rectangle(dc, cx - k, cy - k + 2, cx + k, cy + k - 2);
                }
                Btn::Tool(Tool::Ellipse) => {
                    let _ = Ellipse(dc, cx - k, cy - k + 1, cx + k, cy + k - 1);
                }
                Btn::Tool(Tool::Arrow) => {
                    let _ = MoveToEx(dc, cx - k, cy + k, None);
                    let _ = LineTo(dc, cx + k, cy - k);
                    let _ = MoveToEx(dc, cx + k, cy - k, None);
                    let _ = LineTo(dc, cx + k - w.s(6), cy - k);
                    let _ = MoveToEx(dc, cx + k, cy - k, None);
                    let _ = LineTo(dc, cx + k, cy - k + w.s(6));
                }
                Btn::Tool(Tool::Pen) => glyph(0xE70F),
                Btn::Tool(Tool::Marker) => glyph(0xE7E6),
                Btn::Tool(Tool::Text) => {
                    let font = lbf_ui::font::get(w.dpi(), lbf_ui::font::FontKind::Heading);
                    let of = SelectObject(dc, HGDIOBJ(font.0));
                    SetTextColor(dc, fg);
                    let mut t: Vec<u16> = "T".encode_utf16().collect();
                    let mut rc = RECT { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() };
                    DrawTextW(dc, &mut t, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    SelectObject(dc, of);
                }
                Btn::Tool(Tool::Step) => {
                    let _ = Ellipse(dc, cx - k, cy - k, cx + k, cy + k);
                    let font = lbf_ui::font::get(w.dpi(), lbf_ui::font::FontKind::Bold);
                    let of = SelectObject(dc, HGDIOBJ(font.0));
                    SetTextColor(dc, fg);
                    let mut t: Vec<u16> = lbf_i18n::num(1).encode_utf16().collect();
                    let mut rc = RECT { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() };
                    DrawTextW(dc, &mut t, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    SelectObject(dc, of);
                }
                Btn::Tool(Tool::Pixelate) => {
                    let c = w.s(4);
                    let br = CreateSolidBrush(fg);
                    for i in 0..3 {
                        for j in 0..3 {
                            if (i + j) % 2 == 0 {
                                FillRect(
                                    dc,
                                    &RECT {
                                        left: cx - c * 3 / 2 + i * c,
                                        top: cy - c * 3 / 2 + j * c,
                                        right: cx - c * 3 / 2 + (i + 1) * c,
                                        bottom: cy - c * 3 / 2 + (j + 1) * c,
                                    },
                                    br,
                                );
                            }
                        }
                    }
                    let _ = DeleteObject(HGDIOBJ(br.0));
                }
                Btn::Color => {
                    let br = CreateSolidBrush(COLORREF(self.color()));
                    let o = SelectObject(dc, HGDIOBJ(br.0));
                    let _ = Ellipse(dc, cx - k, cy - k, cx + k, cy + k);
                    SelectObject(dc, o);
                    let _ = DeleteObject(HGDIOBJ(br.0));
                }
                Btn::Undo => glyph(0xE7A7),
                Btn::Ocr => glyph(0xE8D2),
                Btn::Pin => glyph(0xE718),
                Btn::Save => glyph(0xE74E),
                Btn::Copy => glyph(0xE8C8),
                Btn::Close => glyph(0xE711),
            }
            SelectObject(dc, ob);
            SelectObject(dc, op);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    fn press(&mut self, w: Win, b: Btn) {
        match b {
            Btn::Tool(t) => self.tool = t,
            Btn::Color => self.color = (self.color + 1) % COLORS.len(),
            Btn::Undo => {
                self.anns.pop();
            }
            Btn::Close => {
                w.close();
                return;
            }
            action => {
                self.finish(w, action);
                return;
            }
        }
        w.invalidate();
    }

    fn select_done(&mut self, w: Win, r: Rect) {
        let r = intersect(r, Rect::new(0, 0, self.frozen.w, self.frozen.h));
        if r.w < 2 || r.h < 2 {
            return;
        }
        self.sel = Some(r);
        if self.mode == Mode::Ocr {
            self.finish(w, Btn::Ocr);
            return;
        }
        if self.mode == Mode::Scroll {
            let screen = Rect::new(r.x + self.frozen.x, r.y + self.frozen.y, r.w, r.h);
            let owner = self.owner;
            w.close();
            start_scroll(None, screen, owner);
            return;
        }
        self.editing = true;
        w.invalidate();
    }

    /// The mouse never gets past the last pixel of a monitor; there it means the edge.
    fn to_edge(&self, x: i32, y: i32) -> (i32, i32) {
        let m = window::monitor_rect_at(x + self.frozen.x, y + self.frozen.y);
        let (right, bottom) = (m.right() - self.frozen.x, m.bottom() - self.frozen.y);
        (if x == right - 1 { right } else { x }, if y == bottom - 1 { bottom } else { y })
    }

    fn on_down(&mut self, w: Win, x: i32, y: i32) {
        if self.text_edit.is_some() {
            self.commit_text(w);
        }
        self.moved = false;
        if let Some(b) = self.button_at(w, x, y) {
            self.press(w, b);
            return;
        }
        // SAFETY: capture the mouse for the drag.
        unsafe {
            SetCapture(w.hwnd);
        }
        if !self.editing {
            self.drag = Drag::NewSel(x, y);
            return;
        }
        let sel = self.sel.unwrap_or_default();
        self.drag = match self.tool {
            Tool::Select => {
                let e = self.edges_at(w, x, y);
                if e != 0 {
                    Drag::Resize(e, sel)
                } else if contains(sel, x, y) {
                    Drag::Move(x, y, sel)
                } else {
                    self.editing = false;
                    self.sel = None;
                    Drag::NewSel(x, y)
                }
            }
            Tool::Text => {
                let size = w.s(24);
                let edit = lbf_ui::Ctl::edit(w, 500, "", lbf_ui::EditOpts::default());
                edit.set_font_kind(w.dpi(), lbf_ui::font::FontKind::Heading);
                edit.set_rect(Rect::new(x, y, w.s(360), size + w.s(12)));
                if lbf_i18n::is_rtl() {
                    edit.set_rtl_reading(false);
                }
                edit.focus();
                self.text_edit = Some((edit, (x, y)));
                // SAFETY: release the capture taken above; typing goes to the edit.
                unsafe {
                    let _ = ReleaseCapture();
                }
                Drag::None
            }
            Tool::Step => {
                let n = self.anns.iter().filter(|a| matches!(a, Ann::Step(..))).count() as u32 + 1;
                self.anns.push(Ann::Step((x, y), n, self.color()));
                Drag::None
            }
            Tool::Pen => {
                self.drawing = Some(Ann::Pen(vec![(x, y)], self.color()));
                Drag::Draw(x, y)
            }
            Tool::Marker => {
                self.drawing = Some(Ann::Marker(vec![(x, y)], self.color()));
                Drag::Draw(x, y)
            }
            _ => Drag::Draw(x, y),
        };
        w.invalidate();
    }

    fn on_move(&mut self, w: Win, x: i32, y: i32) {
        match self.moved_to(w, x, y) {
            Redraw::Nothing => {}
            // SAFETY: repaint request for a part of our own window.
            Redraw::Area(r) => unsafe {
                let _ = InvalidateRect(Some(w.hwnd), Some(&r), false);
            },
            Redraw::All => w.invalidate(),
        }
    }

    fn moved_to(&mut self, w: Win, x: i32, y: i32) -> Redraw {
        let before = (self.magnifier_area(w), self.hover_btn, self.hover_window);
        self.mouse = (x, y);
        self.hover_btn = self.button_at(w, x, y);
        match self.drag {
            Drag::None => {
                if !self.editing {
                    self.hover_window = self.windows.iter().copied().find(|r| contains(*r, x, y));
                }
            }
            Drag::NewSel(x0, y0) => {
                if (x - x0).abs() > 3 || (y - y0).abs() > 3 {
                    self.moved = true;
                }
                if self.moved {
                    let (x, y) = self.to_edge(x, y);
                    self.sel = Some(norm(x0, y0, x, y));
                }
            }
            Drag::Move(x0, y0, orig) => {
                let nx = (orig.x + x - x0).clamp(0, (self.frozen.w - orig.w).max(0));
                let ny = (orig.y + y - y0).clamp(0, (self.frozen.h - orig.h).max(0));
                self.sel = Some(Rect::new(nx, ny, orig.w, orig.h));
            }
            Drag::Resize(e, o) => {
                let (x, y) = self.to_edge(x, y);
                let (mut l, mut t, mut r, mut b) = (o.x, o.y, o.right(), o.bottom());
                if e & 1 != 0 {
                    l = x;
                }
                if e & 2 != 0 {
                    t = y;
                }
                if e & 4 != 0 {
                    r = x;
                }
                if e & 8 != 0 {
                    b = y;
                }
                let n = norm(l, t, r, b);
                if n.w >= 2 && n.h >= 2 {
                    self.sel = Some(n);
                }
            }
            Drag::Draw(x0, y0) => {
                // SAFETY: key-state query (Shift constrains shapes).
                let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                let (mut x1, mut y1) = (x, y);
                if shift && matches!(self.tool, Tool::Rect | Tool::Ellipse) {
                    let d = (x - x0).abs().max((y - y0).abs());
                    x1 = x0 + d * (x - x0).signum();
                    y1 = y0 + d * (y - y0).signum();
                }
                let c = self.color();
                match (&mut self.drawing, self.tool) {
                    (Some(Ann::Pen(pts, _)), _) | (Some(Ann::Marker(pts, _)), _) => pts.push((x, if self.tool == Tool::Marker && shift { y0 } else { y })),
                    (_, Tool::Rect) => self.drawing = Some(Ann::Rect(norm(x0, y0, x1, y1), c)),
                    (_, Tool::Ellipse) => self.drawing = Some(Ann::Ellipse(norm(x0, y0, x1, y1), c)),
                    (_, Tool::Arrow) => self.drawing = Some(Ann::Arrow((x0, y0), (x, y), c)),
                    (_, Tool::Pixelate) => self.drawing = Some(Ann::Pixelate(norm(x0, y0, x, y))),
                    _ => {}
                }
            }
        }
        if !matches!(self.drag, Drag::None) || (self.hover_btn, self.hover_window) != (before.1, before.2) {
            return Redraw::All;
        }
        if self.editing {
            return Redraw::Nothing; // there is no magnifier
        }
        let (a, b) = (before.0, self.magnifier_area(w));
        Redraw::Area(RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) })
    }

    fn on_up(&mut self, w: Win, x: i32, y: i32) {
        // SAFETY: release the drag capture.
        unsafe {
            let _ = ReleaseCapture();
        }
        let drag = std::mem::replace(&mut self.drag, Drag::None);
        match drag {
            Drag::NewSel(..) => {
                let r = if self.moved {
                    self.sel.unwrap_or_default()
                } else if let Some(win) = self.hover_window {
                    win
                } else {
                    let m = window::monitor_rect_at(x + self.frozen.x, y + self.frozen.y);
                    Rect::new(m.x - self.frozen.x, m.y - self.frozen.y, m.w, m.h)
                };
                self.select_done(w, r);
            }
            Drag::Draw(..) => {
                if let Some(a) = self.drawing.take() {
                    self.anns.push(a);
                }
            }
            _ => {}
        }
        w.invalidate();
    }

    fn on_key(&mut self, w: Win, vk: u32) -> bool {
        // SAFETY: key-state query.
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        if !self.editing {
            return false;
        }
        let b = match (ctrl, vk) {
            (true, 0x43) => Btn::Copy,
            (true, 0x53) => Btn::Save,
            (true, 0x5A) => Btn::Undo,
            (false, 0x72) => Btn::Pin,
            (false, 0x54) => Btn::Ocr,
            (false, 0x53) => Btn::Tool(Tool::Select),
            (false, 0x52) => Btn::Tool(Tool::Rect),
            (false, 0x45) => Btn::Tool(Tool::Ellipse),
            (false, 0x41) => Btn::Tool(Tool::Arrow),
            (false, 0x50) => Btn::Tool(Tool::Pen),
            (false, 0x48) => Btn::Tool(Tool::Marker),
            (false, 0x4E) => Btn::Tool(Tool::Step),
            (false, 0x58) => Btn::Tool(Tool::Text),
            (false, 0x42) => Btn::Tool(Tool::Pixelate),
            (false, 0x43) => Btn::Color,
            _ => return false,
        };
        self.press(w, b);
        true
    }
}

impl Overlay {
    fn commit_text(&mut self, w: Win) {
        let Some((edit, (x, y))) = self.text_edit.take() else { return };
        let text = edit.text();
        edit.destroy();
        if !text.trim().is_empty() {
            // The edit has a small inner margin; align the drawn text with what was typed.
            self.anns.push(Ann::Text((x + w.s(3), y + w.s(4)), text, self.color(), w.s(24)));
        }
        w.invalidate();
    }
}

impl Handler for Overlay {
    fn on_create(&mut self, w: Win) {
        self.strip = Canvas::new(self.frozen.w, STRIP.min(self.frozen.h));
        if self.mode == Mode::Screen {
            let (cx, cy) = window::cursor_pos();
            let m = window::monitor_rect_at(cx, cy);
            self.select_done(w, Rect::new(m.x - self.frozen.x, m.y - self.frozen.y, m.w, m.h));
        }
    }

    fn on_command(&mut self, w: Win, id: u16, _code: u16) {
        match id {
            // The box shows the text in the same order as the picture will.
            500 => {
                if let Some((e, _)) = &self.text_edit {
                    let t = e.text();
                    if t.chars().any(char::is_alphabetic) {
                        if starts_rtl(&t) { e.set_rtl_reading(false) } else { e.set_ltr() }
                    }
                }
            }
            1 if self.text_edit.is_some() => self.commit_text(w),
            2 if self.text_edit.is_some() => {
                if let Some((e, _)) = self.text_edit.take() {
                    e.destroy();
                }
                w.invalidate();
            }
            1 if self.editing => self.finish(w, Btn::Copy), // Enter
            2 => w.close(),                                 // Esc
            _ => {}
        }
    }

    fn on_message(&mut self, w: Win, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        let xy = || ((lparam.0 & 0xFFFF) as i16 as i32, ((lparam.0 >> 16) & 0xFFFF) as i16 as i32);
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                // SAFETY: standard paint cycle.
                unsafe {
                    let dc = BeginPaint(w.hwnd, &mut ps);
                    self.show(w, dc, ps.rcPaint);
                    let _ = EndPaint(w.hwnd, &ps);
                }
                Some(LRESULT(0))
            }
            WM_ERASEBKGND => Some(LRESULT(1)),
            // The overlay covers all monitors pixel by pixel, whatever their scaling.
            WM_DPICHANGED => Some(LRESULT(0)),
            WM_LBUTTONDOWN => {
                let (x, y) = xy();
                self.on_down(w, x, y);
                Some(LRESULT(0))
            }
            WM_MOUSEMOVE => {
                let (x, y) = xy();
                self.on_move(w, x, y);
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                let (x, y) = xy();
                self.on_up(w, x, y);
                Some(LRESULT(0))
            }
            WM_LBUTTONDBLCLK if self.editing => {
                let (x, y) = xy();
                if self.sel.is_some_and(|s| contains(s, x, y)) && self.tool == Tool::Select {
                    self.finish(w, Btn::Copy);
                }
                Some(LRESULT(0))
            }
            WM_RBUTTONUP => {
                if let Some((e, _)) = self.text_edit.take() {
                    e.destroy();
                }
                if self.editing {
                    self.editing = false;
                    self.sel = None;
                    self.anns.clear();
                    w.invalidate();
                } else {
                    w.close();
                }
                Some(LRESULT(0))
            }
            WM_KEYDOWN => self.on_key(w, wparam.0 as u32).then_some(LRESULT(0)),
            WM_GETDLGCODE => Some(LRESULT(DLGC_WANTALLKEYS as isize)),
            WM_SETCURSOR => {
                let (x, y) = self.mouse;
                let id = if self.button_at(w, x, y).is_some() {
                    IDC_HAND
                } else if self.editing && self.tool == Tool::Select {
                    match self.edges_at(w, x, y) {
                        1 | 4 => IDC_SIZEWE,
                        2 | 8 => IDC_SIZENS,
                        3 | 12 => IDC_SIZENWSE,
                        6 | 9 => IDC_SIZENESW,
                        _ if self.sel.is_some_and(|s| contains(s, x, y)) => IDC_SIZEALL,
                        _ => IDC_CROSS,
                    }
                } else {
                    IDC_CROSS
                };
                // SAFETY: system cursor.
                unsafe {
                    if let Ok(c) = LoadCursorW(None, id) {
                        SetCursor(Some(c));
                    }
                }
                Some(LRESULT(1))
            }
            _ => None,
        }
    }

    fn on_activate(&mut self, w: Win, active: bool) {
        // Clicking elsewhere (e.g. Alt+Tab) cancels, like other capture tools — but not while a save dialog is open.
        // What was already drawn is not thrown away because another program came to the front.
        if !active && w.is_visible() && self.drag_is_idle() && self.anns.is_empty() && self.text_edit.is_none() {
            w.close();
        }
    }

    fn on_destroy(&mut self, w: Win) {
        if OPEN.get() == w.hwnd {
            OPEN.set(HWND::default());
        }
        self.strip = None;
    }
}

impl Overlay {
    fn drag_is_idle(&self) -> bool {
        matches!(self.drag, Drag::None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Turn = (fn(), std::sync::mpsc::Sender<()>);

    /// The real window class exists once per process: these tests take turns, in one thread.
    fn in_turn(f: fn()) {
        static TURN: std::sync::OnceLock<std::sync::mpsc::Sender<Turn>> = std::sync::OnceLock::new();
        let queue = TURN.get_or_init(|| {
            let (tx, rx) = std::sync::mpsc::channel::<Turn>();
            std::thread::spawn(move || {
                for (f, done) in rx {
                    f();
                    let _ = done.send(());
                }
            });
            tx
        });
        let (tx, rx) = std::sync::mpsc::channel();
        queue.send((f, tx)).expect("an earlier test in the window thread failed");
        rx.recv().expect("failed, see above");
    }

    #[test]
    fn the_window_is_not_mirrored() {
        in_turn(not_mirrored);
    }

    #[test]
    fn typing_text_in_the_real_window() {
        in_turn(typing);
    }

    struct Hidden;
    impl Handler for Hidden {}

    /// Persian is its own run, because a process has one language: `LBF_SHOT_LANG=fa cargo test`.
    fn lang() -> String {
        std::env::var("LBF_SHOT_LANG").unwrap_or_else(|_| "en".into())
    }

    /// An invisible window and an overlay over a drawn picture: nothing appears on the screen.
    fn overlay() -> (Win, Overlay) {
        std::mem::forget(lbf_win::com::ComGuard::sta());
        let lang = lang();
        lbf_i18n::init(crate::FTL, Some(&lang));
        lbf_ui::init(lbf_core::ThemePref::Dark);
        let spec = WindowSpec {
            class: format!("LBF.Shot.Test.{lang}.{:?}", std::thread::current().id()),
            title: "test".into(),
            width: 100,
            height: 100,
            min_width: 1,
            min_height: 1,
            accept_files: false,
            main: false,
            popup: true,
        };
        let w = window::create(spec, Box::new(Hidden)).unwrap_or_else(|_| panic!("no window"));
        let m = window::monitor_rect_at(0, 0);
        let c = Canvas::new(m.w, m.h).unwrap();
        // SAFETY: drawing into our own canvas.
        unsafe {
            for i in 0..m.h {
                let b = CreateSolidBrush(COLORREF(0x00F0_F0F0 - (i as u32 * 90 / m.h as u32) * 0x0001_0001));
                FillRect(c.dc, &RECT { left: 0, top: i, right: m.w, bottom: i + 1 }, b);
                let _ = DeleteObject(HGDIOBJ(b.0));
            }
            SetBkMode(c.dc, TRANSPARENT);
            for i in 0..12 {
                let t: Vec<u16> = format!("Line {i}: secret 4711-{i:04} and some more words").encode_utf16().collect();
                let _ = TextOutW(c.dc, 120, 120 + i * 24, &t);
            }
            let _ = GdiFlush();
        }
        let o = Overlay {
            frozen: Frozen::from_canvas(c, m.x, m.y),
            strip: Canvas::new(m.w, STRIP),
            mode: Mode::Region,
            seed: 1,
            windows: vec![],
            hover_window: None,
            sel: None,
            editing: false,
            tool: Tool::Select,
            color: 0,
            anns: vec![],
            drawing: None,
            drag: Drag::None,
            mouse: (-1, -1),
            moved: false,
            hover_btn: None,
            owner: w.handle(),
            text_edit: None,
        };
        (w, o)
    }

    fn drag(o: &mut Overlay, w: Win, pts: &[(i32, i32)]) {
        o.on_move(w, pts[0].0, pts[0].1);
        o.on_down(w, pts[0].0, pts[0].1);
        for p in &pts[1..] {
            o.on_move(w, p.0, p.1);
        }
        let l = pts[pts.len() - 1];
        o.on_up(w, l.0, l.1);
    }

    fn shown(o: &Overlay, w: Win) -> Image {
        let b = Canvas::new(o.frozen.w, o.frozen.h).unwrap();
        o.show(w, b.dc, RECT { left: 0, top: 0, right: b.w, bottom: b.h });
        b.to_image()
    }

    fn save(img: &Image, name: &str) {
        if let Ok(d) = std::env::var("LBF_SHOT_PICTURES") {
            img.save(&std::path::Path::new(&d).join(name)).unwrap();
        }
    }

    fn annotate(o: &mut Overlay, w: Win, text: &str) {
        drag(o, w, &[(100, 100), (400, 300), (700, 500)]);
        for (key, pts) in [
            (0x52, vec![(120, 120), (150, 140), (300, 190)]),
            (0x45, vec![(320, 120), (350, 140), (420, 190)]),
            (0x41, vec![(450, 200), (460, 180), (560, 130)]),
            (0x50, vec![(120, 320), (160, 300), (200, 330), (240, 300)]),
            (0x48, vec![(120, 230), (200, 230), (330, 230)]),
            (0x4E, vec![(600, 150)]),
            (0x4E, vec![(640, 150)]),
            (0x42, vec![(180, 260), (200, 270), (340, 296)]),
        ] {
            o.on_key(w, key);
            drag(o, w, &pts);
        }
        o.on_key(w, 0x58);
        drag(o, w, &[(430, 330)]);
        if let Some((e, _)) = &o.text_edit {
            e.set_text(text);
        }
        o.commit_text(w);
    }

    #[test]
    fn the_picture_is_what_was_shown() {
        let lang = lang();
        for text in [if lang == "fa" { "سلام LBF Shot (1)!" } else { "Hello world (1)" }] {
            let (w, mut o) = overlay();
            annotate(&mut o, w, text);
            assert_eq!(o.anns.len(), 9);
            let all = shown(&o, w);
            save(&all, &format!("shown-{lang}.png"));
            let out = o.output(w).unwrap();
            save(&out, &format!("out-{lang}.png"));
            let s = o.sel.unwrap();
            let m = 12; // the frame and its handles
            let mut different = 0;
            for y in m..s.h - m {
                for x in m..s.w - m {
                    let (a, b) = ((((y + s.y) * all.w + x + s.x) * 4) as usize, ((y * out.w + x) * 4) as usize);
                    different += usize::from(all.bgra[a..a + 3] != out.bgra[b..b + 3]);
                }
            }
            assert_eq!(different, 0, "{lang}");
        }
    }

    /// The real window as Windows shows it, which takes a moment after it was drawn.
    fn photograph(w: Win, c: &Canvas) {
        // SAFETY: our own window drawn into our own canvas.
        unsafe {
            let _ = UpdateWindow(w.hwnd);
            for _ in 0..50 {
                let _ = windows::Win32::Graphics::Dwm::DwmFlush();
                assert!(windows::Win32::Storage::Xps::PrintWindow(w.hwnd, c.dc, windows::Win32::Storage::Xps::PRINT_WINDOW_FLAGS(2)).as_bool());
                let _ = GdiFlush();
                // Apart from a few letters, the sample picture is light everywhere, also where it is dimmed.
                let some = || c.pixels().as_chunks::<4>().0.iter().step_by(997);
                if some().filter(|p| p[..3] == [0, 0, 0]).count() * 10 < some().count() {
                    return;
                }
            }
        }
        panic!("the window stays black");
    }

    /// The real window, far outside the screen, has to show the picture the right way round.
    fn not_mirrored() {
        let (_, mut o) = overlay();
        o.sel = Some(Rect::new(100, 100, 600, 400));
        o.editing = true;
        let (fw, fh) = (o.frozen.w, o.frozen.h);
        let w = open(o, -9000, 0, false).unwrap();
        let c = Canvas::new(fw, fh).unwrap();
        photograph(w, &c);
        let img = c.to_image();
        save(&img, &format!("window-{}.png", lang()));
        // The accent-coloured handle at the top left corner of the selection.
        let at = |x: i32, y: i32| {
            let i = ((y * fw + x) * 4) as usize;
            [img.bgra[i], img.bgra[i + 1], img.bgra[i + 2]]
        };
        let accent = lbf_ui::theme::palette().accent.0;
        assert_eq!(at(100, 100), [(accent >> 16) as u8, (accent >> 8) as u8, accent as u8]);
        w.close();
    }

    fn typing() {
        let (_, mut o) = overlay();
        o.sel = Some(Rect::new(100, 100, 600, 400));
        o.editing = true;
        let (fw, fh) = (o.frozen.w, o.frozen.h);
        let w = open(o, -9000, 0, false).unwrap();
        let print = |name: &str| {
            let c = Canvas::new(fw, fh).unwrap();
            photograph(w, &c);
            let img = c.to_image();
            save(&img, &format!("{name}-{}.png", lang()));
            img
        };
        let send = |m: u32, wp: usize, lp: isize| {
            // SAFETY: messages to our own window.
            unsafe { SendMessageW(w.hwnd, m, Some(WPARAM(wp)), Some(LPARAM(lp))) };
        };
        let before = print("type0");
        let at = (400 << 16) | 200;
        send(WM_KEYDOWN, 0x58, 0);
        send(WM_LBUTTONDOWN, 0, at);
        send(WM_LBUTTONUP, 0, at);
        // SAFETY: the text box of our own window.
        let edit = unsafe { GetDlgItem(Some(w.hwnd), 500) }.unwrap();
        let text = lbf_win::wide("سلام LBF Shot (1)!");
        // SAFETY: NUL-terminated text.
        unsafe { SetWindowTextW(edit, windows::core::PCWSTR(text.as_ptr())) }.unwrap();
        print("type1");
        send(WM_COMMAND, 1, 0);
        assert!(print("type2").bgra != before.bgra);
        // With something drawn, losing the focus does not close it; the second start does not open another one.
        send(WM_ACTIVATE, 0, 0);
        start(Mode::Region, w.handle());
        assert_eq!(OPEN.get(), w.hwnd);
        // SAFETY: plain query.
        assert!(unsafe { IsWindow(Some(w.hwnd)) }.as_bool());
        w.close();
    }

    /// Strips are only a way of saving memory: nothing may be cut off or shifted where they meet.
    #[test]
    fn strips_show_the_same_as_one_picture() {
        let (w, mut o) = overlay();
        annotate(&mut o, w, "Hello, a line (1)");
        for (editing, mouse) in [(true, (500, 600)), (false, (STRIP * 2 - 60, STRIP * 3 - 40))] {
            (o.editing, o.mouse) = (editing, mouse);
            let whole = Canvas::new(o.frozen.w, o.frozen.h).unwrap();
            o.paint(w, whole.dc);
            assert!(whole.to_image().bgra == shown(&o, w).bgra, "editing {editing}");
        }
        // Only a part of the window.
        let part = Canvas::new(o.frozen.w, o.frozen.h).unwrap();
        o.show(w, part.dc, RECT { left: 50, top: 70, right: 300, bottom: 70 + STRIP + 9 });
        let (part, whole) = (part.to_image(), shown(&o, w));
        for (x, y, inside) in [(50, 70, true), (299, 78 + STRIP, true), (49, 100, false), (300, 100, false), (100, 69, false), (100, 79 + STRIP, false)] {
            let i = ((y * part.w + x) * 4) as usize;
            assert_eq!(part.bgra[i..i + 3] == whole.bgra[i..i + 3], inside, "{x},{y}");
        }
    }

    /// After every mouse move only what has changed is drawn. It has to look as if everything was.
    #[test]
    fn partly_drawn_looks_the_same() {
        let (w, mut o) = overlay();
        let (fw, fh) = (o.frozen.w, o.frozen.h);
        o.windows = vec![Rect::new(300, 200, 400, 300), Rect::new(0, 0, fw, fh)];
        let screen = Canvas::new(fw, fh).unwrap();
        o.show(w, screen.dc, RECT { left: 0, top: 0, right: fw, bottom: fh });
        let mut parts = 0;
        let mut go = |o: &mut Overlay, x: i32, y: i32| {
            match o.moved_to(w, x, y) {
                Redraw::Nothing => {}
                Redraw::Area(r) => {
                    parts += 1;
                    o.show(w, screen.dc, r);
                }
                Redraw::All => o.show(w, screen.dc, RECT { left: 0, top: 0, right: fw, bottom: fh }),
            }
            assert!(screen.to_image().bgra == shown(o, w).bgra, "{x},{y}");
        };
        for (x, y) in [(50, 60), (52, 61), (90, 130), (290, 190), (310, 210), (330, 260), (720, 260)] {
            go(&mut o, x, y);
        }
        for (x, y) in [(fw - 1, fh - 1), (fw - 3, fh - 5), (fw - 150, 2), (fw - 148, 0), (0, fh - 1), (4, fh - 90), (0, 0)] {
            go(&mut o, x, y);
        }
        assert!(parts >= 8, "{parts}");
        // While drawing there is no magnifier; only the buttons react.
        (o.sel, o.editing) = (Some(Rect::new(100, 100, 600, 400)), true);
        o.moved_to(w, 200, 200);
        assert_eq!(o.moved_to(w, 210, 220), Redraw::Nothing);
        let t = o.toolbar_rect(w).unwrap();
        assert_eq!((o.moved_to(w, t.x + 20, t.y + 20), o.moved_to(w, t.x + 21, t.y + 20)), (Redraw::All, Redraw::Nothing));
    }

    #[test]
    fn the_last_row_and_column_can_be_selected() {
        let (w, mut o) = overlay();
        let (fw, fh) = (o.frozen.w, o.frozen.h);
        drag(&mut o, w, &[(fw - 200, fh - 100), (fw - 50, fh - 50), (fw - 1, fh - 1)]);
        assert_eq!(o.sel, Some(Rect::new(fw - 200, fh - 100, 200, 100)));
    }

    #[test]
    fn a_moved_selection_stays_on_the_screen() {
        let (w, mut o) = overlay();
        drag(&mut o, w, &[(100, 100), (200, 200), (300, 300)]);
        drag(&mut o, w, &[(200, 200), (100, 100), (2, 2)]);
        assert_eq!(o.sel, Some(Rect::new(0, 0, 200, 200)));
        drag(&mut o, w, &[(200, 100), (100, 100), (0, 100)]);
        assert!(o.sel.unwrap().w >= 2, "{:?}", o.sel);
    }

    #[test]
    fn a_dot_with_the_pen() {
        let (w, mut o) = overlay();
        drag(&mut o, w, &[(100, 300), (200, 400), (300, 600)]);
        let before = o.output(w).unwrap();
        o.on_key(w, 0x50);
        drag(&mut o, w, &[(200, 550)]);
        assert!(o.output(w).unwrap().bgra != before.bgra);
    }

    #[test]
    #[ignore]
    fn paint_time() {
        let (w, mut o) = overlay();
        annotate(&mut o, w, "Hello");
        o.mouse = (500, 600);
        let c = Canvas::new(o.frozen.w, o.frozen.h).unwrap();
        let t = std::time::Instant::now();
        for _ in 0..50 {
            o.show(w, c.dc, RECT { left: 0, top: 0, right: c.w, bottom: c.h });
        }
        println!("PAINT {}x{}: {:.1} ms", o.frozen.w, o.frozen.h, t.elapsed().as_secs_f64() * 20.0);
        (o.editing, o.sel) = (false, None);
        let t = std::time::Instant::now();
        for i in 0..50 {
            if let Redraw::Area(r) = o.moved_to(w, 500 + i, 600) {
                o.show(w, c.dc, r);
            }
        }
        println!("PAINT mouse move: {:.1} ms", t.elapsed().as_secs_f64() * 20.0);
    }
}
