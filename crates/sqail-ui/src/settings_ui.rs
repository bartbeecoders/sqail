//! The settings window (File → Settings…, Ctrl+,): every application-wide
//! setting in one place. Changes apply at once and are saved to
//! `settings.toml`; keyboard shortcuts stay in `keybindings.toml`.

use std::path::PathBuf;

use egui::{Id, Modal, RichText};

use crate::app::SqailApp;
use crate::assistant::AssistantSettings;
use crate::assistant::cli::Provider;
use crate::assistant::foundry::Endpoint;
use crate::dialogs::Dialog;
use crate::secrets::{self, Store};
use crate::settings::{Settings, ThemePref};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Section {
    #[default]
    Appearance,
    Editor,
    Tabs,
    Queries,
    Service,
    Assistant,
}

impl Section {
    const ALL: [Section; 6] = [
        Section::Appearance,
        Section::Editor,
        Section::Tabs,
        Section::Queries,
        Section::Service,
        Section::Assistant,
    ];

    fn label(self) -> &'static str {
        match self {
            Section::Appearance => "Appearance",
            Section::Editor => "Editor",
            Section::Tabs => "Tabs",
            Section::Queries => "Queries",
            Section::Service => "Service",
            Section::Assistant => "AI assistant",
        }
    }
}

#[derive(Default)]
pub struct SettingsPage {
    pub section: Section,
    /// The API key being typed; stored keys are never shown.
    key_input: String,
    /// What the credential store said about which key.
    key: Option<(String, KeyState)>,
    key_action: Option<KeyAction>,
    /// The endpoint is being typed: don't ask the store about every letter.
    editing_endpoint: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyState {
    Checking,
    Missing,
    Saved(Store),
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyAction {
    Save,
    Remove,
}

impl SettingsPage {
    /// Open on the assistant's settings.
    pub fn assistant() -> Self {
        Self {
            section: Section::Assistant,
            ..Default::default()
        }
    }

    /// The credential store's answer about the key `name`.
    pub fn key_state(&mut self, name: String, state: KeyState) {
        // Not about an endpoint that was changed since.
        if self.key.as_ref().is_some_and(|(n, _)| *n == name) {
            self.key = Some((name, state));
        }
    }

    /// Look up, save or remove the API key of the endpoint in `s`, on the
    /// worker: the credential store may block.
    fn sync_key(&mut self, s: &AssistantSettings, worker: &crate::worker::Worker, closing: bool) {
        let mut action = self.key_action.take();
        // Everything else applies right away, so a typed key does too.
        if closing && !self.key_input.trim().is_empty() {
            action = Some(KeyAction::Save);
        }
        let Some(name) = key_name(s) else {
            if !self.editing_endpoint {
                self.key = None;
            }
            return;
        };
        if action.is_none()
            && (closing
                || self.section != Section::Assistant
                || self.editing_endpoint
                || self.key.as_ref().is_some_and(|(n, _)| *n == name))
        {
            return;
        }
        self.key = Some((name.clone(), KeyState::Checking));
        let key = match action {
            Some(KeyAction::Save) => std::mem::take(&mut self.key_input).trim().to_string(),
            _ => String::new(),
        };
        let dir = crate::settings::config_dir();
        worker.run(async move {
            let lookup = name.clone();
            let state = tokio::task::spawn_blocking(move || match action {
                Some(KeyAction::Save) => match secrets::save_token_in(&dir, &lookup, &key) {
                    Ok(store) => KeyState::Saved(store),
                    Err(e) => KeyState::Failed(e.to_string()),
                },
                Some(KeyAction::Remove) => {
                    secrets::delete_token_in(&dir, &lookup);
                    // Still there if the store refused.
                    match secrets::load_token_in(&dir, &lookup) {
                        Some((_, store)) => KeyState::Saved(store),
                        None => KeyState::Missing,
                    }
                }
                None => match secrets::load_token_in(&dir, &lookup) {
                    Some((_, store)) => KeyState::Saved(store),
                    None => KeyState::Missing,
                },
            })
            .await
            .unwrap_or_else(|e| KeyState::Failed(e.to_string()));
            crate::app::Msg::AssistantKey { name, state }
        });
    }
}

/// The credential store entry for the Azure Foundry endpoint in `s`.
fn key_name(s: &AssistantSettings) -> Option<String> {
    if s.provider != Provider::AzureFoundry {
        return None;
    }
    let endpoint = Endpoint::parse(s.foundry_endpoint.as_deref()?).ok()?;
    Some(endpoint.key_name())
}

const SCALES: [f32; 8] = [0.75, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
const ROW_LIMITS: [u64; 4] = [1_000, 10_000, 100_000, 1_000_000];

pub fn show(ctx: &egui::Context, app: &mut SqailApp) {
    let Dialog::Settings(page) = &mut app.dialog else {
        return;
    };
    let before = app.settings.clone();
    let mut close = false;
    let resp = Modal::new(Id::unique("settings")).show(ctx, |ui| {
        ui.set_width(680.0);
        ui.heading("Settings");
        ui.add_space(4.0);
        // A fixed-height body: the vertical separator would otherwise take
        // the whole screen height.
        let height = (ui.ctx().content_rect().height() - 160.0).clamp(200.0, 380.0);
        let body = egui::vec2(ui.available_width(), height);
        ui.allocate_ui_with_layout(body, egui::Layout::left_to_right(egui::Align::Min), |ui| {
            ui.set_height(height);
            ui.vertical(|ui| {
                ui.set_width(130.0);
                for s in Section::ALL {
                    ui.selectable_value(&mut page.section, s, s.label());
                }
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt("settings-body")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Grid::new(("settings", page.section))
                        .num_columns(2)
                        .spacing([16.0, 10.0])
                        .show(ui, |ui| section(ui, page, &mut app.settings));
                });
        });
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Close").clicked() {
                close = true;
            }
            ui.label(
                RichText::new("Changes apply right away. Shortcuts: keybindings.toml.").weak(),
            );
        });
    });
    if resp.should_close() {
        close = true;
    }
    page.sync_key(&app.settings.assistant, &app.worker, close);
    if app.settings != before {
        let ctx = ctx.clone();
        let (theme, scale) = (app.settings.theme, app.settings.ui_scale);
        if theme != before.theme {
            app.set_theme(&ctx, theme);
        }
        if scale != before.ui_scale {
            app.set_ui_scale(&ctx, scale);
        }
        app.settings.save();
    }
    if close {
        app.dialog = Dialog::None;
    }
}

