//! The text size of the window and its rule (docs/ui-readability.md).

use std::time::{Duration, Instant};

use eframe::egui;

use rongta_app::user_files::{Readers, WriteMode};
use rongta_app::{user_files, LogEntry};

use super::RongtaGui;

/// The program stores the text size as a whole percentage in
/// TEXT_SIZE_FILE in the settings folder.
const TEXT_SIZE_MIN: u32 = 50;

const TEXT_SIZE_MAX: u32 = 300;

const TEXT_SIZE_STEP: u32 = 10;

const TEXT_SIZE_FILE: &str = "text-size.txt";

/// Windows' Settings > Accessibility > Text size in whole percent: 100 to
/// 225. A missing or out-of-range value is 100 percent.
pub(super) fn windows_text_size(percent: Option<u32>) -> u32 {
    match percent {
        Some(p) if (100..=225).contains(&p) => p,
        _ => 100,
    }
}

/// The remembered text size (docs/ui-readability.md): one line, a whole
/// percent from 50 to 300 (2 or 3 ASCII digits, ASCII spaces and line
/// ends around it). Anything else is an error, and the caller falls back
/// to the Windows value.
fn parse_text_size(bytes: &[u8]) -> Result<u32, String> {
    let s = bytes.trim_ascii();
    if !(2..=3).contains(&s.len()) || !s.iter().all(u8::is_ascii_digit) {
        return Err(format!(
            "is not a whole percent from {TEXT_SIZE_MIN} to {TEXT_SIZE_MAX}"
        ));
    }
    let percent = s.iter().fold(0u32, |n, d| n * 10 + u32::from(d - b'0'));
    if (TEXT_SIZE_MIN..=TEXT_SIZE_MAX).contains(&percent) {
        Ok(percent)
    } else {
        Err(format!(
            "{percent} is outside {TEXT_SIZE_MIN} to {TEXT_SIZE_MAX} percent"
        ))
    }
}

/// The remembered text size in `dir`: None without a file, an error for a
/// file that cannot be read or does not hold a valid value. At most 16
/// bytes are read.
fn load_text_size(dir: &std::path::Path) -> Result<Option<u32>, String> {
    use std::io::Read;
    let path = dir.join(TEXT_SIZE_FILE);
    let file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut bytes = Vec::with_capacity(17);
    file.take(17)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() > 16 {
        return Err(format!("{}: longer than 16 bytes", path.display()));
    }
    parse_text_size(&bytes)
        .map(Some)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Save the text size in the settings folder.
fn save_text_size(dir: &std::path::Path, percent: u32) -> std::io::Result<()> {
    let text = format!("{percent}\n");
    user_files::write(dir, &dir.join(TEXT_SIZE_FILE), &text, WriteMode::Atomic, Readers::Usual)
        .map_err(|e| e.source)
}

fn clamp_text_size(percent: u32) -> u32 {
    percent.clamp(TEXT_SIZE_MIN, TEXT_SIZE_MAX)
}

/// A change of Windows' Text size from `old` to `new` percent applies on
/// top of the user's own text size: it is multiplied by new / old.
fn text_size_after_windows_change(current: u32, old: u32, new: u32) -> u32 {
    if old == 0 {
        return clamp_text_size(current);
    }
    clamp_text_size((current * new + old / 2) / old)
}

/// A key or button of the text size control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextSizeKey {
    /// [+] or Ctrl+plus: 10 points larger.
    Larger,
    /// [-] or Ctrl+minus: 10 points smaller.
    Smaller,
    /// Ctrl+0: the Windows Text size value.
    Windows,
}

fn text_size_after_key(current: u32, key: TextSizeKey, windows: u32) -> u32 {
    clamp_text_size(match key {
        TextSizeKey::Larger => current + TEXT_SIZE_STEP,
        TextSizeKey::Smaller => current.saturating_sub(TEXT_SIZE_STEP),
        TextSizeKey::Windows => windows,
    })
}

/// A NUL-terminated UTF-16 copy of an ASCII string, made at compile time
/// (the 2 second re-read allocates nothing).
#[cfg(windows)]
const fn wide<const N: usize>(s: &str) -> [u16; N] {
    let b = s.as_bytes();
    assert!(b.len() < N);
    let mut out = [0u16; N];
    let mut i = 0;
    while i < b.len() {
        out[i] = b[i] as u16;
        i += 1;
    }
    out
}

#[cfg(windows)]
const TEXT_SCALE_KEY_STR: &str = "Software\\Microsoft\\Accessibility";

