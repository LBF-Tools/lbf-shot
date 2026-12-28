// SPDX-License-Identifier: MIT
//! Text recognition: the built-in Windows OCR engine through the SDK crate `lbf-ocr` (shared with LBF Clip).

use crate::capture::Image;
pub use lbf_ocr::OcrError;

/// Recognizes text; lines are separated by `\n`. Call from a background (MTA) thread.
pub fn recognize(img: &Image) -> Result<String, OcrError> {
    lbf_ocr::recognize(img.w.max(0) as u32, img.h.max(0) as u32, &img.bgra)
}
