//! Highlights and notes in the reader: choosing text by dragging over the page, the popup that
//! highlights or copies it, the highlights drawn over the page, and the panel listing them with
//! their notes.
//!
//! The worker finds the text under the pointer and outlines ranges of it (see
//! [`Request::Select`] and [`Request::Highlights`]); the window draws the outlines over the
//! page's picture, so choosing text never waits for the page to be drawn again.

use eframe::egui::{self, Color32, Key, Pos2, Rect, Response, RichText, Ui, pos2, vec2};
use loreforge_core::library::calibre::{Highlight, HighlightColour, HighlightId, NewHighlight};
use loreforge_formats::render::{Selection, TextRect, Window, compare_places};

use super::worker::{Outline, Range, Request, Scroll};
use super::{Layout, Reader, Side};

/// How opaque highlights and the selection are drawn over the text, out of 255.
const MARK_ALPHA: u8 = 96;
/// The fill of the sentence being read aloud: a faint blue, unlike any highlight's colour.
const SPOKEN: Color32 = Color32::from_rgba_premultiplied(30, 60, 110, 70);
/// Most characters of a highlight's text listed in the panel.
const LISTED_CHARS: usize = 300;

/// Text chosen on the page.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Chosen {
    /// The section it is in.
    pub(super) section: usize,
    /// The text, its places and its outline.
    pub(super) selection: Selection,
}

/// A drag choosing text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Drag {
    /// Where it started, in device pixels from the section's top left.
    anchor: [f32; 2],
    /// Where the pointer was last, likewise.
    last: [f32; 2],
    /// Whether the pointer is still held down.
    held: bool,
}

/// A highlight whose note and colour are being changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Editing {
    /// The highlight.
    pub(super) id: HighlightId,
    /// Its note so far.
    pub(super) note: String,
    /// Its colour so far.
    pub(super) colour: HighlightColour,
    /// Whether the note's field has been given the cursor yet.
    focused: bool,
}

/// What the reader asked for in the highlights panel or the selection's popup this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HighlightAction {
    /// Highlight the chosen text in this colour.
    Highlight(HighlightColour),
    /// Highlight the chosen text and start writing a note on it.
    Note,
    /// Copy the chosen text.
    Copy,
    /// Go to the highlight at this index.
    Go(usize),
    /// Start changing the note and colour of the highlight at this index.
    Edit(usize),
    /// Save the note and colour being changed.
    Save,
    /// Stop changing them without saving.
    Cancel,
    /// Remove the highlight at this index.
    Remove(usize),
}

/// Put `highlights` in reading order: by section, then by where they start.
pub(super) fn sort(highlights: &mut [Highlight]) {
    highlights.sort_by(|first, second| {
        first
            .section
            .cmp(&second.section)
            .then_with(|| compare_places(&first.start, &second.start))
    });
}

/// The colour `colour` is drawn in over the text, see-through.
fn fill(colour: HighlightColour) -> Color32 {
    let [red, green, blue] = swatch(colour);
    Color32::from_rgba_unmultiplied(red, green, blue, MARK_ALPHA)
}

/// The colour `colour` is drawn in on its own, as red, green and blue.
fn swatch(colour: HighlightColour) -> [u8; 3] {
    match colour {
        HighlightColour::Yellow => [255, 214, 0],
        HighlightColour::Green => [80, 200, 90],
        HighlightColour::Blue => [90, 160, 255],
        HighlightColour::Pink => [255, 120, 190],
    }
}

/// `text` cut to at most [`LISTED_CHARS`] characters, with `...` where it was cut.
fn listed(text: &str) -> std::borrow::Cow<'_, str> {
    match text.char_indices().nth(LISTED_CHARS) {
        Some((cut, _)) => format!("{}...", text[..cut].trim_end()).into(),
        None => text.into(),
    }
}

/// Whether the pointer moved from `before` to `after` by a device pixel or more, enough to choose
/// different text.
fn moved(before: [f32; 2], after: [f32; 2]) -> bool {
    before
        .iter()
        .zip(after)
        .any(|(before, after)| (before - after).abs() >= 1.0)
}