/// A labelled row; `add` gets the label's id for `labelled_by`.
fn row(ui: &mut egui::Ui, label: &str, hint: &str, add: impl FnOnce(&mut egui::Ui, Id)) {
    let id = ui.label(label).id;
    ui.vertical(|ui| {
        ui.set_max_width(440.0);
        add(ui, id);
        if !hint.is_empty() {
            ui.label(RichText::new(hint).small().weak());
        }
    });
    ui.end_row();
}

fn section(ui: &mut egui::Ui, page: &mut SettingsPage, s: &mut Settings) {
    match page.section {
        Section::Appearance => {
            row(
                ui,
                "Theme",
                "Omarchy uses the colours of the current Omarchy theme and follows it when \
                 you switch.",
                |ui, label| {
                    egui::ComboBox::from_id_salt("theme")
                        .width(260.0)
                        .selected_text(s.theme.label())
                        .show_ui(ui, |ui| {
                            for t in ThemePref::ALL {
                                ui.selectable_value(&mut s.theme, t, t.label());
                            }
                        })
                        .response
                        .labelled_by(label);
                },
            );
            row(ui, "Interface size", "", |ui, label| {
                egui::ComboBox::from_id_salt("ui_scale")
                    .selected_text(percent(s.ui_scale))
                    .show_ui(ui, |ui| {
                        for f in SCALES {
                            ui.selectable_value(&mut s.ui_scale, f, percent(f));
                        }
                    })
                    .response
                    .labelled_by(label);
            });
            row(
                ui,
                "Editor font size",
                "Also Ctrl+= / Ctrl+-, or Ctrl+wheel over the editor.",
                |ui, label| {
                    ui.add(egui::Slider::new(&mut s.editor_font_size, 9.0..=28.0).step_by(1.0))
                        .labelled_by(label);
                },
            );
        }
        Section::Editor => {
            row(ui, "Completion", "Ctrl+Space always opens it.", |ui, _| {
                ui.checkbox(&mut s.autocomplete, "Complete while typing");
            });
            row(ui, "Format SQL", "", |ui, _| {
                ui.checkbox(&mut s.format_uppercase, "Uppercase keywords");
                ui.horizontal(|ui| {
                    ui.label("Indent");
                    for n in [2u8, 4] {
                        ui.selectable_value(&mut s.format_indent, n, format!("{n} spaces"));
                    }
                });
            });
        }
        Section::Tabs => {
            row(
                ui,
                "Closing tabs",
                "Off: a tab with unsaved changes closes without asking and the changes are \
                 lost. Tabs with an open transaction always ask.",
                |ui, _| {
                    ui.checkbox(
                        &mut s.confirm_close_tab,
                        "Ask before closing a tab with unsaved changes",
                    );
                },
            );
            row(
                ui,
                "Pinned tabs",
                "Pin a tab from its right-click menu. Pinned tabs stay first and have no \
                 close button.",
                |ui, _| {
                    ui.checkbox(&mut s.pinned_tabs_row, "Show pinned tabs on a separate row");
                },
            );
        }
        Section::Queries => {
            row(
                ui,
                "Dangerous statements",
                "UPDATE or DELETE without WHERE, TRUNCATE and DROP; on connections with \
                 “Confirm writes”, any write. Off: nothing asks, on any connection.",
                |ui, _| {
                    ui.checkbox(&mut s.confirm_statements, "Ask before running them");
                },
            );
            row(
                ui,
                "Row limit",
                "Most rows fetched per result set; the service may cap it lower.",
                |ui, label| {
                    egui::ComboBox::from_id_salt("max_rows")
                        .selected_text(format!("{} rows", s.max_rows))
                        .show_ui(ui, |ui| {
                            for n in ROW_LIMITS {
                                ui.selectable_value(&mut s.max_rows, n, format!("{n} rows"));
                            }
                        })
                        .response
                        .labelled_by(label);
                },
            );
            row(
                ui,
                "Result rows",
                "On: values wrap to the column width and keep their line breaks; rows \
                 grow to fit, up to 10 lines. Also in the result grid's right-click menu.",
                |ui, _| {
                    ui.checkbox(&mut s.multiline_rows, "Multi-line rows");
                },
            );
            row(
                ui,
                "CSV export",
                "Excel on Windows needs the byte order mark to read accented and other \
                 non-ASCII text correctly.",
                |ui, _| {
                    ui.checkbox(&mut s.export_csv_bom, "Write a UTF-8 BOM");
                },
            );
            row(
                ui,
                "CSV text for NULL",
                "Empty: NULL and an empty string both export as an empty field.",
                |ui, label| {
                    ui.add(
                        egui::TextEdit::singleline(&mut s.export_csv_null)
                            .hint_text("e.g. NULL or \\N")
                            .desired_width(120.0),
                    )
                    .labelled_by(label);
                },
            );
        }
        Section::Service => {
            row(
                ui,
                "Local service",
                "For a service set up with “Use a local service”.",
                |ui, _| {
                    ui.checkbox(
                        &mut s.autostart_local,
                        "Start the local service when sqail starts",
                    );
                },
            );
        }
        Section::Assistant => {
            let a = &mut s.assistant;
            row(ui, "Provider", "", |ui, label| {
                egui::ComboBox::from_id_salt("provider")
                    .selected_text(a.provider.label())
                    .show_ui(ui, |ui| {
                        for p in Provider::ALL {
                            ui.selectable_value(&mut a.provider, p, p.label());
                        }
                    })
                    .response
                    .labelled_by(label);
            });
            match a.provider {
                Provider::ClaudeCode => {
                    row(
                        ui,
                        "Claude Code model",
                        "Empty: the CLI's default.",
                        |ui, label| {
                            optional_text(ui, label, &mut a.claude_model, "e.g. sonnet");
                        },
                    );
                    row(
                        ui,
                        "claude program",
                        "Empty: found on PATH.",
                        |ui, label| {
                            optional_path(ui, label, &mut a.claude_path);
                        },
                    );
                }
                Provider::Grok => {
                    row(
                        ui,
                        "Grok model",
                        "Empty: the CLI's default.",
                        |ui, label| {
                            optional_text(ui, label, &mut a.grok_model, "");
                        },
                    );
                    row(ui, "grok program", "Empty: found on PATH.", |ui, label| {
                        optional_path(ui, label, &mut a.grok_path);
                    });
                }
                Provider::AzureFoundry => foundry(ui, page, a),
            }
            row(
                ui,
                "Rows shown to the model",
                "Most rows of one query result the assistant sees.",
                |ui, label| {
                    ui.add(
                        egui::DragValue::new(&mut a.max_rows)
                            .range(1..=crate::assistant::mcp::MAX_ROWS_LIMIT),
                    )
                    .labelled_by(label);
                },
            );
            row(ui, "Context", "", |ui, _| {
                ui.checkbox(
                    &mut a.include_editor,
                    "Send the active tab's SQL with each question",
                );
            });
        }
    }
}

