mod app;
mod clipboard;
mod db;
mod models;

use std::fs;
use std::sync::{mpsc, Arc, Mutex};

use anyhow::{Context, Result};
use directories::BaseDirs;
use eframe::egui;

use crate::app::ClipboardApp;
use crate::clipboard::ClipboardMonitor;
use crate::db::Db;
use crate::models::Settings;

#[derive(Debug)]
pub enum AppEvent {
    NewClip,
}

fn main() -> Result<()> {
    let base_dirs = BaseDirs::new().context("locate base directories")?;
    let data_dir = base_dirs.data_dir().join("cliprust");
    fs::create_dir_all(&data_dir)
        .with_context(|| format!("create data dir at {}", data_dir.display()))?;

    let db_path = data_dir.join("clips.db");
    let settings_path = data_dir.join("config.toml");

    let db = Db::new(db_path);
    db.init()?;

    let settings = Settings::load(&settings_path).unwrap_or_default();
    let settings = Arc::new(Mutex::new(settings));

    let (sender, receiver) = mpsc::channel();
    let _monitor_handle = ClipboardMonitor::new(db.clone(), settings.clone(), sender).start();

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ClipRust")
            .with_inner_size([420.0, 600.0]),
        ..Default::default()
    };

    let app = ClipboardApp::new(db, settings, settings_path, receiver);
    if let Err(err) = eframe::run_native(
        "ClipRust",
        native_options,
        Box::new(|_cc| Ok(Box::new(app))),
    ) {
        return Err(anyhow::anyhow!("start egui app: {err:?}"));
    }

    Ok(())
}
