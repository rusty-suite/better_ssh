//! Fenêtre « Connexion série » : port détecté (ou saisi à la main), vitesse, format de
//! trame, contrôle de flux, touche Entrée et écho local. Les derniers réglages sont
//! gardés dans `config.toml` et proposés à l'ouverture suivante.
use crate::app::RustyBsshApp;
use crate::i18n::Lang;
use crate::network::serial::{self, FlowControl, LineEnding, Parity, PortInfo, SerialSettings, StopBits};
use crate::ui::icons as ph;
use egui::{Context, Ui};
use rusty_ui::tokens as tk;

/// État de la fenêtre (None dans l'application = fermée).
pub struct SerialDialog {
    pub settings: SerialSettings,
    /// Vitesse en texte : toute valeur est saisissable, pas seulement celles de la liste.
    pub baud_text: String,
    pub ports: Vec<PortInfo>,
}

impl SerialDialog {
    /// Reprend les derniers réglages ; sans port mémorisé (ou s'il a disparu alors qu'un
    /// seul port est branché), propose le premier port détecté.
    pub fn new(last: &SerialSettings) -> Self {
        let ports = serial::list_ports();
        let mut settings = last.clone();
        let known = ports.iter().any(|p| p.name == settings.port);
        if settings.port.is_empty() || (!known && ports.len() == 1) {
            if let Some(first) = ports.first() {
                settings.port = first.name.clone();
            }
        }
        Self { baud_text: settings.baud.to_string(), settings, ports }
    }

    fn baud(&self) -> Option<u32> {
        self.baud_text.trim().parse().ok().filter(|b| *b > 0)
    }
}

enum Action {
    Connect,
    Cancel,
}

/// Liste déroulante générique : `options` = (valeur, libellé).
fn combo<T: PartialEq + Copy>(ui: &mut Ui, id: &str, value: &mut T, options: &[(T, String)]) {
    let current = options.iter().find(|(v, _)| v == value).map(|(_, l)| l.clone()).unwrap_or_default();
    egui::ComboBox::from_id_salt(id).selected_text(current).width(200.0).show_ui(ui, |ui| {
        for (v, label) in options {
            ui.selectable_value(value, *v, label);
        }
    });
}

