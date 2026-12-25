//! The type scale, the colour palette and the texts drawn with them.

use eframe::egui;
use egui::{Color32, RichText};

/// The type scale in docs/ui-readability.md uses points. Fluent's Caption
/// is the smallest size at 12 points, and Body is 14 points.
const TEXT_SMALL: f32 = 12.0;

pub(super) const TEXT_BODY: f32 = 14.0;

const TEXT_BUTTON: f32 = 14.0;

const TEXT_MONO: f32 = 13.0;

const TEXT_HEADING: f32 = 20.0;

/// The host test checks that every text colour in the palette described in
/// docs/ui-readability.md has at least 4.5:1 contrast on both the panel
/// (gray 27) and the selection fill. All text uses this palette.
/// Normal text has about 10.8:1 contrast on the panel.
pub(super) const TEXT_COLOR: Color32 = Color32::from_gray(205);

/// Weak text (help, secondary lines): about 7.8:1 on the panel.
pub(super) const WEAK_TEXT: Color32 = Color32::from_gray(175);

/// Accent (information tags, sent bytes, links): blue.
pub(super) const ACCENT: Color32 = Color32::from_rgb(140, 190, 240);

/// Warning: amber. Only for the warning tag and its one short line.
pub(super) const WARNING: Color32 = Color32::from_rgb(255, 196, 100);

/// Error: light red. Only for the error tag or the short head of an error.
pub(super) const ERROR: Color32 = Color32::from_rgb(255, 140, 130);

/// Success: green.
pub(super) const SUCCESS: Color32 = Color32::from_rgb(130, 215, 140);

/// The selected list entry's and the save buttons' fill: darker than
/// egui's (0, 92, 128) so the amber warning line keeps 4.5:1 on it.
const SELECTION_FILL: Color32 = Color32::from_rgb(0, 70, 100);

/// The program's type scale and text colours, on every style of `ctx`.
pub(super) fn apply_style(ctx: &egui::Context) {
    use egui::{FontFamily, FontId, TextStyle};
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (
                TextStyle::Small,
                FontId::new(TEXT_SMALL, FontFamily::Proportional),
            ),
            (
                TextStyle::Body,
                FontId::new(TEXT_BODY, FontFamily::Proportional),
            ),
            (
                TextStyle::Button,
                FontId::new(TEXT_BUTTON, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(TEXT_MONO, FontFamily::Monospace),
            ),
            (
                TextStyle::Heading,
                FontId::new(TEXT_HEADING, FontFamily::Proportional),
            ),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        // Nothing fades. egui panics when a scroll bar is pressed while it
        // fades out of an area that has become empty.
        style.animation_time = 0.0;
        if style.visuals.dark_mode {
            style.visuals.widgets.noninteractive.fg_stroke.color = TEXT_COLOR;
            style.visuals.weak_text_color = Some(WEAK_TEXT);
            style.visuals.warn_fg_color = WARNING;
            style.visuals.error_fg_color = ERROR;
            style.visuals.hyperlink_color = ACCENT;
            style.visuals.selection.bg_fill = SELECTION_FILL;
        }
    });
}

/// The warning label and text share one amber line. The colour identifies
/// the warning, so it needs no leading "!".
pub(super) fn warning_ui(ui: &mut egui::Ui, short: &str, detail: &str) {
    let text = warning_text(short, detail);
    ui.label(RichText::new(text).color(WARNING));
}

/// The text of a warning line.
pub(super) fn warning_text(short: &str, detail: &str) -> String {
    if detail.is_empty() {
        short.to_string()
    } else {
        format!("{short}: {detail}")
    }
}

