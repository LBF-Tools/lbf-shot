# LBF Shot

**Screenshots with annotation, pinning and text recognition (OCR)** — part of [LBF Tools](https://github.com/LBF-Tools).

[فارسی](README.fa.md)

Press **Print Screen** (or `Ctrl+Print Screen` / `Win+Alt+S` if it is taken) and the screen freezes:

- **Select** a region by dragging, or click to take the highlighted **window** (or the whole monitor). A magnifier shows exact pixels and the colour under the cursor.
- **Annotate:** rectangle, ellipse, arrow, pen, highlighter, numbered steps, **text** (any language, IME-capable), pixelate (hides details; for passwords and the like, better leave them out of the picture); pick a colour; undo. Shift keeps squares/circles. The selection can still be moved and resized.
- **Output:** Copy (`Enter` / `Ctrl+C`), Save as PNG/JPEG (`Ctrl+S`, dated file name — Solar Hijri in the Persian UI), **Pin to screen** (`F3`), or **Copy text** (`T`) using the OCR engine built into Windows.
- **Pins** are always-on-top images: drag to move, wheel to zoom, Ctrl+wheel for transparency, double-click or Esc to close, right-click for more.
- Tray menu: capture region, full screen, copy text from screen, start with Windows. Command line: `lbfshot --region | --screen | --ocr | --background`.

If Windows' own *"Use the Print screen key to open screen capture"* setting is on, LBF Shot uses a fallback hotkey and
offers a shortcut to that setting in its tray menu.

OCR languages are the ones installed in Windows (Settings → Time & language → Language). Nothing leaves your PC.
- **Scrolling capture** (tray menu, or `lbfshot --scroll`): select the part of a window that scrolls; LBF Shot scrolls it
  for you (window messages — your mouse and keyboard stay free, and the window may even be covered) and stitches one
  long image, keeping sticky headers and footers once. Press Esc to stop early; it is copied and offered for saving.

## Install

Portable: download the zip from [Releases](https://github.com/LBF-Tools/lbf-shot/releases), extract it anywhere and run
`lbfshot.exe`. The program is not signed yet, so Windows SmartScreen may warn on first start; `SHA256SUMS` on the release
page lets you check the download.

## Uninstall

1. Right-click the tray icon, untick **Start with Windows** if it is ticked, then choose **Exit**.
2. Delete the folder you extracted it to.
3. To delete your settings and data too, delete `%APPDATA%\LBF\shot` and `%LOCALAPPDATA%\LBF\shot`, as far as they exist. Pictures you saved are not in them and stay.

With a file named `portable` next to the program, its data is in the `data` folder there instead. Preferences shared by all LBF
tools are in `%APPDATA%\LBF\common.toml`.

[Code signing policy](https://github.com/LBF-Tools/.github/blob/main/CODE_SIGNING.md) · [Privacy](https://github.com/LBF-Tools/.github/blob/main/PRIVACY.md)

MIT License.