/// The rectangle `mark` (in device pixels from its section's top left) on the screen, for a
/// page area `rect` showing the section from `offset` device pixels down.
fn on_screen(mark: &TextRect, rect: Rect, offset: u32, pixels_per_point: f32) -> Rect {
    // Pixel offsets are far below f32's exact range.
    #[expect(clippy::cast_precision_loss, reason = "see above")]
    let top = (mark.top - offset as f32) / pixels_per_point;
    Rect::from_min_size(
        pos2(rect.left() + mark.left / pixels_per_point, rect.top() + top),
        vec2(mark.width, mark.height) / pixels_per_point,
    )
}

impl Reader {
    /// Tell the worker which ranges to outline: the highlights as they now stand.
    pub(super) fn send_highlights(&self) {
        let ranges = self
            .highlights
            .iter()
            .map(|highlight| Range {
                id: Outline::Highlight(highlight.id),
                section: highlight.section,
                start: highlight.start.clone(),
                end: highlight.end.clone(),
            })
            .chain(self.spoken_range())
            .collect();
        // As for views, a failed send means the worker is gone and nothing more is drawn.
        let _ = self.requests.send(Request::Highlights(ranges));
    }

    /// The point of the section shown under `position`, in device pixels from the section's top
    /// left, for a page area `rect`; `None` while another section is being laid out.
    fn page_point(
        &self,
        position: Pos2,
        rect: Rect,
        window: Window,
        scale: f32,
    ) -> Option<[f32; 2]> {
        let shown = self.shown().filter(|shown| shown.section == self.section)?;
        // Pixel offsets are far below f32's exact range.
        #[expect(clippy::cast_precision_loss, reason = "see above")]
        let offset = self.view_offset(shown, window) as f32;
        Some([
            (position.x - rect.left()) * scale,
            (position.y - rect.top()) * scale + offset,
        ])
    }

    /// Choose text by dragging over the page; a click clears the choice, or opens the note of
    /// the highlight clicked. Escape clears the choice and Ctrl+C copies it.
    pub(super) fn choose_text(&mut self, ui: &Ui, response: &Response, rect: Rect, window: Window) {
        if self.layout() != Some(Layout::Flowing) {
            return;
        }
        if self.chosen.is_some() && !ui.ctx().egui_wants_keyboard_input() {
            let (escape, copy) = ui.input(|input| {
                let copy = input
                    .events
                    .iter()
                    .any(|event| matches!(event, egui::Event::Copy));
                (input.key_pressed(Key::Escape), copy)
            });
            if copy {
                self.act_on_highlight(HighlightAction::Copy, ui);
            }
            if escape {
                self.chosen = None;
                self.drag = None;
            }
        }
        if response.drag_stopped()
            && let Some(drag) = &mut self.drag
        {
            drag.held = false;
        }
        let scale = ui.ctx().pixels_per_point();
        let Some(point) = response
            .interact_pointer_pos()
            .and_then(|position| self.page_point(position, rect, window, scale))
        else {
            return;
        };
        if response.drag_started() {
            self.chosen = None;
            // A drag starts once the pointer has moved a little: it was pressed at the origin.
            let origin = ui.input(|input| input.pointer.press_origin());
            let anchor = origin.and_then(|position| self.page_point(position, rect, window, scale));
            self.drag = anchor.map(|anchor| Drag {
                anchor,
                last: anchor,
                held: true,
            });
        }
        if response.dragged() {
            if let Some(drag) = self.drag.as_mut().filter(|drag| moved(drag.last, point)) {
                drag.last = point;
                let _ = self.requests.send(Request::Select {
                    section: self.section,
                    from: drag.anchor,
                    to: point,
                });
            }
        } else if response.clicked() {
            self.chosen = None;
            self.drag = None;
            if let Some(index) = self.highlight_at(point) {
                self.act_on_highlight(HighlightAction::Edit(index), ui);
            }
        }
    }

    /// The index of the highlight drawn at `point` of the section shown, if one is.
    fn highlight_at(&self, point: [f32; 2]) -> Option<usize> {
        let page = self.page.as_ref()?;
        let [x, y] = point;
        let id = page.marks.iter().find_map(|(id, mark)| match id {
            Outline::Highlight(id)
                if (mark.left..=mark.left + mark.width).contains(&x)
                    && (mark.top..=mark.top + mark.height).contains(&y) =>
            {
                Some(*id)
            }
            Outline::Highlight(_) | Outline::Spoken => None,
        })?;
        self.highlights
            .iter()
            .position(|highlight| highlight.id == id)
    }

