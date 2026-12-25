//! The Settings tab: the saved settings, their buttons and the configuration
//! groups.

use eframe::egui;
use egui::{Color32, RichText};

use rongta_settings::{defs_in, Kind, Section, SettingDef, SettingValue};

use super::frame::in_row;
use super::jobs::DeviceOp;
use super::printers::printer_label;
use super::style::{error_ui, warning_ui, ACCENT, ERROR, SUCCESS, TEXT_COLOR, WARNING, WEAK_TEXT};
use super::RongtaGui;

/// The settings rows use the window width up to this, with the help text
/// in a column of at most HELP_MAX (about 80 characters at Body size).
const CONTENT_MAX: f32 = 1100.0;

pub(super) const HELP_MAX: f32 = 600.0;

const CONTROL_MIN: f32 = 280.0;

/// The width of a drop-down list or a text field where there is room.
const CONTROL_WIDTH: f32 = 280.0;

const COLUMN_GAP: f32 = 24.0;

/// Below this width a setting's control goes under its help text.
const STACK_BELOW: f32 = 640.0;

/// The space between the settings controls and the right edge of the page.
const CONTROL_RIGHT_MARGIN: f32 = 12.0;

/// With less room than this the settings do not scroll on their own.
const SETTINGS_AREA_MIN: f32 = 120.0;

/// Room kept under the settings area for the separator and the bar's margins.
const BAR_MARGIN: f32 = 16.0;

/// Each tab selects which settings to show from a section. The GUI splits
/// Communication into Serial and Network tabs. The saved settings, the INI
/// file and rongta_settings::Section retain a single Communication section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    All,
    Serial,
    Network,
}

/// The serial settings of the Communication section: the Serial tab.
const SERIAL_IDS: [&str; 5] = [
    "serial_baud",
    "serial_bits",
    "serial_parity",
    "serial_stop_bits",
    "serial_handshake",
];

/// The Network tab shows the Communication section's Wi-Fi settings under
/// the Wi-Fi switch only for printers known to support Wi-Fi. No Apply
/// group (rongta_settings::ConfigGroup) sends them, and the program never
/// sends 1F 77.
const WIFI_IDS: [&str; 3] = ["wifi_mode", "wifi_ssid", "wifi_key"];

/// The printer models the program knows have Wi-Fi (the model name the
/// printer reports, case ignored). None today: the RP33X manual lists Wi-Fi
/// on no RP33X model (dev\rp332-commands-from-printertool.md section 4).
/// Add a model here to give its Network tab the Ethernet / Wi-Fi switch.
const WIFI_MODELS: &[&str] = &[];

/// Whether the program knows that `model` has Wi-Fi. Never assumed.
fn model_has_wifi(model: Option<&str>) -> bool {
    model.is_some_and(|m| WIFI_MODELS.iter().any(|w| m.trim().eq_ignore_ascii_case(w)))
}

impl Part {
    fn shows(self, id: &str) -> bool {
        match self {
            Part::All => true,
            Part::Serial => SERIAL_IDS.contains(&id),
            Part::Network => !SERIAL_IDS.contains(&id) && !WIFI_IDS.contains(&id),
        }
    }
}

/// Whether a Settings tab shows an Apply group: when the group holds one of
/// the tab's settings. The Ethernet and MAC groups hold only Network
/// settings, so they show on the Network tab alone. The bytes a group sends
/// come from the saved settings (Settings::group_frames), whatever the tab.
fn group_on_tab(group: rongta_settings::ConfigGroup, section: Section, part: Part) -> bool {
    group.ids().iter().any(|id| {
        rongta_settings::def(id).is_some_and(|d| d.section == section && part.shows(d.id))
    })
}

/// The Settings tabs in order: every section, Communication as Serial and
/// Network.
pub(super) fn settings_tabs() -> Vec<(Section, Part)> {
    let mut tabs = Vec::new();
    for section in Section::ALL {
        if section == Section::Communication {
            tabs.push((section, Part::Serial));
            tabs.push((section, Part::Network));
        } else {
            tabs.push((section, Part::All));
        }
    }
    tabs
}

/// The name of the tab with the settings of the Windows queue.
pub(super) const QUEUE_TAB: &str = "Windows queue settings";

/// A Settings tab's name.
pub(super) fn tab_label(section: Section, part: Part) -> &'static str {
    match part {
        Part::Serial => "Serial",
        Part::Network => "Network",
        Part::All => section.label(),
    }
}

/// One save button as drawn: where it is, the buttons before it in its row,
/// and its fill against a plain button's.
#[derive(Debug, Clone)]
#[cfg_attr(not(test), allow(dead_code))]
pub(super) struct SaveButtonLayout {
    label: String,
    rect: egui::Rect,
    others: egui::Rect,
    /// The row's spacing between buttons when the save button was added.
    spacing: f32,
    fill: Color32,
    plain_fill: Color32,
}

/// The rectangles of the Settings page's saved settings layout.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(test), allow(dead_code))]
pub(super) struct SettingsLayout {
    /// The page area (the central panel's clip rectangle).
    page: egui::Rect,
    /// The scrolling settings area as shown.
    settings: egui::Rect,
    /// The button bar (Send now, Save, Load, Defaults, INI file).
    buttons: egui::Rect,
}

/// Where a setting takes effect: the tags shown after its name, each with
/// its colour.
fn setting_tags(def: &SettingDef) -> Vec<(&'static str, Color32)> {
    let mut tags = Vec::new();
    // The property sheets show what the queue keeps, and the paper width of
    // the driver.
    if def.queue_feature().is_some() || def.id == "paper_width" {
        tags.push(("Windows property sheet", ACCENT));
    }
    if def.action {
        tags.push(("end-of-job action", TEXT_COLOR));
        return tags;
    }
    match def.apply {
        rongta_settings::Apply::EscPos => tags.push(("sent to printer", SUCCESS)),
        rongta_settings::Apply::Composite => {}
        rongta_settings::Apply::Stored => tags.push(("stored only, not sent", WEAK_TEXT)),
        rongta_settings::Apply::Config => {
            tags.push(("sent with its group's Apply button", TEXT_COLOR))
        }
        rongta_settings::Apply::Unsupported => tags.push(("not supported on the RP332", ERROR)),
    }
    tags
}

