//! Markdown for descriptions, rendered like MLflow's UI does.
//!
//! MLflow stores descriptions as Markdown: a run's or experiment's
//! `mlflow.note.content` tag, registered-model and model-version descriptions.
//! Its web UI renders them; we used to print the raw source (`## Title`,
//! `**bold**`...).
//!
//! How it works: `pulldown-cmark` is a *pull* parser. Instead of building a
//! syntax tree, it hands out a flat stream of events, e.g. for `# Hi *there*`:
//! `Start(Heading) Text("Hi ") Start(Emphasis) Text("there") End(Emphasis)
//! End(Heading)`. `egui_commonmark` walks that stream every frame and maps each
//! event to egui widgets (a bigger font for headings, italics for emphasis, a
//! framed monospace block for code, a `Grid` for tables...). That's a good fit
//! for immediate mode: nothing is retained between frames except a small cache.

use egui::{Color32, Id, Ui};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use std::cell::RefCell;
use std::fmt::Debug;
use std::hash::Hash;

thread_local! {
    /// One cache for the whole UI (egui runs on a single thread). It only keeps
    /// small per-viewer state such as table column widths, keyed by the id.
    static CACHE: RefCell<CommonMarkCache> = RefCell::new(CommonMarkCache::default());
}

/// Render `text` as Markdown (CommonMark + GitHub tables, task lists and
/// strikethrough). `id` must be stable across frames and unique on the page.
pub fn show(ui: &mut Ui, id: impl Hash + Debug, text: &str) {
    ui.scope(|ui| {
        // Our theme pins one text color on everything (`override_text_color`).
        // That color would be baked into every span, so links wouldn't be
        // link-colored and **strong** wouldn't stand out. Inside Markdown we
        // drop the override and let egui resolve per-span colors instead:
        // body text from `noninteractive`, strong text from `active`.
        // (egui fonts have no weights, so "bold" is expressed as contrast.)
        let (body, strong) = if ui.visuals().dark_mode {
            (Color32::from_rgb(0xC4, 0xCD, 0xD6), Color32::WHITE)
        } else {
            (Color32::from_rgb(0x37, 0x44, 0x4F), Color32::BLACK)
        };
        let v = ui.visuals_mut();
        v.override_text_color = None;
        v.widgets.noninteractive.fg_stroke.color = body;
        v.widgets.active.fg_stroke.color = strong;
        CACHE.with_borrow_mut(|cache| {
            CommonMarkViewer::new().show_with_id(Id::unique(("markdown", id)), ui, cache, text);
        });
    });
}

/// Render `text` as Markdown, or a dimmed placeholder when it's empty.
pub fn show_or(ui: &mut Ui, id: impl Hash + Debug, text: Option<&str>, placeholder: &str) {
    match text.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => show(ui, id, t),
        None => crate::widgets::secondary(ui, placeholder),
    }
}

/// The first block of a Markdown text as plain text, for one-line previews in
/// tables: `"# Vision training\nThe **ResNet** runs"` -> `"Vision training"`.
pub fn preview(text: &str) -> String {
    let mut out = String::new();
    for ev in Parser::new(text) {
        match ev {
            Event::Text(t) | Event::Code(t) => out.push_str(&t),
            Event::SoftBreak | Event::HardBreak => out.push(' '),
            // A block ended: stop at the first one that had any text.
            Event::End(
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::CodeBlock,
            ) if !out.trim().is_empty() => break,
            Event::Start(Tag::Item) if !out.trim().is_empty() => break,
            _ => {}
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::preview;

    #[test]
    fn preview_strips_markup_and_keeps_first_block() {
        assert_eq!(
            preview("# Vision training\nThe **ResNet** runs"),
            "Vision training"
        );
        assert_eq!(
            preview("First **candidate**:\n\n1. a\n2. b"),
            "First candidate:"
        );
        assert_eq!(
            preview("Uses `lr` and\na soft break"),
            "Uses lr and a soft break"
        );
        assert_eq!(preview("- one\n- two"), "one");
        assert_eq!(preview("plain"), "plain");
        assert_eq!(preview(""), "");
    }
}
