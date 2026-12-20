//! How the reader shows a book's text: its size, typeface, line spacing, margins and colours,
//! kept between runs in the preferences, and the menu that changes them.

use eframe::egui::{self, Ui};
use loreforge_formats::render::{Colours, Font, PageStyle};
use serde::{Deserialize, Serialize};

/// Smallest and largest text size, as a multiple of the default.
pub const TEXT_SCALES: (f32, f32) = (0.5, 3.0);
/// The line spacings offered, as multiples of the text's size.
const LINE_SPACINGS: [f32; 4] = [1.2, 1.5, 1.8, 2.0];
/// The widest margin offered, in CSS pixels at each side.
const MAX_MARGIN: u16 = 200;

/// Colours to show pages in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PageColours {
    /// The book's own.
    #[default]
    Book,
    /// Black on white.
    Light,
    /// Dark brown on cream.
    Sepia,
    /// Light grey on near black.
    Dark,
    /// Light blue-grey on navy, as the Dark Blue theme.
    DarkBlue,
    /// Light grey on mid grey, as the Gray theme.
    Gray,
}

impl PageColours {
    /// Every choice, in menu order.
    pub const ALL: [Self; 6] = [
        Self::Book,
        Self::Light,
        Self::Sepia,
        Self::Dark,
        Self::DarkBlue,
        Self::Gray,
    ];

    /// The choice's name, for menus.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Book => "The book's own",
            Self::Light => "Light",
            Self::Sepia => "Sepia",
            Self::Dark => "Dark",
            Self::DarkBlue => "Dark Blue",
            Self::Gray => "Gray",
        }
    }

    /// The colours, or `None` for the book's own.
    pub const fn colours(self) -> Option<Colours> {
        let (text, background, link) = match self {
            Self::Book => return None,
            Self::Light => ([0, 0, 0], [255, 255, 255], [0, 0, 238]),
            Self::Sepia => ([67, 52, 34], [244, 236, 216], [140, 70, 20]),
            Self::Dark => ([220, 220, 220], [24, 24, 24], [120, 170, 255]),
            Self::DarkBlue => ([200, 212, 230], [18, 26, 40], [120, 180, 255]),
            Self::Gray => ([230, 230, 230], [64, 64, 66], [150, 200, 255]),
        };
        Some(Colours {
            text,
            background,
            link,
        })
    }
}

/// How the reader shows a book's text.
///
/// Unknown or missing fields take their defaults (`#[serde(default)]`), so preferences written
/// by an older or newer version still load.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReaderSettings {
    /// The text size, as a multiple of the default, within [`TEXT_SCALES`].
    pub text_scale: f32,
    /// The typeface.
    pub font: Font,
    /// The line spacing as a multiple of the text's size, or `None` for the book's own.
    pub line_spacing: Option<f32>,
    /// Space at each side of the page, in CSS pixels.
    pub margin: u16,
    /// The page's colours.
    pub colours: PageColours,
}

impl Default for ReaderSettings {
    fn default() -> Self {
        Self {
            text_scale: 1.0,
            font: Font::Book,
            line_spacing: None,
            margin: 0,
            colours: PageColours::Book,
        }
    }
}

impl ReaderSettings {
    /// How pages are styled with these settings (the text size goes with the window instead).
    pub const fn style(&self) -> PageStyle {
        PageStyle {
            font: self.font,
            line_spacing: self.line_spacing,
            margin: self.margin,
            colours: self.colours.colours(),
        }
    }

    /// The settings as loaded from a file that may hold anything: the text size within
    /// [`TEXT_SCALES`] (the default if it is not a number) and the margin at most
    /// [`MAX_MARGIN`].
    #[must_use]
    pub fn checked(self) -> Self {
        let text_scale = if self.text_scale.is_finite() {
            self.text_scale.clamp(TEXT_SCALES.0, TEXT_SCALES.1)
        } else {
            1.0
        };
        Self {
            text_scale,
            margin: self.margin.min(MAX_MARGIN),
            ..self
        }
    }

    /// The menu that changes the typeface, line spacing, margins and colours.
    pub fn menu(&mut self, ui: &mut Ui) {
        ui.menu_button("Font", |ui| {
            for font in Font::ALL {
                ui.radio_value(&mut self.font, font, font.label());
            }
        });
        ui.menu_button("Line spacing", |ui| {
            ui.radio_value(&mut self.line_spacing, None, "The book's own");
            for spacing in LINE_SPACINGS {
                ui.radio_value(&mut self.line_spacing, Some(spacing), format!("{spacing}"));
            }
        });
        ui.menu_button("Page colours", |ui| {
            for colours in PageColours::ALL {
                ui.radio_value(&mut self.colours, colours, colours.label());
            }
        });
        ui.add(
            egui::Slider::new(&mut self.margin, 0..=MAX_MARGIN)
                .step_by(10.0)
                .suffix(" px")
                .text("Margins"),
        );
        if ui.button("Reset").clicked() {
            *self = Self {
                text_scale: self.text_scale,
                ..Self::default()
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_make_the_page_style_and_are_kept_in_range() {
        let settings = ReaderSettings {
            text_scale: 9.0,
            font: Font::Serif,
            line_spacing: Some(1.5),
            margin: 900,
            colours: PageColours::Sepia,
        }
        .checked();

        assert!((settings.text_scale - TEXT_SCALES.1).abs() < f32::EPSILON);
        assert_eq!(settings.margin, MAX_MARGIN);
        let style = settings.style();
        assert_eq!(style.font, Font::Serif);
        assert_eq!(style.colours, PageColours::Sepia.colours());
        assert_eq!(ReaderSettings::default().style(), PageStyle::default());
        let unknown = ReaderSettings {
            text_scale: f32::NAN,
            ..ReaderSettings::default()
        };
        assert!((unknown.checked().text_scale - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn settings_survive_being_saved_as_json() {
        let settings = ReaderSettings {
            line_spacing: Some(1.8),
            colours: PageColours::DarkBlue,
            ..ReaderSettings::default()
        };

        let json = serde_json::to_string(&settings).expect("saved");

        assert_eq!(
            serde_json::from_str::<ReaderSettings>(&json).expect("loaded"),
            settings
        );
    }
}