pub fn render(app: &mut RustyBsshApp, ctx: &Context) {
    let Some(mut dlg) = app.serial_dialog.take() else { return };
    let mut action = None;
    let mut open = true;
    let l: &Lang = &app.lang;

    egui::Window::new(ph::with_text(ph::USB, &l.serial_title))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            egui::Grid::new("serial_dialog_grid").num_columns(2).spacing([8.0, 8.0]).show(ui, |ui| {
                // Port : saisie libre + liste des ports détectés + actualisation.
                ui.label(&l.serial_port);
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut dlg.settings.port).desired_width(140.0).hint_text("COM3"))
                        .on_hover_text(&l.serial_port_hint);
                    egui::ComboBox::from_id_salt("serial_ports").selected_text("").width(24.0).show_ui(ui, |ui| {
                        if dlg.ports.is_empty() {
                            ui.label(rusty_ui::Text::Caption.rich(&l.serial_no_port).color(tk::TEXT_MUTED));
                        }
                        for p in &dlg.ports {
                            let label = if p.detail.is_empty() { p.name.clone() } else { format!("{}  —  {}", p.name, p.detail) };
                            if ui.selectable_label(dlg.settings.port == p.name, label).clicked() {
                                dlg.settings.port = p.name.clone();
                            }
                        }
                    });
                    if ui.small_button(ph::rich(ph::ARROWS_CLOCKWISE, ph::SIZE)).on_hover_text(&l.serial_refresh).clicked() {
                        dlg.ports = serial::list_ports();
                    }
                });
                ui.end_row();

                // Description du port choisi (adaptateur USB…), ou absence de port.
                ui.label("");
                let detail = dlg.ports.iter().find(|p| p.name == dlg.settings.port).map(|p| p.detail.clone());
                let text = match (&detail, dlg.ports.is_empty()) {
                    (_, true) => l.serial_no_port.clone(),
                    (Some(d), _) => d.clone(),
                    (None, _) => String::new(),
                };
                ui.label(rusty_ui::Text::Caption.rich(&text).color(tk::TEXT_MUTED));
                ui.end_row();

                // Vitesse : saisie libre + vitesses courantes.
                ui.label(&l.serial_baud);
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut dlg.baud_text).desired_width(140.0).hint_text("9600"));
                    egui::ComboBox::from_id_salt("serial_bauds").selected_text("").width(24.0).show_ui(ui, |ui| {
                        for b in serial::BAUD_RATES {
                            let s = b.to_string();
                            if ui.selectable_label(dlg.baud_text.trim() == s, &s).clicked() {
                                dlg.baud_text = s;
                            }
                        }
                    });
                });
                ui.end_row();

                ui.label(&l.serial_data_bits);
                combo(ui, "serial_data_bits", &mut dlg.settings.data_bits, &[(8, "8".into()), (7, "7".into()), (6, "6".into()), (5, "5".into())]);
                ui.end_row();

                ui.label(&l.serial_parity);
                combo(
                    ui,
                    "serial_parity",
                    &mut dlg.settings.parity,
                    &[(Parity::None, l.serial_parity_none.clone()), (Parity::Odd, l.serial_parity_odd.clone()), (Parity::Even, l.serial_parity_even.clone())],
                );
                ui.end_row();

                ui.label(&l.serial_stop_bits);
                combo(ui, "serial_stop_bits", &mut dlg.settings.stop_bits, &[(StopBits::One, "1".into()), (StopBits::Two, "2".into())]);
                ui.end_row();

                ui.label(&l.serial_flow);
                combo(
                    ui,
                    "serial_flow",
                    &mut dlg.settings.flow_control,
                    &[
                        (FlowControl::None, l.serial_flow_none.clone()),
                        (FlowControl::Software, l.serial_flow_software.clone()),
                        (FlowControl::Hardware, l.serial_flow_hardware.clone()),
                    ],
                );
                ui.end_row();

                ui.label(&l.serial_enter);
                let endings: Vec<(LineEnding, String)> = LineEnding::ALL.iter().map(|e| (*e, e.label().to_string())).collect();
                combo(ui, "serial_enter", &mut dlg.settings.line_ending, &endings);
                ui.end_row();

                ui.label("");
                ui.checkbox(&mut dlg.settings.local_echo, &l.serial_echo).on_hover_text(&l.serial_echo_hint);
                ui.end_row();
            });

            ui.add_space(4.0);
            ui.label(rusty_ui::Text::Caption.rich(&l.serial_default_hint).color(tk::TEXT_MUTED));
            ui.add_space(4.0);
            ui.separator();
            ui.horizontal(|ui| {
                let can_connect = !dlg.settings.port.trim().is_empty() && dlg.baud().is_some();
                ui.add_enabled_ui(can_connect, |ui| {
                    if ui.button(ph::with_text(ph::PLUG, &l.btn_connect)).clicked() {
                        action = Some(Action::Connect);
                    }
                });
                if ui.button(&l.dlg_cancel_btn).clicked() {
                    action = Some(Action::Cancel);
                }
            });
        });

    match action {
        Some(Action::Connect) => {
            let Some(baud) = dlg.baud() else { return };
            dlg.settings.baud = baud;
            dlg.settings.port = dlg.settings.port.trim().to_string();
            // Mémorise les réglages pour la prochaine fois.
            app.config.serial = dlg.settings.clone();
            app.save_config();
            app.open_serial(dlg.settings);
        }
        Some(Action::Cancel) => {}
        None if open => app.serial_dialog = Some(dlg),
        None => {}
    }
}
