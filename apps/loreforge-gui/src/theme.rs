//! Colour themes for the desktop app.

use eframe::egui::{self, Color32, Visuals};

/// Background colours that set a dark theme's tint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Palette {
    panel: Color32,
    window: Color32,
    extreme: Color32,
    faint: Color32,
}

const DARK_BLUE: Palette = Palette {
    panel: Color32::from_rgb(18, 26, 40),
    window: Color32::from_rgb(22, 32, 50),
    extreme: Color32::from_rgb(10, 16, 28),
    faint: Color32::from_rgb(26, 38, 58),
};

const GRAY: Palette = Palette {
    panel: Color32::from_rgb(58, 58, 60),
    window: Color32::from_rgb(64, 64, 66),
    extreme: Color32::from_rgb(40, 40, 42),
    faint: Color32::from_rgb(70, 70, 72),
};

/// A user-selectable colour theme. Dark is the default.
// `Serialize`/`Deserialize` let the theme be saved in the preferences file by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Theme {
    /// egui's standard dark theme.
    #[default]
    Dark,
    /// egui's standard light theme.
    Light,
    /// Dark theme with navy backgrounds.
    DarkBlue,
    /// Dark theme with neutral mid-gray backgrounds.
    Gray,
}

impl Theme {
    /// Every theme, in menu order.
    pub const ALL: [Self; 4] = [Self::Dark, Self::Light, Self::DarkBlue, Self::Gray];

    /// Name shown in the View menu.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
            Self::DarkBlue => "Dark Blue",
            Self::Gray => "Gray",
        }
    }

    /// The light/dark family egui uses to pick default widget colours.
    #[must_use]
    pub const fn base(self) -> egui::Theme {
        match self {
            Self::Light => egui::Theme::Light,
            Self::Dark | Self::DarkBlue | Self::Gray => egui::Theme::Dark,
        }
    }

    /// The full set of egui colours for this theme.
    #[must_use]
    pub fn visuals(self) -> Visuals {
        match self {
            Self::Dark => Visuals::dark(),
            Self::Light => Visuals::light(),
            Self::DarkBlue => tinted_dark(DARK_BLUE),
            Self::Gray => tinted_dark(GRAY),
        }
    }

    /// Make this theme active in `ctx`, regardless of the operating system's light/dark setting.
    ///
    /// # Arguments
    ///
    /// * `ctx` - The egui context of the window to restyle.
    pub fn apply(self, ctx: &egui::Context) {
        let base = self.base();
        ctx.set_theme(base);
        ctx.set_visuals_of(base, self.visuals());
    }
}

/// egui's dark visuals with the background colours replaced by `palette`.
fn tinted_dark(palette: Palette) -> Visuals {
    Visuals {
        panel_fill: palette.panel,
        window_fill: palette.window,
        extreme_bg_color: palette.extreme,
        faint_bg_color: palette.faint,
        // `..` fills every other field from the given value (like `dict | overrides` in Python).
        ..Visuals::dark()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_theme_is_dark() {
        assert_eq!(Theme::default(), Theme::Dark);
    }

    #[test]
    fn labels_are_unique() {
        let mut labels = Theme::ALL.map(Theme::label);
        labels.sort_unstable();

        assert!(labels.windows(2).all(|pair| pair[0] != pair[1]));
    }

    #[test]
    fn only_light_uses_light_base_and_visuals() {
        for theme in Theme::ALL {
            let is_light = theme == Theme::Light;

            assert_eq!(theme.base() == egui::Theme::Light, is_light, "{theme:?}");
            assert_eq!(theme.visuals().dark_mode, !is_light, "{theme:?}");
        }
    }

    #[test]
    fn tinted_themes_use_their_palette() {
        assert_eq!(Theme::DarkBlue.visuals().panel_fill, DARK_BLUE.panel);
        assert_eq!(Theme::Gray.visuals().window_fill, GRAY.window);
    }

    #[test]
    fn apply_overrides_system_preference() {
        let ctx = egui::Context::default();
        ctx.set_theme(egui::Theme::Light);

        Theme::Gray.apply(&ctx);

        assert_eq!(ctx.theme(), egui::Theme::Dark);
        assert_eq!(ctx.global_style().visuals.panel_fill, GRAY.panel);
    }
}