/// The setting name and its parenthesised tags share one line, with each tag
/// in its own colour immediately after the name, as in "Baud rate (stored only,
/// not sent)".
fn setting_name_job(style: &egui::Style, def: &SettingDef) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let mut add = |text: RichText| {
        text.append_to(
            &mut job,
            style,
            egui::FontSelection::Default,
            egui::Align::Center,
        )
    };
    add(RichText::new(def.label).strong());
    let tags = setting_tags(def);
    if !tags.is_empty() {
        add(RichText::new(" (").color(WEAK_TEXT));
        for (index, (tag, colour)) in tags.into_iter().enumerate() {
            if index > 0 {
                add(RichText::new(", ").color(WEAK_TEXT));
            }
            add(RichText::new(tag).color(colour));
        }
        add(RichText::new(")").color(WEAK_TEXT));
    }
    job
}

/// A slider whose number field takes a value from the range only, but leaves
/// a stored value outside of it alone until the user changes it.
fn slider<'a>(slider: egui::Slider<'a>, step: u32, unit: &str) -> egui::Slider<'a> {
    slider
        .step_by(step.max(1).into())
        .suffix(format!(" {unit}"))
        .clamping(egui::SliderClamping::Edits)
}

impl RongtaGui {
    /// A save button matches the size and spacing of the other buttons in its
    /// row. Only the accent fill and bold white label identify it as a primary
    /// action. A disabled button keeps its shape and appears disabled.
    pub(super) fn save_button(
        &mut self,
        ui: &mut egui::Ui,
        enabled: bool,
        label: &str,
        hint: &str,
    ) -> bool {
        let others = ui.min_rect();
        let spacing = ui.spacing().item_spacing.x;
        let fill = ui.visuals().selection.bg_fill;
        let plain_fill = ui.visuals().widgets.inactive.weak_bg_fill;
        let text = RichText::new(label).strong().color(Color32::WHITE);
        let response = ui
            .add_enabled(enabled, egui::Button::new(text).fill(fill))
            .on_hover_text(hint);
        self.save_buttons.push(SaveButtonLayout {
            label: label.to_string(),
            rect: response.rect,
            others,
            spacing,
            fill,
            plain_fill,
        });
        response.clicked()
    }

    /// The Settings page in a scrolling area of `height` points. The settings
    /// scroll on their own and the buttons below them stay in view. Where
    /// there is no room for that, the page scrolls as a whole.
    pub(super) fn settings_page(&mut self, ui: &mut egui::Ui, height: f32) {
        let top = ui.min_rect().top();
        if self.searching() {
            // Which printer the settings are for is not known yet: a change
            // would belong to none and could not be saved.
            ui.disable();
        }
        ui.heading("Printer settings");
        self.settings_head(ui);
        ui.horizontal_wrapped(|ui| {
            for (section, part) in settings_tabs() {
                let on = !self.settings_queue_tab
                    && self.settings_section == section
                    && self.settings_part == part;
                if ui.selectable_label(on, tab_label(section, part)).clicked() {
                    self.settings_section = section;
                    self.settings_part = part;
                    self.settings_queue_tab = false;
                    // A confirmation is for what is on screen now.
                    self.pending_group = None;
                }
            }
            // Windows stores the queue settings separately from the saved
            // settings, so they have their own tab.
            if ui
                .selectable_label(self.settings_queue_tab, QUEUE_TAB)
                .clicked()
            {
                self.settings_queue_tab = true;
                self.pending_group = None;
            }
        });
        ui.separator();
        self.settings_layout = None;
        // The button bar sits directly below each tab's own settings, on the
        // Windows queue settings tab as well. This is the most height the
        // settings may take before the area scrolls.
        if self.settings_queue_tab || self.settings_section != Section::Logo {
            self.pending_logo = None;
        }
        // Measured in the page, which can be scrolled itself.
        let row = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
        let bar = self.settings_bar_height.max(row * 2.0);
        let room = height - (ui.cursor().top() - top) - bar - BAR_MARGIN;
        let room = (room >= SETTINGS_AREA_MIN).then_some(room);
        if self.settings_queue_tab {
            let (queue, _) = self.settings_area(ui, "queue_settings_area", room, |gui, ui| {
                // Never wider than the page: set_max_width(CONTENT_MAX) alone widened
                // the area past a narrow window, so its text ran off the edge.
                ui.set_max_width(ui.available_width().min(CONTENT_MAX));
                gui.queue_panel_body(ui)
            });
            let bar_top = ui.cursor().top();
            self.settings_bar_top = Some(bar_top);
            if let Some((every_user, queue)) = queue {
                ui.separator();
                self.queue_bar_ui(ui, every_user, &queue);
            }
            self.settings_bar_drawn(ui, bar_top);
            return;
        }
        let page = ui.clip_rect();
        let ((), settings) = self.settings_area(ui, "settings_area", room, Self::settings_fields);
        let bar_top = ui.cursor().top();
        self.settings_bar_top = Some(bar_top);
        ui.separator();
        let ini = ui
            .horizontal_wrapped(|ui| self.ini_buttons(ui))
            .response
            .rect;
        let main = ui
            .horizontal_wrapped(|ui| self.settings_buttons(ui))
            .response
            .rect;
        self.settings_layout = Some(SettingsLayout {
            page,
            settings,
            buttons: main.union(ini),
        });
        self.settings_bar_drawn(ui, bar_top);
    }

    /// The settings of a tab, which scroll within `room` points, or with the
    /// page when that is `None`. Returns the place they take.
    fn settings_area<R>(
        &mut self,
        ui: &mut egui::Ui,
        name: &str,
        room: Option<f32>,
        add: impl FnOnce(&mut Self, &mut egui::Ui) -> R,
    ) -> (R, egui::Rect) {
        let Some(room) = room else {
            let shown = ui.scope(|ui| add(self, ui));
            self.settings_scrolls = Some(false);
            self.settings_gap = Some(ui.cursor().top() - shown.response.rect.max.y);
            return (shown.inner, shown.response.rect);
        };
        let area = egui::ScrollArea::vertical()
            .id_salt(name)
            .max_height(room)
            .auto_shrink([false, true])
            .show(ui, |ui| add(self, ui));
        self.settings_scrolls = Some(area.content_size.y > area.inner_rect.height() + 0.5);
        self.settings_gap = Some(ui.cursor().top() - (area.inner_rect.min.y + area.content_size.y));
        // What the area shows: it shrinks to the settings, while egui reports
        // inner_rect at the area's full allowed height.
        let height = area.content_size.y.min(area.inner_rect.height());
        let size = egui::vec2(area.inner_rect.width(), height);
        (
            area.inner,
            egui::Rect::from_min_size(area.inner_rect.min, size),
        )
    }

