//! LoreForge desktop application.
//!
//! Opens the Calibre library named on the command line (`loreforge <library folder>`), or one
//! chosen with File > Open Library, in a window with the app icon, theme selection and zoom.

// In release builds on Windows, use the GUI subsystem so no console window opens alongside the
// app. `cfg_attr` applies the attribute only when the condition holds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod add_books;
mod app;
mod book_list;
mod cover_grid;
mod covers;
mod details;
mod display;
mod edit_dialog;
mod jobs;
mod library;
mod preferences;
mod reader;
mod shortcuts;
mod tag_browser;
mod theme;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use eframe::egui::ViewportBuilder;
use tracing::level_filters::LevelFilter;

use crate::app::LoreForgeApp;
use crate::preferences::Preferences;

/// Window icon, compiled into the executable so no asset files need to ship with it.
const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/icons/loreforge-256.png");

fn main() -> Result<()> {
    load_dotenv()?;
    loreforge_core::telemetry::init(LevelFilter::INFO).context("failed to start logging")?;

    let icon = eframe::icon_data::from_png_bytes(APP_ICON_PNG)
        .context("embedded window icon is not a valid PNG")?;
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("LoreForge")
            .with_app_id("loreforge")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([640.0, 400.0])
            .with_icon(Arc::new(icon)),
        ..Default::default()
    };

    tracing::info!(version = env!("CARGO_PKG_VERSION"), "starting LoreForge");
    eframe::run_native(
        "LoreForge",
        options,
        Box::new(|creation_context| {
            let ctx = &creation_context.egui_ctx;
            let mut app = LoreForgeApp::with_preferences(Preferences::default_path(), ctx);
            // A library named on the command line wins over the one open last time.
            match std::env::args_os().nth(1).map(PathBuf::from) {
                Some(root) => app.open_library(root, ctx),
                None => app.open_last_library(ctx),
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|error| anyhow::anyhow!("the window could not be opened: {error}"))
}

/// Load variables from a `.env` file in the working directory, if one exists.
fn load_dotenv() -> Result<()> {
    match dotenvy::dotenv() {
        Ok(_) => Ok(()),
        Err(error) if error.not_found() => Ok(()),
        Err(error) => Err(error).context("failed to read .env"),
    }
}
