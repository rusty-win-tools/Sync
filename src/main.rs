#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod engine;
mod guard;
mod jobs;
mod runner;

#[cfg(test)]
mod tests;

fn main() {
    pulse_ui::run("Sync", |cc, shell| app::SyncApp::new(&cc.egui_ctx, shell));
}