    /// Remember the height of the button bar, whose rows wrap in a narrow
    /// window. The settings above it take the rest of the page.
    fn settings_bar_drawn(&mut self, ui: &egui::Ui, top: f32) {
        let height = ui.cursor().top() - top;
        if (height - self.settings_bar_height).abs() > 0.5 {
            self.settings_bar_height = height;
            ui.ctx().request_discard("the button bar has a new height");
        }
    }

    /// Whose settings the page shows, and what the user should know about
    /// them.
    fn settings_head(&mut self, ui: &mut egui::Ui) {
        match (self.app.selected_printer(), &self.missing) {
            (Some(p), _) => {
                // The same text as the printer's line in the list.
                let text = printer_label(ui.style(), p, self.known_queues_of(p).as_deref());
                ui.horizontal_wrapped(|ui| {
                    ui.label("Printer:");
                    ui.label(text);
                });
            }
            (None, Some(owner)) => warning_ui(
                ui,
                "No printer is selected",
                &format!(
                    "These are unsaved changes of {}, which is not connected. Connect it and \
                     press Refresh to save them.",
                    owner.name
                ),
            ),
            (None, None) => {
                let what_to_do = self.no_printer_text();
                warning_ui(
                    ui,
                    "No printer is selected",
                    &format!("These are the default settings, not a printer's. {what_to_do}"),
                );
            }
        }
        if self.settings_queue_tab {
            return;
        }
        if let Some(problem) = self.app.profile_problem().and_then(|p| p.problem()) {
            ui.label(RichText::new(problem).color(WARNING));
        }
        let Some(profile) = &self.other_profile else {
            return;
        };
        let file = profile.path.display().to_string();
        ui.horizontal_wrapped(|ui| {
            ui.label("Saved settings were found that can belong to this printer.");
            if ui
                .button("Use them")
                .on_hover_text(format!(
                    "This printer had another name while a second printer with the same serial \
                     number was connected. The settings are in {file}. They are shown first and \
                     saved only when you press Save."
                ))
                .clicked()
            {
                self.use_other_profile();
            }
        });
    }

    /// One setting: its name with its tags in parentheses and its help in
    /// the left column, its control in the right one (or under the text when
    /// stacked). Recorded in settings_rows for the tests.
    fn setting_row(
        &mut self,
        ui: &mut egui::Ui,
        def: &'static SettingDef,
        left: f32,
        right: f32,
        stacked: bool,
    ) {
        // Not supported on the RP332: the control is shown disabled and
        // the help text gives the reason.
        let supported = !matches!(def.apply, rongta_settings::Apply::Unsupported);
        // The first line shows the setting name immediately followed by its
        // tags in parentheses. The second line shows the help text.
        let text = |ui: &mut egui::Ui| {
            let name = ui.label(setting_name_job(ui.style(), def));
            ui.label(def.help);
            name.id
        };
        let column = egui::Layout::top_down(egui::Align::Min);
        let mut enabled = false;
        if stacked {
            ui.allocate_ui_with_layout(egui::vec2(left, 0.0), column, |ui| {
                ui.set_width(left);
                let name = text(ui);
                ui.add_enabled_ui(supported, |ui| {
                    enabled = ui.is_enabled();
                    self.setting_widget(ui, def, name);
                });
            });
        } else {
            ui.horizontal_top(|ui| {
                let name = ui
                    .allocate_ui_with_layout(egui::vec2(left, 0.0), column, |ui| {
                        ui.set_width(left);
                        text(ui)
                    })
                    .inner;
                ui.add_space(COLUMN_GAP);
                ui.allocate_ui_with_layout(egui::vec2(right, 0.0), column, |ui| {
                    ui.set_width(right);
                    ui.add_enabled_ui(supported, |ui| {
                        enabled = ui.is_enabled();
                        self.setting_widget(ui, def, name);
                    });
                });
            });
        }
        self.settings_rows.push((def.id, enabled));
        ui.add_space(14.0);
    }

    /// Whether the selected printer has Wi-Fi: only a model the program knows
    /// has it (model_has_wifi), never assumed.
    fn wifi_capable(&self) -> bool {
        self.wifi_override.unwrap_or_else(|| {
            model_has_wifi(self.app.selected_printer().and_then(|p| p.model.as_deref()))
        })
    }

    /// The saved settings' main buttons: Send now, Save, Load, Defaults.
    fn settings_buttons(&mut self, ui: &mut egui::Ui) {
        let has_printer = self.app.selected_printer().is_some();
        if ui
            .add_enabled(
                self.device_ready() && self.text_edits.is_empty(),
                egui::Button::new("Send now (lasts until the next job)"),
            )
            .on_hover_text(
                "Sends the profile's mode settings, currently the paper width, to the printer now. \
                 Every print job starts with ESC @ and the Windows queue settings, so this lasts \
                 until the next job.",
            )
            .clicked()
        {
            let settings = self.app.settings.clone();
            self.start_device_op("Apply settings", DeviceOp::Apply(settings));
        }
        if ui
            .add_enabled(has_printer, egui::Button::new("Load"))
            .on_hover_text("Loads the settings saved on this PC for this printer again")
            .clicked()
        {
            self.request_reload();
        }
        if ui
            .button("Defaults")
            .on_hover_text("Fills in the default values. Nothing is saved until you press Save.")
            .clicked()
        {
            self.reset_settings();
        }
        if self.app.has_unsaved_changes() {
            ui.label(RichText::new("modified").color(WARNING));
        }
        if self.selected_busy() {
            ui.spinner();
        }
        if self.save_button(
            ui,
            has_printer && self.text_edits.is_empty(),
            "Save",
            "Save these settings for the selected printer",
        ) {
            self.save_settings();
        }
    }

    /// The INI file row: export and import of the saved settings.
    fn ini_buttons(&mut self, ui: &mut egui::Ui) {
        let label = ui.label("INI file");
        in_row(ui, 280.0, |ui, width| {
            ui.add(
                egui::TextEdit::singleline(&mut self.ini_path)
                    .desired_width(width)
                    .hint_text("Path of an INI file"),
            )
            .on_hover_text("A name without a folder means a file in Documents")
            .labelled_by(label.id);
        });
        ui.checkbox(&mut self.export_secrets, "Export secrets")
            .on_hover_text("Include the Wi-Fi key in the exported file (stored in plain text)");
        if ui
            .add_enabled(
                self.text_edits.is_empty() && self.has_ini_path(),
                egui::Button::new("Export"),
            )
            .on_hover_text(
                "For a copy of these settings and for wrongta-tool. The page \"Copy a setup\" \
                 gives them to another printer.",
            )
            .clicked()
        {
            self.export_ini();
        }
        if ui
            .add_enabled(self.has_ini_path(), egui::Button::new("Import"))
            .on_hover_text("Shows what the file would change before anything changes")
            .clicked()
        {
            self.import_ini();
        }
        if !self.text_edits.is_empty() {
            ui.colored_label(
                ERROR,
                "Correct the fields with errors before sending or saving.",
            );
        }
    }