    /// Draw the highlights, and the text chosen, over the picture of the page area `rect`
    /// showing its section from `offset` device pixels down.
    pub(super) fn paint_marks(&self, painter: &egui::Painter, rect: Rect, offset: u32, scale: f32) {
        let Some(page) = &self.page else {
            return;
        };
        for (id, mark) in &page.marks {
            let colour = match id {
                Outline::Highlight(id) => fill(
                    self.highlights
                        .iter()
                        .find(|highlight| highlight.id == *id)
                        .map_or_else(HighlightColour::default, |highlight| highlight.colour),
                ),
                Outline::Spoken => SPOKEN,
            };
            painter.rect_filled(on_screen(mark, rect, offset, scale), 0.0, colour);
        }
        if let Some(chosen) = self
            .chosen
            .as_ref()
            .filter(|chosen| chosen.section == page.shown.section)
        {
            let selected = painter
                .ctx()
                .global_style()
                .visuals
                .selection
                .bg_fill
                .gamma_multiply(0.5);
            for mark in &chosen.selection.rects {
                painter.rect_filled(on_screen(mark, rect, offset, scale), 0.0, selected);
            }
        }
    }

    /// Once text is chosen, a popup below it to highlight it (in a colour, or with a note) or
    /// copy it.
    pub(super) fn selection_popup(&mut self, ui: &Ui, rect: Rect, window: Window) {
        if self.drag.is_none_or(|drag| drag.held) {
            return;
        }
        let (Some(chosen), Some(shown)) = (&self.chosen, self.shown()) else {
            return;
        };
        let Some(last) = chosen.selection.rects.last() else {
            return;
        };
        let scale = ui.ctx().pixels_per_point();
        let below = on_screen(last, rect, self.view_offset(shown, window), scale).left_bottom();
        let position = pos2(
            below.x.clamp(rect.left(), rect.right()),
            below.y.clamp(rect.top(), rect.bottom()),
        );
        let mut action = None;
        egui::Area::new(egui::Id::unique("reader_selection"))
            .order(egui::Order::Foreground)
            .fixed_pos(position)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for colour in HighlightColour::ALL {
                            let [red, green, blue] = swatch(colour);
                            let button = egui::Button::new(
                                RichText::new(colour.name()).color(Color32::BLACK),
                            )
                            .fill(Color32::from_rgb(red, green, blue));
                            if ui.add(button).clicked() {
                                action = Some(HighlightAction::Highlight(colour));
                            }
                        }
                        if ui.button("Add note").clicked() {
                            action = Some(HighlightAction::Note);
                        }
                        if ui.button("Copy").clicked() {
                            action = Some(HighlightAction::Copy);
                        }
                    });
                });
            });
        if let Some(action) = action {
            self.act_on_highlight(action, ui);
        }
    }

    /// The highlights in reading order: each under the title of the part of the book it is in,
    /// leading there, with its note and buttons to change or remove it.
    pub(super) fn highlights_panel(&mut self, ui: &mut Ui) {
        if let Some(error) = &self.bookmark_error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if self.highlights.is_empty() {
            ui.weak("No highlights yet. Drag over the text to choose some.");
        }
        let mut action = None;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                for (index, highlight) in self.highlights.iter().enumerate() {
                    ui.label(RichText::new(self.section_title(highlight.section)).weak());
                    let text = egui::Button::new(listed(&highlight.text).as_ref())
                        .fill(fill(highlight.colour))
                        .wrap_mode(egui::TextWrapMode::Wrap);
                    if ui.add(text).clicked() {
                        action = Some(HighlightAction::Go(index));
                    }
                    match &mut self.editing {
                        Some(editing) if editing.id == highlight.id => {
                            action = note_editor(ui, editing).or(action);
                        }
                        _ => {
                            if !highlight.note.is_empty() {
                                ui.label(RichText::new(&highlight.note).italics());
                            }
                            ui.horizontal(|ui| {
                                let edit = if highlight.note.is_empty() {
                                    "Add note"
                                } else {
                                    "Edit note"
                                };
                                if ui.small_button(edit).clicked() {
                                    action = Some(HighlightAction::Edit(index));
                                }
                                if ui.small_button("Remove").clicked() {
                                    action = Some(HighlightAction::Remove(index));
                                }
                            });
                        }
                    }
                    ui.add_space(6.0);
                }
            });
        if let Some(action) = action {
            self.act_on_highlight(action, ui);
        }
    }

    /// Carry out what the reader asked for in the highlights panel or the selection's popup.
    fn act_on_highlight(&mut self, action: HighlightAction, ui: &Ui) {
        match action {
            HighlightAction::Highlight(colour) => {
                self.highlight_chosen(colour);
            }
            HighlightAction::Note => {
                if let Some(index) = self.highlight_chosen(HighlightColour::default()) {
                    self.act_on_highlight(HighlightAction::Edit(index), ui);
                }
            }
            HighlightAction::Copy => {
                if let Some(chosen) = &self.chosen {
                    ui.ctx().copy_text(chosen.selection.text.clone());
                }
            }
            HighlightAction::Go(index) => {
                if let Some(highlight) = self.highlights.get(index) {
                    let scroll = Scroll::Place(highlight.start.clone());
                    self.go_to_section(highlight.section, scroll);
                }
            }
            HighlightAction::Edit(index) => {
                if let Some(highlight) = self.highlights.get(index) {
                    self.editing = Some(Editing {
                        id: highlight.id,
                        note: highlight.note.clone(),
                        colour: highlight.colour,
                        focused: false,
                    });
                    self.side = Some(Side::Highlights);
                }
            }
            HighlightAction::Save => {
                let Some(Editing {
                    id, note, colour, ..
                }) = self.editing.take()
                else {
                    return;
                };
                let note = note.trim();
                if self
                    .store(|annotations| annotations.edit_highlight(id, note, colour))
                    .is_some()
                    && let Some(highlight) = self
                        .highlights
                        .iter_mut()
                        .find(|highlight| highlight.id == id)
                {
                    note.clone_into(&mut highlight.note);
                    highlight.colour = colour;
                }
            }
            HighlightAction::Cancel => self.editing = None,
            HighlightAction::Remove(index) => {
                let Some(id) = self.highlights.get(index).map(|highlight| highlight.id) else {
                    return;
                };
                if self
                    .store(|annotations| annotations.remove_highlight(id))
                    .is_some()
                {
                    self.highlights.retain(|highlight| highlight.id != id);
                    self.send_highlights();
                }
            }
        }
    }

    /// Highlight the text chosen in `colour`.
    ///
    /// # Returns
    ///
    /// The new highlight's index, or `None` if nothing is chosen or it could not be saved.
    fn highlight_chosen(&mut self, colour: HighlightColour) -> Option<usize> {
        let Chosen { section, selection } = self.chosen.take()?;
        self.drag = None;
        let added = self.store(|annotations| {
            annotations.add_highlight(&NewHighlight {
                section,
                start: &selection.start,
                end: &selection.end,
                text: &selection.text,
                colour,
            })
        })?;
        let id = added.id;
        self.highlights.push(added);
        sort(&mut self.highlights);
        self.send_highlights();
        self.highlights
            .iter()
            .position(|highlight| highlight.id == id)
    }
}

/// The field for a highlight's note, with its colours; Save or Ctrl+Enter saves them, Cancel or
/// Escape stops changing them.
fn note_editor(ui: &mut Ui, editing: &mut Editing) -> Option<HighlightAction> {
    let field = ui.add(
        egui::TextEdit::multiline(&mut editing.note)
            .hint_text("Note")
            .desired_rows(3)
            .desired_width(f32::INFINITY),
    );
    // The field takes the cursor when it appears, so the reader can type straight away.
    if !std::mem::replace(&mut editing.focused, true) {
        field.request_focus();
    }
    ui.horizontal_wrapped(|ui| {
        for colour in HighlightColour::ALL {
            ui.selectable_value(&mut editing.colour, colour, colour.name());
        }
    });
    let (save, escape) = ui.input(|input| {
        (
            input.modifiers.command && input.key_pressed(Key::Enter),
            input.key_pressed(Key::Escape),
        )
    });
    let mut action = None;
    ui.horizontal(|ui| {
        if ui.small_button("Save").clicked() || save {
            action = Some(HighlightAction::Save);
        } else if ui.small_button("Cancel").clicked() || escape {
            action = Some(HighlightAction::Cancel);
        }
    });
    action
}
