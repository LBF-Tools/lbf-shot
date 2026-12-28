# Changelog

## 0.1.0 — unreleased

- OCR moved into the SDK crate `lbf-ocr` (shared with LBF Clip); behaviour unchanged.
- Dark-mode check boxes use the dark visual style with readable labels (`lbf-ui`).
- Scrolling capture: PrintWindow frames, posted wheel (or scroll-bar) messages, row-fingerprint stitching that skips
  static headers/footers and scroll bars; up to 30,000 px; Esc stops; copied + save dialog.
- Frozen-screen overlay across all monitors: region drag, window snapping, monitor click, magnifier with pixel colour, move/resize selection.
- Annotations: rectangle, ellipse, arrow, pen, highlighter, numbered steps, pixelate; colours; undo.
- Copy, save PNG/JPEG (dated names, Solar Hijri in Persian UI), pin to screen (zoom, opacity), OCR via Windows.Media.Ocr with result window.
- Tray app with Print Screen hotkey + fallbacks, Windows Print-Screen setting detection, start with Windows.
- Text annotation tool (X): in-place edit box, IME-capable, mixed-direction text.
- Not yet: Windows.Graphics.Capture/DXGI backends, recording.
