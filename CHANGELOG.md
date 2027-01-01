# Changelog

## 0.1.1 — unreleased

- **Less memory while you select:** the screen is held once instead of twice (one 1920×1200 screen: 19 → 11 MB; more with larger or
  several screens).
- Moving the mouse only redraws what has changed (one 1920×1200 screen: 7.5 → 0.6 ms).
- When LBF Shot is started for a screenshot, the frozen screen appears before the tray icon and the key are set up.

## 0.1.0 — 2027-01-01

- OCR moved into the SDK crate `lbf-ocr` (shared with LBF Clip); behaviour unchanged.
- Dark-mode check boxes use the dark visual style with readable labels (`lbf-ui`).
- Scrolling capture: PrintWindow frames, posted wheel (or scroll-bar) messages, row-fingerprint stitching that skips
  static headers/footers and scroll bars; up to 30,000 px; Esc stops; copied + save dialog.
- Frozen-screen overlay across all monitors: region drag, window snapping, monitor click, magnifier with pixel colour, move/resize selection.
- Annotations: rectangle, ellipse, arrow, pen, highlighter, numbered steps, pixelate; colours; undo.
- Copy, save PNG/JPEG (dated names, Solar Hijri in Persian UI), pin to screen (zoom, opacity), OCR via Windows.Media.Ocr with result window.
- Tray app with Print Screen hotkey + fallbacks, Windows Print-Screen setting detection, start with Windows.
- Text annotation tool (X): in-place edit box, IME-capable, mixed-direction text.
- Checked before the first release (2026-12-30), fixed:
  - in the Persian UI the whole frozen screen, and pinned pictures, were shown as a mirror image;
  - the scrolling capture of programs with a right-to-left window was mirrored;
  - cancelling the save dialog, or a clipboard in use by another program, threw the picture away;
  - another program coming to the front threw away what was drawn; Print Screen pressed twice photographed the overlay itself;
  - from 150 % scaling on, lines, steps and pixelated areas in the saved picture were smaller than shown;
  - the last column and row of the screen could not be selected; a selection could be moved off the screen;
  - Persian text with English words was drawn in the wrong order; the highlighter made dark colours unreadable; a click with the
    pen drew nothing; a click on the desktop took all monitors instead of one;
  - overlay and pins changed their size on monitors with another scaling.
- Pixelated blocks are larger and slightly random, so that the text cannot be worked out from them as easily.
- Not yet: Windows.Graphics.Capture/DXGI backends, recording.