/// An error: its short head (the text before the first ": ") in the error
/// colour, the rest in the normal text colour.
pub(super) fn error_ui(ui: &mut egui::Ui, message: &str) {
    let (head, rest) = message.split_once(": ").unwrap_or((message, ""));
    ui.horizontal_wrapped(|ui| {
        if rest.is_empty() {
            ui.label(RichText::new(head).color(ERROR));
        } else {
            ui.label(RichText::new(format!("{head}:")).color(ERROR));
            ui.label(rest);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::super::testing::contrast;
    use super::super::text_size::windows_text_size;
    use super::*;

    #[test]
    fn a_scroll_bar_can_be_pressed_when_its_area_becomes_empty() {
        let ctx = egui::Context::default();
        apply_style(&ctx);
        let pos = egui::pos2(198.0, 1.0);
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        for (height, event) in [
            (900.0, egui::Event::PointerMoved(pos)),
            (900.0, egui::Event::PointerMoved(pos)),
            (0.0, egui::Event::PointerMoved(pos)),
            (0.0, press(true)),
            (0.0, press(false)),
        ] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200.0, 300.0),
                )),
                events: vec![event],
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, true])
                    .show(ui, |ui| ui.allocate_space(egui::vec2(10.0, height)));
            });
            output.textures_delta.clear();
        }
    }

    /// The scale in docs/ui-readability.md meets Fluent's minimum sizes,
    /// and all text has at least 4.5:1 contrast on the panel.
    #[test]
    fn the_type_scale_and_text_colours_meet_the_guidance() {
        let ctx = egui::Context::default();
        ctx.set_visuals(egui::Visuals::dark());
        apply_style(&ctx);
        let style = ctx.global_style();
        let size = |t: egui::TextStyle| style.text_styles.get(&t).map(|f| f.size).unwrap_or(0.0);
        assert!(
            size(egui::TextStyle::Small) >= 12.0,
            "Small {}",
            size(egui::TextStyle::Small)
        );
        assert!(size(egui::TextStyle::Body) >= 14.0);
        assert!(size(egui::TextStyle::Button) >= 14.0);
        assert!(size(egui::TextStyle::Monospace) >= 12.0);
        assert!(size(egui::TextStyle::Heading) >= 20.0);
        let panel = style.visuals.panel_fill;
        assert_eq!(style.visuals.selection.bg_fill, SELECTION_FILL);
        assert_eq!(style.visuals.warn_fg_color, WARNING);
        assert_eq!(style.visuals.error_fg_color, ERROR);
        // The palette (docs/ui-readability.md), on the panel, on a text
        // field and on the selected list entry.
        for (name, colour) in [
            ("text", style.visuals.text_color()),
            ("weak text", style.visuals.weak_text_color()),
            ("accent", ACCENT),
            ("warning", WARNING),
            ("error", ERROR),
            ("success", SUCCESS),
        ] {
            for (on, bg) in [
                ("panel", panel),
                ("text field", style.visuals.text_edit_bg_color()),
                ("selection", SELECTION_FILL),
            ] {
                let ratio = contrast(colour, bg);
                assert!(ratio >= 4.5, "{name}: {ratio:.2}:1 on the {on}");
            }
        }
        // No bright yellow or yellow-green text: a warm colour is amber
        // (hue 25 to 45 degrees) or red, never 50 to 90.
        for (name, c) in [
            ("accent", ACCENT),
            ("warning", WARNING),
            ("error", ERROR),
            ("success", SUCCESS),
        ] {
            let hue = hue_degrees(c);
            assert!(!(48.0..=95.0).contains(&hue), "{name}: hue {hue:.0}");
        }
        assert!((25.0..=45.0).contains(&hue_degrees(WARNING)));
        // Windows' Text size: 100 to 225 percent, anything else is 100.
        assert_eq!(windows_text_size(None), 100);
        assert_eq!(windows_text_size(Some(150)), 150);
        assert_eq!(windows_text_size(Some(225)), 225);
        assert_eq!(windows_text_size(Some(99)), 100);
        assert_eq!(windows_text_size(Some(226)), 100);
        assert_eq!(windows_text_size(Some(0)), 100);
    }

    /// The hue of a colour in degrees (HSV).
    fn hue_degrees(c: Color32) -> f64 {
        let (r, g, b) = (c.r() as f64, c.g() as f64, c.b() as f64);
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let d = max - min;
        if d == 0.0 {
            return 0.0;
        }
        let h = if max == r {
            ((g - b) / d).rem_euclid(6.0)
        } else if max == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        h * 60.0
    }
}
