//! The help pane: how to use Candela, and what every setting does, from
//! help.md.

use std::sync::LazyLock;

use eframe::egui;
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

use crate::settings::NAME_HELP;

/// help.md, with the name tokens the name fields also show on hover.
static TEXT: LazyLock<String> = LazyLock::new(|| include_str!("help.md").replace("{name_tokens}", NAME_HELP));

/// The help pane's contents. Returns false when it asks to be closed.
pub fn show(ui: &mut egui::Ui, cache: &mut CommonMarkCache) -> bool {
    let mut open = true;
    ui.horizontal(|ui| {
        ui.heading("Help");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Close").clicked() {
                open = false;
            }
        });
    });
    ui.separator();
    egui::ScrollArea::vertical().show(ui, |ui| {
        CommonMarkViewer::new().show(ui, cache, &TEXT);
    });
    open
}