    /// Where the other settings of this section are: Windows stores them with
    /// the print queue, so another tab shows them.
    fn queue_settings_hint(&mut self, ui: &mut egui::Ui) {
        let names: Vec<&str> = defs_in(self.settings_section)
            .filter(|def| def.in_queue() && self.settings_part.shows(def.id))
            .map(|def| def.label)
            .collect();
        if names.is_empty() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("In the {QUEUE_TAB}: {}.", names.join(", ")));
            if ui.button("Open the queue settings").clicked() {
                self.settings_queue_tab = true;
                self.pending_group = None;
            }
        });
        ui.add_space(8.0);
    }

    /// The settings of the section shown, in the scrolling area.
    fn settings_fields(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width().min(CONTENT_MAX);
        let stacked = width < STACK_BELOW;
        let left = if stacked {
            width
        } else {
            // The controls keep CONTROL_RIGHT_MARGIN from the edge also when their column is at its minimum.
            (width - CONTROL_MIN - COLUMN_GAP - CONTROL_RIGHT_MARGIN).clamp(240.0, HELP_MAX)
        };
        // The controls keep the normal right margin because without it the
        // drop-downs reached the window edge at a window width of 1031.
        let right = if stacked {
            width
        } else {
            (width - left - COLUMN_GAP - CONTROL_RIGHT_MARGIN).max(CONTROL_MIN)
        };
        self.settings_columns = Some((left, stacked));
        self.settings_rows.clear();
        if self.settings_section == Section::Logo {
            ui.group(|ui| {
                ui.set_max_width(ui.available_width().min(width));
                self.stored_logos_ui(ui);
            });
        }
        let part = self.settings_part;
        self.queue_settings_hint(ui);
        // For printers known to support Wi-Fi, the Network tab has a switch
        // that changes only which settings appear, Ethernet or Wi-Fi. On
        // printers without Wi-Fi, such as the RP332, the tab shows only
        // Ethernet settings and has no switch.
        let wifi_switch = part == Part::Network && self.wifi_capable();
        if wifi_switch {
            ui.horizontal_wrapped(|ui| {
                ui.label("Interface:");
                ui.selectable_value(&mut self.network_wifi, false, "Ethernet");
                ui.selectable_value(&mut self.network_wifi, true, "Wi-Fi");
            });
            ui.add_space(8.0);
        }
        let show_wifi = wifi_switch && self.network_wifi;
        if show_wifi {
            let wifi_defs: Vec<&'static SettingDef> = defs_in(self.settings_section)
                .filter(|d| !d.in_queue() && WIFI_IDS.contains(&d.id))
                .collect();
            egui::CollapsingHeader::new("Wi-Fi settings")
                .default_open(true)
                .show(ui, |ui| {
                    for def in wifi_defs {
                        self.setting_row(ui, def, left, right, stacked);
                    }
                });
        } else {
            let defs: Vec<&'static SettingDef> = defs_in(self.settings_section)
                .filter(|d| !d.in_queue() && part.shows(d.id))
                .collect();
            for def in defs {
                self.setting_row(ui, def, left, right, stacked);
            }
        }
        // Configuration group text also wraps at the help column width so that
        // long text, such as the text for Rongta print width mode, does not run
        // on a single line. The Apply groups belong to Ethernet and are hidden
        // in the Wi-Fi view.
        if !show_wifi {
            ui.scope(|ui| {
                ui.set_max_width(left);
                self.config_groups(ui);
            });
        }
        if self.settings_section == Section::Logo {
            ui.separator();
            let slot = self.app.settings.get_u32("logo_slot");
            if ui
                .add_enabled(
                    self.device_ready() && slot > 0,
                    egui::Button::new("Print stored logo"),
                )
                .on_hover_text("Prints the logo slot above (FS p n 0), then feeds and cuts")
                .on_disabled_hover_text(if slot == 0 {
                    "Choose the logo slot above first"
                } else {
                    "Select a printer that is not busy first"
                })
                .clicked()
            {
                self.start_device_op("Print stored logo", DeviceOp::PrintStoredLogo(slot));
            }
        }
    }

    /// Apply buttons for the Rongta configuration groups of this section.
    /// Nothing is sent without a second, confirming click.
    fn config_groups(&mut self, ui: &mut egui::Ui) {
        for group in rongta_settings::ConfigGroup::ALL {
            let here = group_on_tab(group, self.settings_section, self.settings_part);
            if !here {
                continue;
            }
            let valid = self.group_valid(group);
            if !valid && self.pending_group == Some(group) {
                self.pending_group = None;
            }
            ui.separator();
            // Each Rongta Apply section starts collapsed to a one-line header
            // with an arrow so the bar stays close to the settings on short
            // tabs. egui remembers the open state for the session.
            egui::CollapsingHeader::new(
                RichText::new(format!("Rongta {}", group.label())).strong(),
            )
            .id_salt(("rongta_group", group.label()))
            .default_open(false)
            .show(ui, |ui| {
                    let source = match group.confirmed() {
                        Some(confirmed) => format!(
                            "Sent only when you press Apply. The bytes are the ones Rongta's PrinterTool \
                             sends. {confirmed} Not tested: whether the value stays after the printer is \
                             switched off."
                        ),
                        None => "Sent only when you press Apply. The bytes are the ones Rongta's \
                                 PrinterTool sends, not yet confirmed on the RP332."
                            .to_string(),
                    };
                    ui.label(
                        RichText::new(format!(
                            "{source} The printer cannot report these values back, so note the old \
                             values (self-test page) first."
                        ))
                        .small()
                        .weak(),
                    );
                    warning_ui(ui, "Warning", group.warning());
                    if !valid {
                        error_ui(ui, "Correct the field with the error first.");
                        ui.add_enabled(false, egui::Button::new(format!("Apply {}", group.label())));
                        return;
                    }
                    match self.app.settings.group_frames(group) {
                        Err(e) => {
                            error_ui(ui, &e.to_string());
                        }
                        Ok(frames) => {
                            for hint in self.app.settings.group_hints(group) {
                                warning_ui(ui, "Check this", &hint);
                            }
                            for f in &frames {
                                ui.label(RichText::new(rongta_app::format_hex(f)).monospace().small());
                            }
                            ui.horizontal_wrapped(|ui| {
                                if self.pending_group == Some(group) {
                                    ui.label(format!("Send the {} to the selected printer?", group.label()));
                                    if ui
                                        .add_enabled(self.device_ready(), egui::Button::new("Confirm"))
                                        .clicked()
                                    {
                                        self.pending_group = None;
                                        let settings = self.app.settings.clone();
                                        self.start_device_op(
                                            &format!("Apply {}", group.label()),
                                            DeviceOp::ApplyGroup(settings, group),
                                        );
                                    }
                                    if ui.button("Cancel").clicked() {
                                        self.pending_group = None;
                                    }
                                } else if ui
                                    .add_enabled(
                                        self.device_ready(),
                                        egui::Button::new(format!("Apply {}", group.label())),
                                    )
                                    .clicked()
                                {
                                    self.pending_group = Some(group);
                                }
                                if group == rongta_settings::ConfigGroup::Alarms
                                    && ui
                                        .add_enabled(self.device_ready(), egui::Button::new("Query cutter count"))
                                        .on_hover_text("Sends 1F 1B 1F 19 00 02 and logs the raw answer")
                                        .clicked()
                                {
                                    self.start_device_op("Query cutter count", DeviceOp::QueryCounter);
                                }
                            });
                        }
                    }
            });
        }
    }

    /// The control of a setting. `name` is the label that names it for
    /// screen readers.
    fn setting_widget(&mut self, ui: &mut egui::Ui, def: &SettingDef, name: egui::Id) {
        let current = self
            .app
            .settings
            .get(def.id)
            .cloned()
            .unwrap_or(SettingValue::Number(0));
        let mut changed: Option<SettingValue> = None;
        let width = CONTROL_WIDTH.min(ui.available_width());
        match def.kind {
            Kind::Toggle => {
                let mut on = current.as_bool();
                let label = if on { "On" } else { "Off" };
                if ui.checkbox(&mut on, label).labelled_by(name).changed() {
                    changed = Some(SettingValue::Bool(on));
                }
            }
            Kind::Enum(choices) => {
                let first = choices.first().map(|c| c.value).unwrap_or(0);
                let mut value = current.as_u32().unwrap_or(first);
                let selected = choices
                    .iter()
                    .find(|c| c.value == value)
                    .map(|c| c.label)
                    .unwrap_or("?");
                egui::ComboBox::from_id_salt(def.id)
                    .selected_text(selected)
                    .width(width)
                    .show_ui(ui, |ui| {
                        for choice in choices {
                            ui.selectable_value(&mut value, choice.value, choice.label);
                        }
                    })
                    .response
                    .labelled_by(name);
                if Some(value) != current.as_u32() {
                    changed = Some(SettingValue::Number(value));
                }
            }
            Kind::Number {
                min,
                max,
                step,
                unit,
            } => {
                let mut value = current.as_u32().unwrap_or(min);
                let old = value;
                if max.saturating_sub(min) > 255 {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::DragValue::new(&mut value)
                                .range(min..=max)
                                .clamp_existing_to_range(false)
                                .speed(step.max(1) as f64),
                        )
                        .labelled_by(name);
                        if !unit.is_empty() {
                            ui.label(unit);
                        }
                    });
                } else {
                    ui.add(slider(egui::Slider::new(&mut value, min..=max), step, unit))
                        .labelled_by(name);
                }
                if value != old {
                    changed = Some(SettingValue::Number(value));
                }
            }
            Kind::Signed {
                min,
                max,
                step,
                unit,
            } => {
                let mut value = current.as_i32().unwrap_or(0);
                let old = value;
                ui.add(slider(egui::Slider::new(&mut value, min..=max), step, unit))
                    .labelled_by(name);
                if value != old {
                    changed = Some(SettingValue::Signed(value));
                }
            }
            Kind::Text { secret, .. } => {
                // Show the text being typed even while it does not validate
                // yet (e.g. a half-typed IP address); the setting keeps its
                // last valid value until then.
                let mut text = match self.text_edits.get(def.id) {
                    Some((text, _)) => text.clone(),
                    None => current.as_str().unwrap_or("").to_string(),
                };
                ui.vertical(|ui| {
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut text)
                            .password(secret)
                            .desired_width(width),
                    );
                    let response = response.labelled_by(name);
                    if response.changed() {
                        match self.edit_setting(def.id, SettingValue::Text(text.clone())) {
                            Ok(()) => {
                                self.text_edits.remove(def.id);
                            }
                            Err(e) => {
                                self.text_edits.insert(def.id, (text, e));
                            }
                        }
                    }
                    if let Some((_, error)) = self.text_edits.get(def.id) {
                        error_ui(ui, error);
                    }
                    if secret {
                        ui.label(
                            RichText::new(
                                "Stored in plain text in your settings profile. This version \
                                 cannot send it to the printer.",
                            )
                            .small()
                            .weak(),
                        );
                    }
                });
            }
        }
        if let Some(value) = changed {
            if let Err(e) = self.edit_setting(def.id, value) {
                self.report_error(e);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::jobs::JobOutput;
    use super::super::testing::{
        contrast, demo_gui, draw_once, on_usb_ports, queue_read, rongta_queue, sized,
    };
    use super::super::Tab;
    use super::*;
    use rongta_settings::{PrinterSettings, SETTING_DEFS};

    #[test]
    fn only_settings_of_the_property_sheet_are_marked_as_such() {
        let marked = |id: &str| {
            let tags = setting_tags(rongta_settings::def(id).unwrap());
            tags.iter().any(|(tag, _)| *tag == "Windows property sheet")
        };
        assert!(marked("paper_width"));
        for def in SETTING_DEFS.iter().filter(|d| !d.in_queue()) {
            assert!(def.id == "paper_width" || !marked(def.id), "{}", def.id);
        }
    }

    /// A stored value between two steps of a slider stays as it is while the
    /// page only shows it.
    #[test]
    fn showing_a_setting_does_not_change_it() {
        let mut gui = demo_gui("shown_only");
        gui.tab = Tab::Settings;
        let mut stepped = 0;
        for def in SETTING_DEFS {
            if let Kind::Number { min, step, .. } = def.kind {
                stepped += usize::from(step > 1);
                gui.app
                    .settings
                    .set(def.id, SettingValue::Number(min + 1))
                    .unwrap();
            }
        }
        assert!(stepped > 0);
        let before = gui.app.settings.clone();
        for section in Section::ALL {
            gui.settings_section = section;
            draw_once(&mut gui, &egui::Context::default(), sized(1180.0, 2400.0));
        }
        assert_eq!(gui.app.settings, before);
        assert!(!gui.app.dirty);
    }

    /// The page says whose unsaved changes it shows.
    #[test]
    fn the_changes_of_a_missing_printer_name_their_owner() {
        let mut gui = demo_gui("owner_line");
        let printers = gui.app.printers.clone();
        let owner = gui.printer_name(&printers[0]);
        gui.app.dirty = true;
        gui.printers_read("Refresh", printers[1..].to_vec());
        gui.tab = Tab::Settings;
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(sized(1180.0, 760.0), |ui| gui.draw(ui));
        output.textures_delta.clear();
        assert!(output.shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::Text(text) =>
                text.galley.text().contains(&owner) && text.galley.text().contains("not connected"),
            _ => false,
        }));
    }

    #[test]
    fn setting_table_is_visible_to_the_ui() {
        // Every definition must be renderable, i.e. have a value in defaults.
        let settings = PrinterSettings::default();
        for def in SETTING_DEFS {
            assert!(settings.get(def.id).is_some(), "no default for {}", def.id);
        }
    }

    /// Send now, Save, Load and Defaults appear below the settings without
    /// scrolling. The queue tab omits these buttons.
    #[test]
    fn the_saved_settings_buttons_are_under_the_settings_and_always_visible() {
        let mut gui = demo_gui("buttonbar");
        gui.tab = Tab::Settings;
        let ctx = egui::Context::default();
        // The window's first size and its smallest one.
        for size in [egui::vec2(1180.0, 760.0), egui::vec2(900.0, 560.0)] {
            let input = || egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            for section in Section::ALL {
                gui.settings_section = section;
                gui.settings_queue_tab = false;
                draw_once(&mut gui, &ctx, input());
                let Some(layout) = gui.settings_layout else {
                    panic!("{}: the saved settings were not drawn", section.label());
                };
                let what = format!("{} at {size:?}: {layout:?}", section.label());
                // Under every setting.
                assert!(layout.buttons.min.y >= layout.settings.max.y, "{what}");
                // Inside the page and the window: visible without scrolling.
                assert!(layout.buttons.min.y >= layout.page.min.y, "{what}");
                assert!(layout.buttons.max.y <= layout.page.max.y + 0.5, "{what}");
                assert!(layout.buttons.max.y <= size.y + 0.5, "{what}");
                assert!(layout.buttons.height() > 0.0, "{what}");
            }
            // The Windows queue settings tab has its own buttons: no bar.
            gui.settings_queue_tab = true;
            draw_once(&mut gui, &ctx, input());
            assert!(gui.settings_layout.is_none());
        }
    }

    /// The button bar follows each tab's settings with normal spacing, so it
    /// moves between tabs without leaving an empty band. Tabs scroll only
    /// when the settings and bar cannot fit together. All tabs fit without
    /// scrolling at 1920x1080, 1031x1365, 1077x1340 and 3440x1440.
    #[test]
    fn the_settings_bar_sits_right_under_each_tab_and_no_tab_scrolls() {
        for (name, w, h, zoom) in [
            ("1920x1080", 1920.0, 1080.0, 1.0),
            ("1031x1365", 1031.0, 1365.0, 1.0),
            ("1077x1340", 1077.0, 1340.0, 1.0),
            ("3440x1440", 3440.0, 1440.0, 1.0),
            ("1920x1080 at 150%", 1280.0, 720.0, 1.5),
            ("900x560", 900.0, 560.0, 1.0),
        ] {
            let mut gui = demo_gui("barunder");
            let printers = on_usb_ports(&mut gui);
            let queues = vec![
                rongta_queue("BackCounter", "USB001"),
                rongta_queue("ReceiptPrinter_2", "USB003"),
            ];
            gui.finish_job(
                "Refresh",
                JobOutput::Enumerated(Ok(printers), Ok(queues.clone())),
            );
            let printer = gui.app.printers[0].clone();
            gui.finish_queue_job(queue_read(&printer, &queues));
            gui.tab = Tab::Settings;
            let ctx = egui::Context::default();
            ctx.set_zoom_factor(zoom);
            let mut scrolling: Vec<&str> = Vec::new();
            let mut tabs: Vec<(&str, Section, Part, bool)> = settings_tabs()
                .into_iter()
                .map(|(s, p)| (tab_label(s, p), s, p, false))
                .collect();
            tabs.push(("Windows queue settings", Section::Base, Part::All, true));
            for (tab, section, part, queue_tab) in tabs {
                gui.settings_section = section;
                gui.settings_part = part;
                gui.settings_queue_tab = queue_tab;
                gui.settings_gap = None;
                draw_once(&mut gui, &ctx, sized(w, h));
                draw_once(&mut gui, &ctx, sized(w, h));
                if !queue_tab {
                    let layout = gui.settings_layout.unwrap();
                    assert!(
                        layout.buttons.min.y >= layout.settings.max.y,
                        "{name}: {tab} under the settings"
                    );
                    assert!(layout.buttons.max.y <= h + 0.5, "{name}: {tab} visible");
                }
                let gap = gui.settings_gap.unwrap();
                if gui.settings_scrolls == Some(true) {
                    scrolling.push(tab);
                } else {
                    // Right under the tab's own settings: no empty band.
                    assert!(
                        (-0.5..=12.0).contains(&gap),
                        "{name}: {tab}: the bar is {gap} under its settings"
                    );
                }
            }
            eprintln!("{name}: tabs that scroll: {scrolling:?}");
            if matches!(name, "1920x1080" | "1031x1365" | "1077x1340" | "3440x1440") {
                assert!(
                    scrolling.is_empty(),
                    "{name}: these tabs scroll: {scrolling:?}"
                );
            }
        }
    }

    /// The GUI assigns each Communication setting to exactly one tab. Serial
    /// contains the five serial settings, and Network contains the rest and
    /// the network Apply group. All retain rongta_settings::Section::Communication,
    /// which maps to [communication] in the INI file.
    #[test]
    fn communication_is_shown_as_serial_and_network_tabs() {
        let ids: Vec<&str> = defs_in(Section::Communication)
            .filter(|d| !d.in_queue())
            .map(|d| d.id)
            .collect();
        let serial: Vec<&str> = ids
            .iter()
            .copied()
            .filter(|id| Part::Serial.shows(id))
            .collect();
        let network: Vec<&str> = ids
            .iter()
            .copied()
            .filter(|id| Part::Network.shows(id))
            .collect();
        let wifi: Vec<&str> = ids
            .iter()
            .copied()
            .filter(|id| WIFI_IDS.contains(id))
            .collect();
        assert_eq!(serial, SERIAL_IDS.to_vec());
        assert_eq!(wifi, WIFI_IDS.to_vec());
        assert_eq!(
            network,
            vec![
                "network_dhcp",
                "network_ip",
                "network_mask",
                "network_gateway",
                "network_duplex",
                "network_mac",
                "network_port"
            ]
        );
        assert_eq!(serial.len() + network.len() + wifi.len(), ids.len());
        let labels: Vec<&str> = settings_tabs()
            .into_iter()
            .map(|(s, p)| tab_label(s, p))
            .collect();
        assert!(
            labels.contains(&"Serial") && labels.contains(&"Network") && !labels.contains(&"Wi-Fi"),
            "{labels:?}"
        );
        assert!(!labels.contains(&"Communication"), "{labels:?}");
        for id in &ids {
            assert_eq!(
                rongta_settings::def(id).unwrap().section,
                Section::Communication,
                "{id}"
            );
        }
    }

    /// The Ethernet and MAC Apply groups in Communication appear only in the
    /// Network tab's Ethernet view. Neither group contains Wi-Fi settings.
    /// The split affects only the GUI, so each group sends identical bytes
    /// before and after every Settings tab has been displayed.
    #[test]
    fn the_network_apply_groups_and_their_bytes_are_unchanged_by_the_tabs() {
        use rongta_settings::ConfigGroup;
        for group in ConfigGroup::ALL {
            for id in group.ids() {
                assert!(!WIFI_IDS.contains(id), "{group:?} holds {id}");
            }
        }
        let comm = Section::Communication;
        for group in [ConfigGroup::Ethernet, ConfigGroup::EthernetMac] {
            assert!(group_on_tab(group, comm, Part::Network), "{group:?}");
            assert!(!group_on_tab(group, comm, Part::Serial), "{group:?}");
            // The same group as on the one Communication tab before the split.
            assert!(group_on_tab(group, comm, Part::All), "{group:?}");
        }
        let mut gui = demo_gui("applybytes");
        let printers = on_usb_ports(&mut gui);
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers), Ok(Vec::new())),
        );
        gui.app.selected = Some(0);
        let frames = |gui: &RongtaGui| -> Vec<String> {
            ConfigGroup::ALL
                .into_iter()
                .map(|group| format!("{group:?}: {:?}", gui.app.settings.group_frames(group)))
                .collect()
        };
        let before = frames(&gui);
        gui.tab = Tab::Settings;
        let ctx = egui::Context::default();
        for (section, part) in settings_tabs() {
            gui.settings_section = section;
            gui.settings_part = part;
            draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        }
        assert_eq!(frames(&gui), before);
    }

    /// A gateway that cannot work is named beside the button that sends it.
    #[test]
    fn a_wrong_gateway_is_named_before_it_is_sent() {
        use crate::pages::testing::{click, show};
        let mut gui = demo_gui("gateway");
        gui.settings_section = Section::Communication;
        gui.settings_part = Part::Network;
        gui.app.settings.set_bool("network_dhcp", false).unwrap();
        for (id, value) in [
            ("network_ip", "192.168.1.50"),
            ("network_mask", "255.255.255.0"),
            ("network_gateway", "10.0.0.1"),
        ] {
            gui.app.settings.set_text(id, value).unwrap();
        }
        let ctx = egui::Context::default();
        let size = egui::vec2(800.0, 900.0);
        let header = format!("Rongta {}", rongta_settings::ConfigGroup::Ethernet.label());
        click(&ctx, size, &header, |ui| {
            gui.config_groups(ui);
            Vec::new()
        });
        let mut hints = |gateway: &str| {
            gui.app
                .settings
                .set_text("network_gateway", gateway)
                .unwrap();
            // The section opens over several frames.
            for _ in 0..30 {
                show(&ctx, size, Vec::new(), |ui| {
                    gui.config_groups(ui);
                    Vec::new()
                });
            }
            let shown = show(&ctx, size, Vec::new(), |ui| {
                gui.config_groups(ui);
                Vec::new()
            });
            assert!(shown.has("Sent only when you press Apply"));
            shown.has("outside the printer's subnet")
        };
        assert!(hints("10.0.0.1"));
        assert!(!hints("192.168.1.1"));
    }

    /// A single Network tab shows only Ethernet settings on printers without
    /// Wi-Fi, such as the RP332. The switch between Ethernet and Wi-Fi
    /// settings appears only on models known to support Wi-Fi.
    #[test]
    fn the_network_tab_shows_wifi_only_on_a_printer_with_wifi() {
        let ethernet = vec![
            "network_dhcp",
            "network_ip",
            "network_mask",
            "network_gateway",
            "network_duplex",
            "network_mac",
            "network_port",
        ];
        let mut gui = demo_gui("networktab");
        let printers = on_usb_ports(&mut gui);
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers), Ok(Vec::new())),
        );
        gui.app.selected = Some(0);
        assert!(!gui.wifi_capable(), "the demo printer has no Wi-Fi");
        assert!(!model_has_wifi(Some("RP332")) && !model_has_wifi(None));
        gui.tab = Tab::Settings;
        gui.settings_section = Section::Communication;
        gui.settings_part = Part::Network;
        gui.settings_queue_tab = false;
        let ctx = egui::Context::default();
        let rows = |gui: &RongtaGui| {
            gui.settings_rows
                .iter()
                .map(|(id, _)| *id)
                .collect::<Vec<_>>()
        };
        // Without Wi-Fi: Ethernet only, even when the switch's state says Wi-Fi.
        gui.network_wifi = true;
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        assert_eq!(rows(&gui), ethernet);
        // A printer with Wi-Fi: the switch picks Ethernet or Wi-Fi.
        gui.wifi_override = Some(true);
        gui.network_wifi = false;
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        assert_eq!(rows(&gui), ethernet);
        gui.network_wifi = true;
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        assert_eq!(rows(&gui), WIFI_IDS.to_vec());
    }

    /// A setting's tags sit in parentheses immediately after its
    /// name, on the same line ("Baud rate (stored only, not sent)").
    #[test]
    fn a_settings_tags_sit_in_parentheses_after_its_name() {
        let style = egui::Style::default();
        let mut tagged = 0;
        let mut stored = 0;
        for section in Section::ALL {
            for def in defs_in(section) {
                let job = setting_name_job(&style, def);
                let tags: Vec<&str> = setting_tags(def).into_iter().map(|(tag, _)| tag).collect();
                let want = if tags.is_empty() {
                    def.label.to_string()
                } else {
                    tagged += 1;
                    format!("{} ({})", def.label, tags.join(", "))
                };
                assert_eq!(job.text, want);
                assert!(!job.text.contains('\n'), "{}", job.text);
                if tags.contains(&"stored only, not sent") {
                    stored += 1;
                }
            }
        }
        assert!(tagged > 0 && stored > 0, "tagged {tagged}, stored {stored}");
    }

    #[test]
    fn settings_not_supported_on_the_rp332_are_shown_disabled() {
        let mut gui = demo_gui("disabled");
        gui.tab = Tab::Settings;
        gui.settings_queue_tab = false;
        let ctx = egui::Context::default();
        let mut unsupported = 0;
        for section in Section::ALL {
            gui.settings_section = section;
            draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
            for (id, enabled) in &gui.settings_rows {
                let def = rongta_settings::def(id).unwrap();
                let supported = !matches!(def.apply, rongta_settings::Apply::Unsupported);
                assert_eq!(*enabled, supported, "{id}");
                if !supported {
                    unsupported += 1;
                    // The reason is shown next to it: the "not supported on the
                    // RP332" tag (setting_tags, shown in parentheses after the name of every setting that
                    // is not an end-of-job action) and its own help text.
                    assert!(!def.action, "{id}: the tag would not be drawn");
                    assert!(!def.help.trim().is_empty(), "{id}: no help text");
                }
            }
        }
        assert!(unsupported > 0);
    }

    /// Every save button is visible and matches the size and spacing of the
    /// other buttons in its row. Only its fill and bold label identify it
    /// as a primary action.
    #[test]
    fn the_save_buttons_are_primary_same_size_and_evenly_spaced() {
        let mut gui = demo_gui("savebuttons");
        let printers = on_usb_ports(&mut gui);
        let queues = vec![rongta_queue("BackCounter", "USB001")];
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers), Ok(queues.clone())),
        );
        let printer = gui.app.printers[0].clone();
        gui.finish_queue_job(queue_read(&printer, &queues));
        gui.tab = Tab::Settings;
        let ctx = egui::Context::default();
        for (w, h) in [(1180.0, 760.0), (1920.0, 1080.0), (900.0, 560.0)] {
            for queue_tab in [false, true] {
                gui.settings_queue_tab = queue_tab;
                // The second frame knows the button's own width.
                draw_once(&mut gui, &ctx, sized(w, h));
                draw_once(&mut gui, &ctx, sized(w, h));
                let label = if queue_tab { "Save for me" } else { "Save" };
                let what = format!("{label} at {w}x{h}");
                let b = gui
                    .save_buttons
                    .iter()
                    .find(|b| b.label == label)
                    .unwrap_or_else(|| panic!("{what}: not drawn"))
                    .clone();
                assert_ne!(b.fill, b.plain_fill, "{what}: not a primary style");
                assert!(
                    contrast(Color32::WHITE, b.fill) >= 4.5,
                    "{what}: label contrast"
                );
                assert!(
                    b.rect.max.x <= w + 0.5 && b.rect.max.y <= h + 0.5,
                    "{what}: {b:?}"
                );
                let centre = b.rect.center().y;
                let same_row = centre >= b.others.min.y && centre <= b.others.max.y;
                // A normal button's height, as the other buttons of its row.
                let normal = ctx.global_style().spacing.interact_size.y;
                assert!(
                    (b.rect.height() - normal).abs() <= 0.5,
                    "{what}: height {} against {normal}",
                    b.rect.height()
                );
                if same_row {
                    assert!(
                        (b.rect.height() - b.others.height()).abs() <= 0.5,
                        "{what}: {b:?}"
                    );
                    // The same spacing as between the other buttons.
                    let gap = b.rect.min.x - b.others.max.x;
                    assert!(
                        (gap - b.spacing).abs() <= 0.5,
                        "{what}: gap {gap}, spacing {}",
                        b.spacing
                    );
                } else {
                    // Only the queue tab's row may wrap, and only at the
                    // smallest window.
                    assert!(queue_tab && w < 1000.0, "{what}: not in its row {b:?}");
                }
            }
        }
    }

    /// Every tab names the settings that belong to it. The Print tab has none
    /// of its own and was empty.
    #[test]
    fn a_tab_names_its_settings_that_the_queue_keeps() {
        let mut gui = demo_gui("queue_hint");
        let user = crate::pages::testing::User::new(1180.0, 2400.0);
        for (section, part) in settings_tabs() {
            gui.open_own_page(Tab::Settings);
            gui.settings_queue_tab = false;
            (gui.settings_section, gui.settings_part) = (section, part);
            let mut page = |ui: &mut egui::Ui| {
                gui.draw(ui);
                Vec::new()
            };
            let shown = user.look(&mut page);
            for def in defs_in(section).filter(|def| part.shows(def.id) || def.in_queue()) {
                assert!(
                    shown.iter().any(|widget| widget.name.contains(def.label)),
                    "{} is not on {}",
                    def.label,
                    tab_label(section, part)
                );
            }
            if defs_in(section).any(|def| def.in_queue()) {
                user.click("Open the queue settings", &mut page);
                assert!(gui.settings_queue_tab);
            }
        }
    }

    #[test]
    fn invalid_text_is_kept_for_editing_but_not_stored() {
        let mut gui = demo_gui("text");
        let Some(def) = SETTING_DEFS.iter().find(|d| {
            matches!(
                d.kind,
                Kind::Text {
                    format: rongta_settings::TextFormat::Ipv4,
                    ..
                }
            )
        }) else {
            return;
        };
        let before = gui.app.settings.get(def.id).cloned();
        let err = gui
            .edit_setting(def.id, SettingValue::Text("192.168.".into()))
            .unwrap_err();
        assert!(err.starts_with(def.label) && !err.contains(def.id), "{err}");
        assert_eq!(gui.app.settings.get(def.id).cloned(), before);
        gui.text_edits.clear();
    }
}
