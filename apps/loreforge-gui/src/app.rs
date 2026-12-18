//! The top-level LoreForge window.

use eframe::egui::{self, CentralPanel, MenuBar, Panel, Ui};

use crate::theme::Theme;

/// Smallest zoom factor reachable with Ctrl + scroll-wheel.
pub const MIN_ZOOM: f32 = 0.5;
/// Largest zoom factor reachable with Ctrl + scroll-wheel.
pub const MAX_ZOOM: f32 = 3.0;

/// State of the main window.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoreForgeApp {
    theme: Theme,
    /// Theme last pushed into the egui context; `None` until the first frame.
    applied_theme: Option<Theme>,
}

impl LoreForgeApp {
    /// Draw one frame of the window into `ui`.
    ///
    /// Kept separate from [`eframe::App::ui`] so tests can drive it with `egui_kittest`
    /// without creating a real window.
    ///
    /// # Arguments
    ///
    /// * `ui` - The root UI region of the window.
    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if self.applied_theme != Some(self.theme) {
            self.theme.apply(&ctx);
            self.applied_theme = Some(self.theme);
        }
        apply_scroll_zoom(&ctx);

        Panel::top("menu_bar").show(ui, |ui| {
            MenuBar::new().ui(ui, |ui| {
                ui.menu_button("View", |ui| self.view_menu(ui));
            });
        });
        Panel::bottom("status_bar").show(ui, |ui| {
            ui.label(format!("Zoom {:.0}%", ctx.zoom_factor() * 100.0));
        });
        CentralPanel::default().show(ui, |ui| {
            ui.heading("LoreForge");
            ui.label("Your library is empty.");
        });
    }

    fn view_menu(&mut self, ui: &mut Ui) {
        ui.label("Theme");
        for theme in Theme::ALL {
            ui.radio_value(&mut self.theme, theme, theme.label());
        }
        ui.separator();
        egui::gui_zoom::zoom_menu_buttons(ui);
    }
}

impl eframe::App for LoreForgeApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

/// Apply this frame's Ctrl + scroll-wheel (or trackpad pinch) to the window's zoom factor.
///
/// egui already handles Ctrl +, Ctrl - and Ctrl 0 by itself; scrolling has to be wired here.
fn apply_scroll_zoom(ctx: &egui::Context) {
    let delta = ctx.input(egui::InputState::zoom_delta);
    if (delta - 1.0).abs() > f32::EPSILON {
        ctx.set_zoom_factor((ctx.zoom_factor() * delta).clamp(MIN_ZOOM, MAX_ZOOM));
    }
}

#[cfg(test)]
mod tests {
    use egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, TouchPhase, Visuals, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    fn harness() -> Harness<'static, LoreForgeApp> {
        let mut harness = Harness::new_ui_state(|ui, app| app.show(ui), LoreForgeApp::default());
        harness.run();
        harness
    }

    fn ctrl_scroll(harness: &mut Harness<'_, LoreForgeApp>, lines: f32) {
        harness.event(Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, lines),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: Modifiers::COMMAND,
        });
        harness.run();
    }

    #[test]
    fn starts_in_dark_theme() {
        let harness = harness();

        assert_eq!(harness.state().theme, Theme::Dark);
        assert_eq!(harness.ctx.theme(), egui::Theme::Dark);
        assert_eq!(
            harness.ctx.global_style().visuals.panel_fill,
            Visuals::dark().panel_fill
        );
    }

    #[test]
    fn view_menu_switches_theme() {
        let mut harness = harness();

        harness.get_by_label("View").click();
        harness.run();
        harness.get_by_label("Dark Blue").click();
        harness.run();

        assert_eq!(harness.state().theme, Theme::DarkBlue);
        assert_eq!(
            harness.ctx.global_style().visuals.panel_fill,
            Theme::DarkBlue.visuals().panel_fill
        );
    }

    #[test]
    fn ctrl_scroll_up_zooms_in_and_down_zooms_out() {
        let mut harness = harness();

        ctrl_scroll(&mut harness, 1.0);
        let zoomed_in = harness.ctx.zoom_factor();
        ctrl_scroll(&mut harness, -2.0);
        let zoomed_out = harness.ctx.zoom_factor();

        assert!(zoomed_in > 1.0, "{zoomed_in}");
        assert!(zoomed_out < zoomed_in, "{zoomed_out}");
    }

    #[test]
    fn ctrl_scroll_zoom_is_clamped() {
        let mut harness = harness();

        (0..50).for_each(|_| ctrl_scroll(&mut harness, 10.0));

        assert!(harness.ctx.zoom_factor() <= MAX_ZOOM);
    }

    #[test]
    fn plain_scroll_does_not_zoom() {
        let mut harness = harness();

        harness.event(Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, 3.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        });
        harness.run();

        assert!((harness.ctx.zoom_factor() - 1.0).abs() < f32::EPSILON);
    }
}
