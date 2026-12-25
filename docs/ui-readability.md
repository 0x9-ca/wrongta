# Readability of the Wrongta Printer Tool window

This guide explains how the program applies readability guidance and scales the interface.

## Guidance used

1. Microsoft Fluent type ramp for Windows apps. Caption 12 px, Body 14 px, Body Strong 14 px, Subtitle 20 px, Title 28 px, all in effective pixels (they scale with the display). Caption is the smallest size in the ramp. Source: https://learn.microsoft.com/en-us/windows/apps/design/signature-experiences/typography
2. Windows text scaling. Settings > Accessibility > Text size lets a user make text 100 to 225 percent larger. Apps are expected to respect it. Source: https://learn.microsoft.com/en-us/windows/apps/design/input/text-scaling
3. Windows DPI. Desktop programs should be per-monitor DPI aware (v2) so they stay sharp and the right size on every monitor and when moved between monitors. Source: https://learn.microsoft.com/en-us/windows/win32/hidpi/high-dpi-desktop-application-development-on-windows
4. WCAG 2.2 (https://www.w3.org/TR/WCAG22/):
   - 1.4.3 Contrast (Minimum): text at least 4.5:1 against its background (3:1 for large text).
   - 1.4.4 Resize Text: text can be enlarged to 200 percent without loss of content or function.
   - 1.4.8 Visual Presentation (AAA): lines no longer than 80 characters.
   - 1.4.11 Non-text Contrast: controls and their states at least 3:1.
   - 1.4.12 Text Spacing: content still works when line, paragraph and word spacing grow.
5. egui and eframe 0.38 (the versions in Cargo.lock):
   - Sizes are in points. egui draws at pixels_per_point = zoom_factor x native_pixels_per_point (egui context.rs).
   - egui-winit sets native_pixels_per_point from the window's scale factor on every frame and on a DPI change (egui-winit lib.rs).
   - Context::set_zoom_factor scales the whole interface.
   - Options::zoom_with_keyboard is on by default: Ctrl+plus, Ctrl+minus and Ctrl+0 zoom (egui memory/mod.rs).
   - Style::text_styles holds the size of each text style. The egui defaults are Small 9, Body 13, Button 13, Monospace 13, Heading 18.

## What the program did before this guide

- DPI: winit 0.30.13 makes the process per-monitor DPI aware v2 when its event loop starts and handles WM_DPICHANGED. So the display scale (100, 125, 150 percent and so on) was already followed, also when the window moves to another monitor.
- Text size: not followed. The program only read the display scale.
- Keyboard zoom: worked (egui default) but was not remembered across restarts.
- Type: egui defaults. Small text was 9 points, below the 12 point Caption minimum. Help text and tags used Small with the weak text colour (the normal text at 60 percent), about 2.7:1 on the dark panel, below 4.5:1.
- Layout: each setting was a two column grid sized by its content, so help text wrapped in a narrow column and the rest of a wide window stayed empty.

## What the program does now

The sizes and colours are in crates/rongta-gui/src/gui/style.rs, the text size rule in gui/text_size.rs.

- Type scale: Small 12, Body 14, Button 14, Monospace 13, Heading 20 points. Help text uses Body.
- Colours: one palette, below.
- Nothing fades or moves by itself (animation_time is 0).
- Pages: the texts of a page are at most 800 points wide. A page with a preview shows it beside the controls, or below them in a narrow window. The Text size control and the name of the selected printer stay in the title row.
- Small windows: below 760 points of width or 460 points of height, the tabs, the pages and the printers become drop-down lists ("Page", "Page of Print", "Printer") and everything scrolls as one column. The smallest window is 900 x 560 points at 100 percent, so this happens from 120 percent text size on in the smallest window, and from 160 percent on in a window of the size it starts with (1180 x 760).
- Writing systems: the fonts inside the program lack Chinese, Japanese, Korean, Thai, Arabic and Hebrew. When such a character comes up, the program reads a font of Windows that has it. Nothing is loaded before, and characters without a font stay boxes. This has not been tried on Windows.
- Screen readers: every control has a name, which the accessibility interface of egui (AccessKit) passes to Windows. Narrator and NVDA have not been tried.
- Every control can be reached and has a name in the smallest window and in the one the program starts with, at up to 300 percent text size. The tests in gui/layout_tests.rs check all pages and dialogs for this.
- Settings button bar: the bar sits directly under each tab's own settings, the Windows queue settings tab included, so its position differs between tabs. The settings area scrolls only when the settings and the bar cannot fit in the window, and it keeps a height of at least 120 points. Test: the_settings_bar_sits_right_under_each_tab_and_no_tab_scrolls.
- Layout: each setting is one row. Its name, tags and help are on the left, the control is on the right. The rows use the window width up to 1100 points. The help column is at most 600 points wide (about 80 characters at Body size). Below 640 points of width the control moves under the help text.
- Settings that are not supported on the RP332 show their control disabled, with the reason in the help text.
- Text size: see the rule below.

## Colour palette

The program uses these colours for text and nothing else (constants at the top of crates/rongta-gui/src/gui/style.rs). The paper of a preview is white with black dots, like the real one. Contrast is the WCAG 2.2 ratio against the panel (gray 27), the text field (gray 10) and the selected list entry (RGB 0, 70, 100). The host test the_type_scale_and_text_colours_meet_the_guidance checks every one at 4.5:1 or more on all three.

| Role | RGB | Panel | Text field | Selected entry | Used for |
|---|---|---|---|---|---|
| Normal text | 205, 205, 205 | 10.8:1 | 12.5:1 | 6.4:1 | All text unless named below |
| Weak text | 175, 175, 175 | 7.9:1 | 9.0:1 | 4.7:1 | Help text, secondary lines, the "stored only" tag, the "info" log tag |
| Accent (blue) | 140, 190, 240 | 8.8:1 | 10.1:1 | 5.2:1 | The "Windows property sheet" tag, the DEMO badge, the "sent" and "received" log tags, links |
| Warning (amber) | 255, 196, 100 | 10.9:1 | 12.6:1 | 6.5:1 | Warnings (one line, all amber), the "modified" mark |
| Error (light red) | 255, 140, 130 | 7.7:1 | 8.8:1 | 4.5:1 | The "not supported" tag, the head of an error message, "offline" and status flags that are set, the "error" log tag |
| Success (green) | 130, 215, 140 | 9.9:1 | 11.4:1 | 5.9:1 | The "sent to printer" tag, "online", status flags that are clear, the "ok" log tag |

Rules:

- The warning label and text share one amber line. The colour identifies the warning, so it needs no leading symbol. A printer with a duplicate serial number keeps its name, port, serial and model in the normal text colour and gets the amber line "duplicate serial number". The Dashboard explains it.
- An error shows its head (the text before the first colon) in the error colour and the rest in the normal text colour.
- An Activity log entry is a short coloured tag (error, ok, sent, received, info) and the message in the normal text colour.
- No bright yellow or yellow-green anywhere. The test checks that no palette colour has a hue from 48 to 95 degrees and that the warning colour is amber (hue 25 to 45 degrees, here 37).
- egui's own warning and error colours and the selection fill are set to the palette, so egui's widgets use them too. The selection fill is darker than egui's (0, 92, 128) so the amber line keeps 4.5:1 on a selected entry. The save buttons use the same fill with bold white text (10.2:1). They match the size and spacing of the other buttons in their row.
- A thin vertical line in the dim separator colour separates "Printers" from "Total count: N" in the list heading.

## Text size rule

The title row shows "Text size: N%" with [-] and [+] buttons.

- The value is a whole percent from 50 to 300. It sets egui's zoom factor (N / 100), which scales the whole window.
- [+] and Ctrl+plus (or Ctrl+=) make it 10 points larger. [-] and Ctrl+minus make it 10 points smaller. The value stays within 50 to 300.
- Ctrl+0 sets it to the Windows Text size value.
- egui's own keyboard zoom is turned off, so the program handles these keys itself.
- Remembered: every change is written to text-size.txt in the program's settings folder (%APPDATA%\Wrongta). The file is one line with the whole percent, for example "130". It is written like the [settings files](design.md#settings-files): to a temporary file first, which is then renamed over the old one, and with the user's ordinary rights when only this program runs as administrator. A failed write is logged in the Activity log and the program carries on.
- At start: the remembered value. Without a file, the Windows Text size value. A file that cannot be read, is longer than 16 bytes, or does not hold 2 or 3 ASCII digits from 50 to 300 (spaces and line ends around them allowed) gives the Windows Text size value and one error entry in the Activity log. The program never stops on a bad file.
- Windows Text size: the program reads HKCU\Software\Microsoft\Accessibility, TextScaleFactor (the value Settings > Accessibility > Text size writes, 100 to 225, anything else or missing counts as 100) at start and every 2 seconds. winit handles WM_SETTINGCHANGE inside its own window procedure and does not pass it on, so the program polls. The read uses fixed wide strings made at compile time and allocates nothing. When the value changes from old to new while the program runs, the text size becomes N x new / old (rounded, kept within 50 to 300), is remembered, and the Activity log gets one line. Nothing is logged when the value is unchanged.
- Tests: the_remembered_text_size_is_parsed_strictly, the_text_size_rule, the_text_size_is_remembered_in_its_own_file, the_text_size_control_changes_and_remembers_the_zoom.

## Settings row width

- Settings rows use a single column up to 1100 points wide. In wider windows, the rows stay left-aligned at that width.
