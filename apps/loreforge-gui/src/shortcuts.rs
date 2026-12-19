//! Keyboard shortcuts, following Calibre's where it has one: `A` adds books, `E` edits the
//! selected book's metadata, `V` views (reads) it, Ctrl+F searches. Shortcuts without Ctrl are
//! ignored while a text box has the keyboard, so typing a title never triggers them.

use eframe::egui::{self, Key, KeyboardShortcut, Modifiers};

/// Something a shortcut does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Open another library.
    OpenLibrary,
    /// Add books to the open library.
    AddBooks,
    /// Edit the selected book's metadata.
    EditMetadata,
    /// Open the selected book in the reader.
    ReadBook,
    /// Put the cursor in the search field.
    FocusSearch,
    /// Switch between the table and the cover grid.
    ToggleView,
    /// Open or close the jobs panel.
    ToggleJobs,
    /// Select the book above the selected one.
    SelectPrevious,
    /// Select the book below the selected one.
    SelectNext,
}

/// Every shortcut and its action.
const SHORTCUTS: [(Action, KeyboardShortcut); 9] = [
    (
        Action::OpenLibrary,
        KeyboardShortcut::new(Modifiers::COMMAND, Key::O),
    ),
    (
        Action::AddBooks,
        KeyboardShortcut::new(Modifiers::NONE, Key::A),
    ),
    (
        Action::EditMetadata,
        KeyboardShortcut::new(Modifiers::NONE, Key::E),
    ),
    (
        Action::ReadBook,
        KeyboardShortcut::new(Modifiers::NONE, Key::V),
    ),
    (
        Action::FocusSearch,
        KeyboardShortcut::new(Modifiers::COMMAND, Key::F),
    ),
    (
        Action::ToggleView,
        KeyboardShortcut::new(Modifiers::COMMAND, Key::G),
    ),
    (
        Action::ToggleJobs,
        KeyboardShortcut::new(Modifiers::COMMAND, Key::J),
    ),
    (
        Action::SelectPrevious,
        KeyboardShortcut::new(Modifiers::NONE, Key::ArrowUp),
    ),
    (
        Action::SelectNext,
        KeyboardShortcut::new(Modifiers::NONE, Key::ArrowDown),
    ),
];

/// The actions whose shortcuts were pressed this frame. Their key presses are consumed, so
/// no widget also acts on them.
///
/// # Arguments
///
/// * `ctx` - The window's egui context.
pub fn pressed(ctx: &egui::Context) -> Vec<Action> {
    let typing = ctx.egui_wants_keyboard_input();
    ctx.input_mut(|input| {
        SHORTCUTS
            .iter()
            // Plain keys belong to the text box being typed in.
            .filter(|(_, shortcut)| !(typing && shortcut.modifiers.is_none()))
            .filter(|(_, shortcut)| input.consume_shortcut(shortcut))
            .map(|&(action, _)| action)
            .collect()
    })
}

/// How `action`'s shortcut is written on this system (e.g. "Ctrl+O", or "Cmd+O" on a Mac), to
/// show beside menu items.
///
/// # Arguments
///
/// * `ctx` - The window's egui context.
/// * `action` - The action.
pub fn label(ctx: &egui::Context, action: Action) -> String {
    SHORTCUTS
        .iter()
        .find(|(known, _)| *known == action)
        .map_or_else(String::new, |(_, shortcut)| ctx.format_shortcut(shortcut))
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;

    use super::*;

    /// The actions pressed when `key` goes down with `modifiers`.
    fn press(key: Key, modifiers: Modifiers) -> Vec<Action> {
        let mut harness = Harness::new_ui_state(
            |ui, actions: &mut Vec<Action>| actions.extend(pressed(ui.ctx())),
            Vec::new(),
        );
        harness.step();
        harness.key_press_modifiers(modifiers, key);
        harness.step();
        harness.state().clone()
    }

    #[test]
    fn shortcuts_map_to_their_actions() {
        assert_eq!(press(Key::A, Modifiers::NONE), [Action::AddBooks]);
        assert_eq!(press(Key::O, Modifiers::COMMAND), [Action::OpenLibrary]);
        assert_eq!(press(Key::ArrowDown, Modifiers::NONE), [Action::SelectNext]);
        assert_eq!(press(Key::Z, Modifiers::NONE), []);
    }

    #[test]
    fn every_action_has_one_distinct_shortcut() {
        let ctx = egui::Context::default();
        let labels: std::collections::HashSet<String> = SHORTCUTS
            .iter()
            .map(|&(action, _)| label(&ctx, action))
            .collect();

        assert_eq!(labels.len(), SHORTCUTS.len());
        assert!(labels.iter().all(|label| !label.is_empty()));
    }
}
