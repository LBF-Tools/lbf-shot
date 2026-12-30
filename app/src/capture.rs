// SPDX-License-Identifier: MIT
//! Screen capture (GDI, all monitors), cropped images, clipboard DIB and WIC encoding.

use lbf_ui::layout::Rect;
use std::path::Path;
use windows::Win32::Foundation::{GENERIC_WRITE, HWND, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

/// A BGRA image (top-down rows, opaque).
#[derive(Clone)]
pub struct Image {
    pub w: i32,
    pub h: i32,
    pub bgra: Vec<u8>,
}

/// The frozen virtual screen, held in a DIB section selected into a memory DC.
pub struct Frozen {
    /// Virtual-screen origin in physical screen coordinates.
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
}

fn bitmap_info(w: i32, h: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Memory DC with a 32-bpp top-down DIB section of `w`×`h`.
pub struct Canvas {
    pub dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    pub bits: *mut u8,
    pub w: i32,
    pub h: i32,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Option<Canvas> {
        // SAFETY: standard DIB-section creation; objects released in Drop.
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let bi = bitmap_info(w, h);
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(screen), &bi, DIB_RGB_COLORS, &mut bits, None, 0);
            ReleaseDC(None, screen);
            let bmp = match bmp {
                Ok(b) if !bits.is_null() => b,
                _ => {
                    let _ = DeleteDC(dc);
                    return None;
                }
            };
            let old = SelectObject(dc, HGDIOBJ(bmp.0));
            Some(Canvas { dc, bmp, old, bits: bits as *mut u8, w, h })
        }
    }

    pub fn pixels(&self) -> &[u8] {
        // SAFETY: the DIB section holds w*h*4 bytes while the canvas lives; GDI is flushed by callers.
        unsafe { std::slice::from_raw_parts(self.bits, (self.w * self.h * 4) as usize) }
    }

    pub fn to_image(&self) -> Image {
        // SAFETY: flush pending GDI drawing before reading the bits.
        unsafe {
            let _ = GdiFlush();
        }
        let mut bgra = self.pixels().to_vec();
        for px in bgra.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        Image { w: self.w, h: self.h, bgra }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: objects created in `new`.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bmp.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

impl Frozen {
    /// Copies all monitors (physical pixels; the process is Per-Monitor-V2 aware).
    pub fn grab() -> Option<Frozen> {
        // SAFETY: metrics queries and a BitBlt from the screen DC into our DIB section.
        unsafe {
            let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            let c = Canvas::new(w, h)?;
            let screen = GetDC(None);
            let _ = BitBlt(c.dc, 0, 0, w, h, Some(screen), x, y, SRCCOPY | CAPTUREBLT);
            ReleaseDC(None, screen);
            let _ = GdiFlush();
            let c = std::mem::ManuallyDrop::new(c);
            Some(Frozen { x, y, w, h, dc: c.dc, bmp: c.bmp, old: c.old, bits: c.bits })
        }
    }

    #[cfg(test)]
    pub fn from_canvas(c: Canvas, x: i32, y: i32) -> Frozen {
        let c = std::mem::ManuallyDrop::new(c);
        Frozen { x, y, w: c.w, h: c.h, dc: c.dc, bmp: c.bmp, old: c.old, bits: c.bits }
    }

    /// Colour at client (virtual-screen-relative) coordinates as 0xRRGGBB.
    pub fn pixel(&self, px: i32, py: i32) -> Option<u32> {
        if px < 0 || py < 0 || px >= self.w || py >= self.h {
            return None;
        }
        // SAFETY: bounds checked above; the DIB holds w*h*4 bytes.
        unsafe {
            let p = self.bits.add(((py * self.w + px) * 4) as usize);
            Some(((*p.add(2) as u32) << 16) | ((*p.add(1) as u32) << 8) | *p as u32)
        }
    }
}

impl Drop for Frozen {
    fn drop(&mut self) {
        // SAFETY: objects created in `grab`.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bmp.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Visible top-level window frames in z-order (top first), in client coordinates of the frozen screen.
pub fn window_rects(origin: (i32, i32), skip: &[HWND]) -> Vec<Rect> {
    struct Ctx<'a> {
        out: Vec<Rect>,
        origin: (i32, i32),
        skip: &'a [HWND],
    }
    unsafe extern "system" fn each(h: HWND, lp: windows::Win32::Foundation::LPARAM) -> BOOL {
        // SAFETY: lp points to our Ctx for the duration of EnumWindows.
        unsafe {
            let ctx = &mut *(lp.0 as *mut Ctx);
            if ctx.skip.contains(&h) || !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
                return BOOL(1);
            }
            // Not the desktop (a click there means the monitor) and nothing the mouse goes through.
            let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            let mut class = [0u16; 32];
            let n = GetClassNameW(h, &mut class) as usize;
            if ex & WS_EX_TRANSPARENT.0 != 0 || matches!(String::from_utf16_lossy(&class[..n]).as_str(), "Progman" | "WorkerW") {
                return BOOL(1);
            }
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
            if cloaked != 0 {
                return BOOL(1);
            }
            let mut r = RECT::default();
            if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_err() {
                let _ = GetWindowRect(h, &mut r);
            }
            if r.right - r.left > 8 && r.bottom - r.top > 8 {
                ctx.out.push(Rect::new(r.left - ctx.origin.0, r.top - ctx.origin.1, r.right - r.left, r.bottom - r.top));
            }
            BOOL(1)
        }
    }
    let mut ctx = Ctx { out: Vec::new(), origin, skip };
    // SAFETY: callback only runs during this call.
    unsafe {
        let _ = EnumWindows(Some(each), windows::Win32::Foundation::LPARAM(&mut ctx as *mut _ as isize));
    }
    ctx.out
}

impl Image {
    /// CF_DIB payload: BITMAPINFOHEADER + bottom-up 32-bpp rows.
    pub fn to_dib(&self) -> Vec<u8> {
        let mut hdr = bitmap_info(self.w, self.h).bmiHeader;
        hdr.biHeight = self.h;
        hdr.biSizeImage = (self.w * self.h * 4) as u32;
        let mut out = Vec::with_capacity(40 + self.bgra.len());
        // SAFETY: BITMAPINFOHEADER is plain data.
        out.extend_from_slice(unsafe { std::slice::from_raw_parts(&hdr as *const _ as *const u8, 40) });
        let stride = (self.w * 4) as usize;
        for row in self.bgra.chunks_exact(stride).rev() {
            out.extend_from_slice(row);
        }
        out
    }

    pub fn copy_to_clipboard(&self, owner: Option<HWND>) -> bool {
        lbf_win::clipboard::Opened::open(owner).is_some_and(|c| c.empty() && c.set_bytes(lbf_win::clipboard::CF_DIB, &self.to_dib()))
    }

    /// Saves as PNG, or JPEG when the extension is .jpg/.jpeg.
    pub fn save(&self, path: &Path) -> windows::core::Result<()> {
        let jpeg = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"));
        let wpath = lbf_win::wide::wide_path(path);
        // SAFETY: WIC COM calls with valid arguments; the pixel buffer outlives WriteSource.
        unsafe {
            let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory2, None, CLSCTX_INPROC_SERVER)?;
            let bitmap = factory.CreateBitmapFromMemory(self.w as u32, self.h as u32, &GUID_WICPixelFormat32bppBGRA, (self.w * 4) as u32, &self.bgra)?;
            let stream = factory.CreateStream()?;
            stream.InitializeFromFilename(windows::core::PCWSTR(wpath.as_ptr()), GENERIC_WRITE.0)?;
            let container = if jpeg { GUID_ContainerFormatJpeg } else { GUID_ContainerFormatPng };
            let encoder = factory.CreateEncoder(&container, std::ptr::null())?;
            encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
            let mut frame = None;
            let mut props = None;
            encoder.CreateNewFrame(&mut frame, &mut props)?;
            let frame = frame.ok_or_else(windows::core::Error::empty)?;
            frame.Initialize(props.as_ref())?;
            frame.SetSize(self.w as u32, self.h as u32)?;
            let mut fmt = if jpeg { GUID_WICPixelFormat24bppBGR } else { GUID_WICPixelFormat32bppBGRA };
            frame.SetPixelFormat(&mut fmt)?;
            frame.WriteSource(&bitmap, std::ptr::null())?;
            frame.Commit()?;
            encoder.Commit()?;
        }
        Ok(())
    }
}

/// Default file name, e.g. `LBF Shot 1405-10-01 142233.png` (Solar Hijri date in the Persian UI).
pub fn default_name(ext: &str) -> String {
    // SAFETY: plain query.
    let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let jdn = lbf_calendar::gregorian_to_jdn(lbf_calendar::Date::new(st.wYear as i64, st.wMonth as u32, st.wDay as u32));
    let d = if lbf_i18n::lang() == "fa" { lbf_calendar::jdn_to_jalali(jdn) } else { lbf_calendar::jdn_to_gregorian(jdn) };
    format!("LBF Shot {}-{:02}-{:02} {:02}{:02}{:02}.{ext}", d.year, d.month, d.day, st.wHour, st.wMinute, st.wSecond)
}