/// The rows for Azure Foundry.
fn foundry(ui: &mut egui::Ui, page: &mut SettingsPage, a: &mut AssistantSettings) {
    row(
        ui,
        "Endpoint",
        "From the Foundry portal: the resource's or project's endpoint, or a deployment's \
         Target URI.",
        |ui, label| {
            let field = optional_text(
                ui,
                label,
                &mut a.foundry_endpoint,
                "https://….services.ai.azure.com",
            );
            page.editing_endpoint = field.has_focus();
            if let Some(Err(e)) = a.foundry_endpoint.as_deref().map(Endpoint::parse)
                && !page.editing_endpoint
            {
                ui.colored_label(ui.visuals().error_fg_color, e);
            }
        },
    );
    row(
        ui,
        "Deployment",
        "The name you gave the deployment, which can differ from the model's. A new chat uses \
         a change here.",
        |ui, label| {
            optional_text(ui, label, &mut a.foundry_deployment, "e.g. gpt-6.2-sol");
        },
    );
    let ready = key_name(a).is_some();
    row(
        ui,
        "API key",
        "Used for this endpoint only. A saved key is not shown again.",
        |ui, label| {
            ui.horizontal(|ui| {
                let field = ui
                    .add(
                        egui::TextEdit::singleline(&mut page.key_input)
                            .password(true)
                            .desired_width(260.0),
                    )
                    .labelled_by(label);
                let typed = !page.key_input.trim().is_empty();
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let save = ui
                    .add_enabled(ready && typed, egui::Button::new("Save key"))
                    .on_disabled_hover_text("Enter the endpoint and a key first");
                if save.clicked() || (enter && ready && typed) {
                    page.key_action = Some(KeyAction::Save);
                }
            });
            let state = page.key.as_ref().map(|(_, s)| s).filter(|_| ready);
            ui.horizontal(|ui| match state {
                None => {}
                Some(KeyState::Checking) => {
                    ui.spinner();
                }
                Some(KeyState::Missing) => {
                    ui.label("No key saved for this endpoint.");
                }
                Some(KeyState::Saved(store)) => {
                    ui.label(format!("✔ Saved: {}", store.describe()));
                    if ui.small_button("Remove key").clicked() {
                        page.key_action = Some(KeyAction::Remove);
                    }
                }
                Some(KeyState::Failed(e)) => {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                }
            });
        },
    );
}

fn percent(f: f32) -> String {
    format!("{:.0} %", f * 100.0)
}

/// A text field for an optional string; empty means `None`.
fn optional_text(
    ui: &mut egui::Ui,
    label: Id,
    value: &mut Option<String>,
    hint: &str,
) -> egui::Response {
    let mut text = value.clone().unwrap_or_default();
    let field = ui
        .add(
            egui::TextEdit::singleline(&mut text)
                .hint_text(hint)
                .desired_width(260.0),
        )
        .labelled_by(label);
    if field.changed() {
        let t = text.trim();
        *value = (!t.is_empty()).then(|| t.to_string());
    }
    field
}

fn optional_path(ui: &mut egui::Ui, label: Id, value: &mut Option<PathBuf>) {
    let mut text = value
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    if ui
        .add(egui::TextEdit::singleline(&mut text).desired_width(260.0))
        .labelled_by(label)
        .changed()
    {
        let t = text.trim();
        *value = (!t.is_empty()).then(|| PathBuf::from(t));
    }
}
