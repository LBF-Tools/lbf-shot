// SPDX-License-Identifier: MIT
//! Scrolling capture: grabs a region of a window, scrolls the pane under it with posted wheel messages (no real input,
//! no focus change), and stitches the frames by matching row fingerprints. Static headers, footers and scroll bars
//! are recognised and kept once.

use crate::capture::{Canvas, Image};
use lbf_ui::layout::Rect;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::GdiFlush;
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Stop growing past this height (pixels).
pub const MAX_HEIGHT: usize = 30_000;

/// The window under a screen point and its top-level ancestor.
pub fn target_at(x: i32, y: i32) -> Option<(HWND, HWND)> {
    // SAFETY: plain window queries.
    unsafe {
        let child = WindowFromPoint(POINT { x, y });
        if child.is_invalid() {
            return None;
        }
        Some((child, GetAncestor(child, GA_ROOT)))
    }
}

/// The deepest visible child of `top` at a screen point (the pane that should receive the wheel).
pub fn pane_at(top: HWND, x: i32, y: i32) -> HWND {
    let mut cur = top;
    // SAFETY: plain window queries.
    unsafe {
        loop {
            let mut p = POINT { x, y };
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(cur, &mut p);
            let c = ChildWindowFromPointEx(cur, p, CWP_SKIPINVISIBLE | CWP_SKIPTRANSPARENT);
            if c.is_invalid() || c == cur {
                return cur;
            }
            cur = c;
        }
    }
}

/// `region` (screen coordinates) of `top`, rendered by the window itself (works when it is covered).
fn grab(top: HWND, region: Rect) -> Option<Image> {
    let mut wr = RECT::default();
    // SAFETY: own canvas; PrintWindow renders into it.
    unsafe {
        GetWindowRect(top, &mut wr).ok()?;
        let (ww, wh) = (wr.right - wr.left, wr.bottom - wr.top);
        let c = Canvas::new(ww, wh)?;
        if !PrintWindow(top, c.dc, PRINT_WINDOW_FLAGS(2)).as_bool() {
            return None;
        }
        let _ = GdiFlush();
        let mut full = c.to_image();
        // Windows of right-to-left programs come out as a mirror image, unless they have no frame.
        let (style, ex) = (GetWindowLongW(top, GWL_STYLE) as u32, GetWindowLongW(top, GWL_EXSTYLE) as u32);
        if ex & WS_EX_LAYOUTRTL.0 != 0 && style & (WS_THICKFRAME | WS_CAPTION).0 != 0 {
            for row in full.bgra.chunks_exact_mut(ww as usize * 4) {
                row.as_chunks_mut::<4>().0.reverse();
            }
        }
        let (ox, oy) = (region.x - wr.left, region.y - wr.top);
        let (x0, y0) = (ox.max(0), oy.max(0));
        let (x1, y1) = ((ox + region.w).min(ww), (oy + region.h).min(wh));
        if x1 - x0 < 8 || y1 - y0 < 8 {
            return None;
        }
        let (w, h) = (x1 - x0, y1 - y0);
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for y in y0..y1 {
            let s = ((y * ww + x0) * 4) as usize;
            bgra.extend_from_slice(&full.bgra[s..s + (w * 4) as usize]);
        }
        Some(Image { w, h, bgra })
    }
}

/// One fingerprint per row, ignoring the outer tenth on each side (scroll bars, carets at the edge).
fn row_hashes(img: &Image) -> Vec<u64> {
    let (a, b) = ((img.w / 10) as usize, (img.w - img.w / 10) as usize);
    (0..img.h as usize)
        .map(|y| {
            let row = &img.bgra[(y * img.w as usize + a) * 4..(y * img.w as usize + b) * 4];
            let mut h = std::collections::hash_map::DefaultHasher::new();
            row.hash(&mut h);
            h.finish()
        })
        .collect()
}

/// Rows that did not change at the top (`head`) and bottom (`foot`) between two frames.
fn static_edges(p: &[u64], n: &[u64]) -> (usize, usize) {
    let h = p.len();
    let head = p.iter().zip(n).take_while(|(a, b)| a == b).count();
    if head == h {
        return (h, 0);
    }
    let foot = p.iter().rev().zip(n.iter().rev()).take_while(|(a, b)| a == b).count().min(h / 3);
    (head.min(h / 3), foot)
}

/// How far the content moved up (pixels) between `p` and `n`, or None when it did not move / cannot be matched.
pub fn offset(p: &[u64], n: &[u64]) -> Option<(usize, usize, usize)> {
    let h = p.len();
    let (head, foot) = static_edges(p, n);
    if head >= h || h - head - foot < 24 {
        return None;
    }
    let area = h - head - foot;
    let k = (area / 4).clamp(8, 64);
    let s = h - foot - k; // band at the bottom of the previous frame's scrolling area
    let mut best: Option<(usize, usize)> = None;
    for dy in 1..=(s - head) {
        let start = s - dy;
        let hits = (0..k).filter(|i| n[start + i] == p[s + i]).count();
        if hits * 10 >= k * 9 && best.is_none_or(|(_, b)| hits > b) {
            best = Some((dy, hits));
            if hits == k {
                break;
            }
        }
    }
    best.map(|(dy, _)| (dy, head, foot))
}

