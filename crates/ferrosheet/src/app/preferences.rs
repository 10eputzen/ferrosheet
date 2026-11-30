//! The settings dialog (File → Settings). For now it holds the update options; each
//! change is saved right away.

use eframe::egui;

use super::App;
use crate::text;

impl App {
    pub(super) fn settings_modal(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let before = (self.settings.auto_update, self.settings.beta);
        let resp = egui::Modal::new(egui::Id::unique("settings")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading(text::settings_title());
            ui.add_space(8.0);
            ui.strong(text::updates());
            ui.checkbox(&mut self.settings.auto_update, text::auto_update());
            ui.indent("auto_update_hint", |ui| {
                ui.weak(text::auto_update_hint());
            });
            ui.checkbox(&mut self.settings.beta, text::beta_channel());
            ui.indent("beta_hint", |ui| ui.weak(text::beta_hint()));
            ui.add_space(8.0);
            ui.button(text::ok()).clicked()
        });
        if before != (self.settings.auto_update, self.settings.beta) {
            // A new channel or turning the check back on should look at the next start,
            // not a day later.
            self.settings.last_check = 0;
            self.settings.save();
        }
        if resp.inner || resp.should_close() {
            self.settings_open = false;
        }
    }
}