#[cfg(windows)]
const TEXT_SCALE_KEY: [u16; TEXT_SCALE_KEY_STR.len() + 1] = wide(TEXT_SCALE_KEY_STR);

#[cfg(windows)]
const TEXT_SCALE_NAME_STR: &str = "TextScaleFactor";

#[cfg(windows)]
const TEXT_SCALE_NAME: [u16; TEXT_SCALE_NAME_STR.len() + 1] = wide(TEXT_SCALE_NAME_STR);

/// The Text size percent that Windows keeps for this user
/// (HKCU\Software\Microsoft\Accessibility, TextScaleFactor).
#[cfg(windows)]
fn read_text_scale_percent() -> Option<u32> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let key = &TEXT_SCALE_KEY;
    let name = &TEXT_SCALE_NAME;
    let mut value: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    // SAFETY: both names are NUL-terminated UTF-16, `value` holds the
    // 4 bytes that RRF_RT_REG_DWORD allows and `size` says so.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    (status == 0).then_some(value)
}

#[cfg(not(windows))]
fn read_text_scale_percent() -> Option<u32> {
    None
}

impl RongtaGui {
    /// The text size rule (docs/ui-readability.md). At the first frame: the
    /// remembered value, else Windows' Text size (a bad file is logged and
    /// falls back to Windows'). Every 2 seconds Windows' Text size is read
    /// again (no allocation); a change applies on top of the current value.
    pub(super) fn follow_windows_text_size(&mut self, ctx: &egui::Context) {
        let due = self
            .text_scale_read
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(2));
        if due {
            self.text_scale_read = Some(Instant::now());
            let windows = windows_text_size(read_text_scale_percent());
            match (self.text_size, self.windows_text_size) {
                (None, _) => {
                    self.windows_text_size = Some(windows);
                    let start = match load_text_size(&self.app.settings_dir) {
                        Ok(Some(p)) => p,
                        Ok(None) => windows,
                        Err(e) => {
                            self.app.log.push(LogEntry::error(format!(
                                "Text size: the remembered value {e}. Using the Windows Text size \
                                 ({windows}%)."
                            )));
                            windows
                        }
                    };
                    self.text_size = Some(start);
                }
                (Some(current), Some(old)) if old != windows => {
                    self.windows_text_size = Some(windows);
                    let next = text_size_after_windows_change(current, old, windows);
                    self.app.log.push(LogEntry::info(format!(
                        "Windows Text size changed from {old}% to {windows}%: text size {current}% -> {next}%"
                    )));
                    self.set_text_size(next);
                }
                (Some(_), None) => self.windows_text_size = Some(windows),
                _ => {}
            }
        }
        ctx.request_repaint_after(Duration::from_secs(2));
    }

    /// Set and remember the text size (only when it changed). A write
    /// failure is logged, never fatal.
    fn set_text_size(&mut self, percent: u32) {
        let percent = clamp_text_size(percent);
        if self.text_size == Some(percent) {
            return;
        }
        self.text_size = Some(percent);
        if let Err(e) = save_text_size(&self.app.settings_dir, percent) {
            self.app.log.push(LogEntry::error(format!(
                "Text size: cannot remember {percent}% in {}: {e}",
                self.app.settings_dir.join(TEXT_SIZE_FILE).display()
            )));
        }
    }

    /// The text size control's buttons and keys.
    fn text_size_key(&mut self, key: TextSizeKey) {
        let windows = self.windows_text_size.unwrap_or(100);
        let current = self.text_size.unwrap_or(windows);
        self.set_text_size(text_size_after_key(current, key, windows));
    }

    /// Ctrl+plus (or Ctrl+=), Ctrl+minus and Ctrl+0, taken before egui sees
    /// them.
    pub(super) fn text_size_shortcuts(&mut self, ctx: &egui::Context) {
        use egui::gui_zoom::kb_shortcuts::{ZOOM_IN, ZOOM_IN_SECONDARY, ZOOM_OUT, ZOOM_RESET};
        let (reset, larger, smaller) = ctx.input_mut(|i| {
            let reset = i.consume_shortcut(&ZOOM_RESET);
            let larger = i.consume_shortcut(&ZOOM_IN) | i.consume_shortcut(&ZOOM_IN_SECONDARY);
            let smaller = i.consume_shortcut(&ZOOM_OUT);
            (reset, larger, smaller)
        });
        if reset {
            self.text_size_key(TextSizeKey::Windows);
        } else {
            if larger {
                self.text_size_key(TextSizeKey::Larger);
            }
            if smaller {
                self.text_size_key(TextSizeKey::Smaller);
            }
        }
    }

    /// "Text size: N% [-] [+]", in a row of either direction.
    pub(super) fn text_size_control(&mut self, ui: &mut egui::Ui) {
        let windows = self.windows_text_size.unwrap_or(100);
        let current = self.text_size.unwrap_or(windows);
        let label = |ui: &mut egui::Ui| {
            ui.label(format!("Text size: {current}%"))
                .on_hover_text(format!(
                    "Remembered when the program restarts. Ctrl+0 returns to the Windows Text \
                     size ({windows}%). A change of the Windows Text size applies on top of this \
                     value."
                ));
        };
        let mut buttons = [
            (
                "-",
                "Smaller text",
                "Ctrl+minus",
                current > TEXT_SIZE_MIN,
                TextSizeKey::Smaller,
            ),
            (
                "+",
                "Larger text",
                "Ctrl+plus",
                current < TEXT_SIZE_MAX,
                TextSizeKey::Larger,
            ),
        ];
        let from_the_right = ui.layout().prefer_right_to_left();
        if from_the_right {
            buttons.reverse();
        } else {
            label(ui);
        }
        for (sign, name, shortcut, enabled, key) in buttons {
            if ui
                .add_enabled(enabled, egui::Button::new(sign).small())
                .accessible_name(name)
                .on_hover_text(format!("{name} ({shortcut})"))
                .clicked()
            {
                self.text_size_key(key);
            }
        }
        if from_the_right {
            label(ui);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{demo_gui, draw_once, sized};
    use super::*;
    use rongta_app::LogKind;

    /// As specified in docs/ui-readability.md, the text size file accepts
    /// only whole percentages from 50 to 300.
    #[test]
    fn the_remembered_text_size_is_parsed_strictly() {
        for (text, want) in [
            ("125", 125),
            ("50", 50),
            ("300", 300),
            ("  130\r\n", 130),
            ("100\n", 100),
        ] {
            assert_eq!(parse_text_size(text.as_bytes()), Ok(want), "{text:?}");
        }
        for text in [
            "abc",
            "49",
            "301",
            "",
            "12345",
            "1e2",
            "-100",
            "+100",
            "1 00",
            "5",
            "0100",
            "1.5",
            "\u{0661}\u{0660}\u{0660}",
        ] {
            assert!(parse_text_size(text.as_bytes()).is_err(), "{text:?}");
        }
    }

    /// The text size rule: steps of 10, Ctrl+0 to the Windows value, and a
    /// Windows change applied on top, all within 50 to 300.
    #[test]
    fn the_text_size_rule() {
        assert_eq!(text_size_after_key(100, TextSizeKey::Larger, 100), 110);
        assert_eq!(text_size_after_key(100, TextSizeKey::Smaller, 100), 90);
        assert_eq!(text_size_after_key(300, TextSizeKey::Larger, 100), 300);
        assert_eq!(text_size_after_key(50, TextSizeKey::Smaller, 100), 50);
        assert_eq!(text_size_after_key(55, TextSizeKey::Smaller, 100), 50);
        assert_eq!(text_size_after_key(170, TextSizeKey::Windows, 125), 125);
        // Windows 100 -> 150: the user's 130 becomes 195.
        assert_eq!(text_size_after_windows_change(130, 100, 150), 195);
        // And back: 195 -> 130.
        assert_eq!(text_size_after_windows_change(195, 150, 100), 130);
        assert_eq!(text_size_after_windows_change(250, 100, 225), 300);
        assert_eq!(text_size_after_windows_change(60, 225, 100), 50);
        assert_eq!(text_size_after_windows_change(120, 0, 150), 120);
    }

    /// Save and load in a folder of its own; a bad or too long file is an
    /// error (the caller logs it and uses the Windows value), a missing
    /// one is None.
    #[test]
    fn the_text_size_is_remembered_in_its_own_file() {
        let dir = std::env::temp_dir().join(format!("wrongta-text-size-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load_text_size(&dir), Ok(None));
        save_text_size(&dir, 130).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join(TEXT_SIZE_FILE)).unwrap(),
            "130\n"
        );
        assert!(!dir.join(format!("{TEXT_SIZE_FILE}.tmp")).exists());
        assert_eq!(load_text_size(&dir), Ok(Some(130)));
        save_text_size(&dir, 90).unwrap();
        assert_eq!(load_text_size(&dir), Ok(Some(90)));
        for bad in ["abc", "49", "301", "", "12345", "1e2", "-100"] {
            std::fs::write(dir.join(TEXT_SIZE_FILE), bad).unwrap();
            assert!(load_text_size(&dir).is_err(), "{bad:?}");
        }
        std::fs::write(dir.join(TEXT_SIZE_FILE), "100                \n").unwrap();
        assert!(load_text_size(&dir).is_err(), "longer than 16 bytes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The top bar shows "Text size: N%"; its buttons and Ctrl+plus,
    /// Ctrl+minus, Ctrl+0 change it, the zoom follows and the value is
    /// remembered. A bad remembered value falls back to Windows' with one
    /// Activity log entry.
    #[test]
    fn the_text_size_control_changes_and_remembers_the_zoom() {
        let mut gui = demo_gui("text-size");
        let ctx = egui::Context::default();
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        let shown = |ctx: &egui::Context, gui: &mut RongtaGui, want: &str| {
            let mut out = ctx.run_ui(sized(1920.0, 1080.0), |ui| gui.draw(ui));
            out.textures_delta.clear();
            let text = format!("{:?}", out.shapes);
            assert!(text.contains(want), "{want} not drawn");
        };
        shown(&ctx, &mut gui, "Text size: 100%");
        gui.windows_text_size = Some(125);
        gui.text_size = Some(125);
        gui.text_size_key(TextSizeKey::Larger);
        assert_eq!(gui.text_size, Some(135));
        // egui takes a new zoom factor at the start of the next frame.
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        assert!(
            (ctx.zoom_factor() - 1.35).abs() < 1e-4,
            "{}",
            ctx.zoom_factor()
        );
        assert_eq!(load_text_size(&gui.app.settings_dir), Ok(Some(135)));
        gui.text_size_key(TextSizeKey::Smaller);
        gui.text_size_key(TextSizeKey::Smaller);
        assert_eq!(gui.text_size, Some(115));
        // The keys, through egui's input.
        let key = |k: egui::Key| {
            let mut input = sized(1920.0, 1080.0);
            input.events.push(egui::Event::Key {
                key: k,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            });
            input
        };
        draw_once(&mut gui, &ctx, key(egui::Key::Plus));
        assert_eq!(gui.text_size, Some(125));
        draw_once(&mut gui, &ctx, key(egui::Key::Equals));
        assert_eq!(gui.text_size, Some(135));
        draw_once(&mut gui, &ctx, key(egui::Key::Minus));
        assert_eq!(gui.text_size, Some(125));
        gui.text_size = Some(170);
        draw_once(&mut gui, &ctx, key(egui::Key::Num0));
        assert_eq!(gui.text_size, Some(125), "Ctrl+0 is the Windows value");
        assert_eq!(load_text_size(&gui.app.settings_dir), Ok(Some(125)));
        shown(&ctx, &mut gui, "Text size: 125%");

        // A new start reads the remembered value; a bad one falls back to
        // Windows' and logs one error.
        let mut again = demo_gui("text-size-2");
        save_text_size(&again.app.settings_dir, 130).unwrap();
        again.follow_windows_text_size(&ctx);
        assert_eq!(again.text_size, Some(130));
        let mut bad = demo_gui("text-size-3");
        std::fs::create_dir_all(&bad.app.settings_dir).unwrap();
        std::fs::write(bad.app.settings_dir.join(TEXT_SIZE_FILE), "1e2").unwrap();
        let errors = |g: &RongtaGui| {
            g.app
                .log
                .iter()
                .filter(|e| e.kind == LogKind::Error)
                .count()
        };
        let before = errors(&bad);
        bad.follow_windows_text_size(&ctx);
        assert_eq!(
            bad.text_size,
            Some(windows_text_size(read_text_scale_percent()))
        );
        assert_eq!(errors(&bad), before + 1);
        // A Windows change applies on top, saved, with one log line.
        bad.windows_text_size = Some(bad.text_size.unwrap() * 2);
        bad.text_scale_read = None;
        let w = windows_text_size(read_text_scale_percent());
        bad.text_size = Some(w);
        bad.follow_windows_text_size(&ctx);
        assert_eq!(
            bad.text_size,
            Some(text_size_after_windows_change(w, w * 2, w))
        );
        assert_eq!(
            load_text_size(&bad.app.settings_dir),
            bad.text_size.map(Some).ok_or(String::new())
        );
        for g in [gui, again, bad] {
            let _ = std::fs::remove_dir_all(&g.app.settings_dir);
        }
    }
}
