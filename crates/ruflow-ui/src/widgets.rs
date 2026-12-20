//! Small reusable widgets that give egui the MLflow look (cards, chips, badges...).

use crate::theme::{palette, Palette};
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Color32, CornerRadius, FontId, Frame, Margin, Response, RichText, Sense, Stroke, Ui, Vec2,
};

pub fn pal(ui: &Ui) -> Palette {
    palette(ui.ctx())
}

/// A bordered box (used for metric/param tables, charts).
pub fn boxed<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = pal(ui);
    Frame::new()
        .fill(p.card_bg)
        .stroke(Stroke::new(1.0, p.divider))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(8))
        .show(ui, add)
        .inner
}

/// Widest a chip may get; longer text is cut with "…" and shown in full on hover.
/// Narrower inline (table cells), so a second chip still has room next to it.
const CHIP_MAX_W: f32 = 280.0;
const CHIP_MAX_W_INLINE: f32 = 180.0;
const CHIP_FONT: f32 = 12.5;

/// Paint `job` as one rounded, single-line chip.
///
/// Why not a `Frame` with labels inside (what this used to be)? In a
/// `horizontal_wrapped` row, egui lets a *label* wrap into whatever space is
/// left on the current line, so a chip near the right edge got squeezed into a
/// one-character-wide column, and long tags became multi-line blocks. Here the
/// text is laid out first (one row, elided at a max width), its size is known,
/// and the chip is allocated as one fixed-size widget: the wrapping layout then
/// moves the *whole chip* to the next line when it doesn't fit.
fn chip_job(ui: &mut Ui, mut job: LayoutJob, full_text: &str) -> Response {
    let p = pal(ui);
    let pad = Vec2::new(6.0, 2.0);
    // In a wrapping row the chip may use the full row width (it will move to a
    // new line); elsewhere (e.g. a table cell) only what's left on this line.
    let room = if ui.layout().main_wrap {
        ui.max_rect().width().min(CHIP_MAX_W)
    } else {
        ui.available_width().min(CHIP_MAX_W_INLINE)
    };
    job.wrap = TextWrapping {
        max_width: (room - 2.0 * pad.x).max(24.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ui.painter().layout_job(job);
    let elided = galley.elided;
    let (rect, resp) = ui.allocate_exact_size(galley.size() + 2.0 * pad, Sense::click());
    if ui.is_rect_visible(rect) {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(4), p.chip_bg);
        ui.painter().galley(rect.min + pad, galley, p.text);
    }
    if elided {
        resp.on_hover_text(full_text)
    } else {
        resp
    }
}

fn chip_format(color: Color32) -> TextFormat {
    TextFormat {
        font_id: FontId::proportional(CHIP_FONT),
        color,
        valign: egui::Align::Center,
        ..Default::default()
    }
}

pub fn chip(ui: &mut Ui, text: impl Into<String>) -> Response {
    let text = text.into();
    let mut job = LayoutJob::default();
    job.append(&text, 0.0, chip_format(pal(ui).text));
    chip_job(ui, job, &text)
}

/// `key: value` tag chip (MLflow's `KeyValueTag`): the key stands out, the
/// value is dimmer; one line, cut with "…" when too long (full text on hover).
pub fn kv_chip(ui: &mut Ui, k: &str, v: &str) -> Response {
    let p = pal(ui);
    let mut job = LayoutJob::default();
    job.append(k, 0.0, chip_format(p.text));
    if v.is_empty() {
        return chip_job(ui, job, k);
    }
    job.append(": ", 0.0, chip_format(p.text_secondary));
    job.append(v, 0.0, chip_format(p.text_secondary));
    chip_job(ui, job, &format!("{k}: {v}"))
}

pub fn alias_chip(ui: &mut Ui, alias: &str) -> Response {
    chip(ui, format!("@ {alias}"))
}

pub fn color_dot(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 5.0, color);
}

pub fn link(ui: &mut Ui, text: impl Into<String>) -> Response {
    let p = pal(ui);
    ui.add(egui::Label::new(RichText::new(text.into()).color(p.link)).sense(Sense::click()))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn secondary(ui: &mut Ui, text: impl Into<String>) {
    let p = pal(ui);
    ui.label(RichText::new(text.into()).color(p.text_secondary));
}

pub fn primary_button(ui: &mut Ui, text: impl Into<String>) -> Response {
    let p = pal(ui);
    ui.add(
        egui::Button::new(RichText::new(text.into()).color(Color32::WHITE))
            .fill(p.primary)
            .stroke(Stroke::new(1.0, p.primary))
            .corner_radius(CornerRadius::same(4)),
    )
}

pub fn danger_button(ui: &mut Ui, text: impl Into<String>) -> Response {
    let p = pal(ui);
    ui.add(
        egui::Button::new(RichText::new(text.into()).color(Color32::WHITE))
            .fill(p.danger)
            .stroke(Stroke::new(1.0, p.danger))
            .corner_radius(CornerRadius::same(4)),
    )
}

/// Status icon + text (Finished / Running / Failed / Killed / Scheduled).
pub fn status_icon(ui: &mut Ui, status: &str) -> Response {
    let p = pal(ui);
    let (icon, color) = match status {
        "FINISHED" | "READY" | "OK" | "LOGGED_MODEL_READY" => ("✔", p.success),
        "RUNNING" | "PENDING" | "IN_PROGRESS" | "LOGGED_MODEL_PENDING" | "PENDING_REGISTRATION" => {
            ("⟳", p.primary)
        }
        "FAILED" | "ERROR" | "LOGGED_MODEL_UPLOAD_FAILED" | "FAILED_REGISTRATION" => {
            ("✖", p.danger)
        }
        "KILLED" => ("⊘", p.text_secondary),
        _ => ("◷", p.text_secondary),
    };
    ui.label(RichText::new(icon).color(color))
}

pub fn status_text(status: &str) -> &'static str {
    match status {
        "FINISHED" => "Finished",
        "RUNNING" => "Running",
        "FAILED" => "Failed",
        "KILLED" => "Killed",
        "SCHEDULED" => "Scheduled",
        "OK" => "OK",
        "ERROR" => "Error",
        "IN_PROGRESS" => "In progress",
        "LOGGED_MODEL_READY" | "READY" => "Ready",
        "LOGGED_MODEL_PENDING" | "PENDING" => "Pending",
        "LOGGED_MODEL_UPLOAD_FAILED" => "Upload failed",
        _ => "Unknown",
    }
}