fn rows(img: &Image, from: usize, to: usize) -> &[u8] {
    &img.bgra[from * img.w as usize * 4..to * img.w as usize * 4]
}

/// Posts one scroll step to `pane`: wheel first; `fallback` uses scroll-bar line messages instead.
fn scroll(pane: HWND, at: POINT, notches: i32, fallback: bool) {
    // SAFETY: posted messages only.
    unsafe {
        if fallback {
            for _ in 0..notches * 3 {
                let _ = PostMessageW(Some(pane), WM_VSCROLL, WPARAM(SB_LINEDOWN.0 as usize), LPARAM(0));
            }
        } else {
            let delta = (-120 * notches) as i16 as u16 as usize;
            let lp = ((at.y as i16 as u16 as isize) << 16) | (at.x as i16 as u16 as isize);
            let _ = PostMessageW(Some(pane), WM_MOUSEWHEEL, WPARAM(delta << 16), LPARAM(lp));
        }
    }
}

/// Waits for the window to settle after a scroll (smooth scrolling) and returns the frame.
fn settled(top: HWND, region: Rect) -> Option<Image> {
    let t = Instant::now();
    std::thread::sleep(Duration::from_millis(120));
    let mut last = grab(top, region)?;
    while t.elapsed() < Duration::from_millis(900) {
        std::thread::sleep(Duration::from_millis(90));
        let next = grab(top, region)?;
        if next.bgra == last.bgra {
            return Some(next);
        }
        last = next;
    }
    Some(last)
}

fn esc_pressed() -> bool {
    // SAFETY: reads the key state only.
    unsafe { GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000 != 0 }
}

/// Captures `region` (screen coordinates) of `top`, scrolling `pane` until the end, Esc or [`MAX_HEIGHT`].
pub fn capture(top: HWND, pane: HWND, region: Rect) -> Result<Image, String> {
    let first = grab(top, region).ok_or_else(String::new)?;
    let (w, h) = (first.w, first.h as usize);
    let at = POINT { x: region.x + region.w / 2, y: region.y + region.h / 2 };
    let notches = (first.h / 160).clamp(1, 5);
    let mut prev_hash = row_hashes(&first);
    let mut prev = first.clone();
    let mut body: Option<Vec<u8>> = None; // rows above the footer, once the footer is known
    let mut foot_rows = 0;
    let mut fallback = false;
    let mut still = 0;
    while !esc_pressed() {
        scroll(pane, at, notches, fallback);
        let Some(next) = settled(top, region) else { break };
        if next.w != w || next.h as usize != h {
            break; // the window was resized
        }
        let nh = row_hashes(&next);
        match offset(&prev_hash, &nh) {
            Some((dy, _head, foot)) => {
                still = 0;
                let b = body.get_or_insert_with(|| {
                    foot_rows = foot;
                    rows(&first, 0, h - foot).to_vec()
                });
                let foot = foot_rows;
                b.extend_from_slice(rows(&next, h - foot - dy, h - foot));
                prev = next;
                prev_hash = nh;
                if b.len() / (w as usize * 4) >= MAX_HEIGHT {
                    break;
                }
            }
            None => {
                // Nothing moved: try the other scrolling method once, then stop at the end.
                still += 1;
                if body.is_none() && !fallback {
                    fallback = true;
                    continue;
                }
                if still >= 2 {
                    break;
                }
            }
        }
    }
    let Some(mut b) = body else { return Ok(first) };
    b.extend_from_slice(rows(&prev, h - foot_rows, h));
    let total = b.len() / (w as usize * 4);
    Ok(Image { w, h: total as i32, bgra: b })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(lines: &[u64]) -> Vec<u64> {
        lines.to_vec()
    }

    #[test]
    fn finds_offsets_with_static_edges() {
        // 100 rows of content scrolled by 17, with a 5-row header and a 4-row footer that stay put.
        let content: Vec<u64> = (1000..1300).collect();
        let mk = |top: usize| -> Vec<u64> {
            let mut v: Vec<u64> = (0..5).collect();
            v.extend(&content[top..top + 91]);
            v.extend(900..904);
            v
        };
        let (a, b) = (frame(&mk(0)), frame(&mk(17)));
        assert_eq!(offset(&a, &b), Some((17, 5, 4)));
        assert_eq!(offset(&a, &a), None);
        // A few changed rows (a blinking caret) do not break the match.
        let mut c = mk(30);
        c[60] = 1;
        c[61] = 2;
        assert_eq!(offset(&a, &c).map(|o| o.0), Some(30));
    }
}