/// Search box with a magnifier glyph. Returns true when Enter was pressed or it was cleared.
pub fn search_box(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> bool {
    let r = ui.add(
        egui::TextEdit::singleline(text)
            .hint_text(format!("🔍  {hint}"))
            .desired_width(width)
            .margin(Margin::symmetric(8, 5)),
    );
    (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
        || (r.changed() && text.is_empty())
}

/// "Section (N)" heading.
pub fn section(ui: &mut Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).strong().size(14.5));
    ui.add_space(2.0);
}

pub fn page_title(ui: &mut Ui, icon: &str, title: &str) {
    ui.horizontal(|ui| {
        let p = pal(ui);
        Frame::new()
            .fill(p.chip_bg)
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::symmetric(6, 3))
            .show(ui, |ui| ui.label(RichText::new(icon).size(15.0)));
        ui.label(RichText::new(title).size(22.0).strong());
    });
}

/// Breadcrumb trail. Returns the index of the clicked crumb.
pub fn breadcrumbs(ui: &mut Ui, items: &[&str]) -> Option<usize> {
    let mut clicked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (i, it) in items.iter().enumerate() {
            if link(ui, *it).clicked() {
                clicked = Some(i);
            }
            secondary(ui, "›");
        }
    });
    clicked
}

/// Label/value row used in "About this run" style panels.
pub fn about_row(ui: &mut Ui, label: &str, value: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let p = pal(ui);
        ui.allocate_ui_with_layout(
            egui::vec2(150.0, 20.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_width(150.0);
                ui.label(RichText::new(label).color(p.text_secondary));
            },
        );
        value(ui);
    });
}

pub fn copy_button(ui: &mut Ui, text: &str) {
    if ui.small_button("📋").on_hover_text("Copy").clicked() {
        ui.ctx().copy_text(text.to_string());
    }
}

pub fn empty_state(ui: &mut Ui, title: &str, body: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(40.0);
        ui.label(RichText::new("☰").size(36.0).color(pal(ui).text_secondary));
        ui.label(RichText::new(title).size(17.0).strong());
        secondary(ui, body);
        ui.add_space(40.0);
    });
}

pub fn spinner_row(ui: &mut Ui, what: &str) {
    ui.horizontal(|ui| {
        ui.spinner();
        secondary(ui, format!("Loading {what}…"));
    });
}

pub fn error_row(ui: &mut Ui, err: &str) {
    let p = pal(ui);
    ui.label(RichText::new(format!("⚠ {err}")).color(p.danger));
}

/// Pretty-print JSON-looking text; otherwise return it unchanged.
pub fn pretty_json(s: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(s) {
        Ok(v) => serde_json::to_string_pretty(&v).unwrap_or_else(|_| s.to_string()),
        Err(_) => s.to_string(),
    }
}

/// A read-only, selectable code/text block.
pub fn code_block(ui: &mut Ui, text: &str, max_height: f32) {
    let p = pal(ui);
    Frame::new()
        .fill(p.header_bg)
        .stroke(Stroke::new(1.0, p.divider))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            egui::ScrollArea::both()
                .max_height(max_height)
                .auto_shrink([false, true])
                .id_salt(text.len())
                .show(ui, |ui| {
                    let mut t = text;
                    ui.add(
                        egui::TextEdit::multiline(&mut t)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY)
                            .frame(Frame::NONE),
                    );
                });
        });
}

pub fn fmt_ts(ms: Option<i64>) -> String {
    ms.map(|m| {
        let s = ruflow_core::util::format_rfc3339_ms(m);
        // 2026-12-20T09:46:53.811Z -> 2026-12-20 09:46:53
        s.get(..19).map(|x| x.replace('T', " ")).unwrap_or(s)
    })
    .unwrap_or_else(|| "-".into())
}

pub fn fmt_value(v: f64) -> String {
    // Same rules as JavaScript's Number#toString, which is what the MLflow web
    // UI shows: shortest round-trip digits, scientific only for tiny/huge values.
    let a = v.abs();
    if v.is_nan() {
        "NaN".into()
    } else if v.is_infinite() {
        if v > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        }
    } else if a != 0.0 && !(1e-7..1e21).contains(&a) {
        format!("{v:e}")
    } else {
        format!("{v}")
    }
}

#[cfg(test)]
mod tests {
    use super::fmt_value;

    #[test]
    fn values_print_like_javascript() {
        assert_eq!(fmt_value(0.14285714285714285), "0.14285714285714285");
        assert_eq!(fmt_value(3.0), "3");
        assert_eq!(fmt_value(-0.5), "-0.5");
        assert_eq!(fmt_value(1e-9), "1e-9");
        assert_eq!(fmt_value(f64::NAN), "NaN");
        assert_eq!(fmt_value(f64::INFINITY), "Infinity");
    }
}
