//! Chart widgets: metric line/bar charts, scatter and parallel-coordinates plots.

use crate::prefs::CHARTS_PER_ROW_MAX;
use crate::widgets::{self as w, pal};
use egui::{Color32, CornerRadius, Pos2, RichText, Sense, Stroke, Ui, Vec2};
use egui_plot::{Bar, BarChart, Legend, Line, Plot, PlotPoint, PlotPoints, PlotUi, Points, VLine};
use ruflow_core::entities::{Metric, MetricWithRunId, Run};
use std::collections::{BTreeMap, HashMap};

pub const CARD_H: f32 = 300.0;
const CARD_MIN_W: f32 = 140.0;

/// "▦ 3 per row" dropdown. Returns true when the user picked a new value.
pub fn per_row_picker(ui: &mut Ui, per_row: &mut usize) -> bool {
    let before = *per_row;
    egui::ComboBox::from_id_salt("charts-per-row")
        .selected_text(format!("▦  {per_row} per row"))
        .show_ui(ui, |ui| {
            for n in 1..=CHARTS_PER_ROW_MAX {
                let label = if n == 1 {
                    "1 chart per row".to_string()
                } else {
                    format!("{n} charts per row")
                };
                ui.selectable_value(per_row, n, label);
            }
        })
        .response
        .on_hover_text("Charts per row");
    *per_row != before
}

/// What's being dragged: a chart card of one grid (cards can't be dropped
/// into a different grid, e.g. a system metric among the model metrics).
struct DraggedChart {
    grid: egui::Id,
    key: String,
}

/// A finished drag: put chart `key` right before chart `before` (`None`:
/// after the last chart of this grid).
pub struct ChartMove {
    pub key: String,
    pub before: Option<String>,
}

/// Lay out chart cards in a grid of `per_row` columns (default 3, see
/// `prefs`), each card stretching to share the available width.
///
/// Cards can be reordered by dragging their title bar. How drag-and-drop
/// works in immediate mode: there are no "drag start / drag over / drop"
/// callbacks. Each frame we just look at the state of the world:
/// * the title bar is a *drag source*: while it's dragged, egui stores a
///   payload (`DraggedChart`) in its context and paints the title at the
///   pointer;
/// * every frame, if a payload of ours exists, the card under the pointer is
///   the drop target: left half = drop before it, right half = after it.
///   We draw an insertion bar there and dim the card being moved;
/// * on the frame the mouse button is released, we take the payload and
///   return a [`ChartMove`]; the caller updates (and saves) the order.
pub fn grid(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    keys: &[String],
    per_row: usize,
    mut cell: impl FnMut(&mut Ui, &String),
) -> Option<ChartMove> {
    let grid_id = egui::Id::unique(("chart-grid", id_salt));
    let gap = 8.0;
    // leave room for the (floating) scroll bar so the last column isn't covered
    let avail = ui.available_width() - ui.spacing().scroll.bar_width;
    let cols = per_row.clamp(1, CHARTS_PER_ROW_MAX);
    let cw = ((avail - gap * (cols as f32 - 1.0)) / cols as f32).max(CARD_MIN_W);

    let dragged = egui::DragAndDrop::payload::<DraggedChart>(ui.ctx())
        .filter(|d| d.grid == grid_id)
        .map(|d| d.key.clone());
    let pointer = ui.ctx().pointer_interact_pos();
    // (card index, drop after it?) under the pointer, while dragging
    let mut target: Option<(usize, bool)> = None;
    let mut rects = Vec::with_capacity(keys.len());

    for (r, row) in keys.chunks(cols).enumerate() {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (c, k) in row.iter().enumerate() {
                let idx = r * cols + c;
                let card = ui.allocate_ui_with_layout(
                    Vec2::new(cw, CARD_H),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        w::boxed(ui, |ui| {
                            ui.set_width(cw - 18.0);
                            ui.set_height(CARD_H - 18.0);
                            let payload = DraggedChart {
                                grid: grid_id,
                                key: k.clone(),
                            };
                            ui.dnd_drag_source(grid_id.with(k), payload, |ui| {
                                ui.label(RichText::new(format!("≡  {k}")).strong())
                            })
                            .response
                            .on_hover_text("Drag to move this chart");
                            cell(ui, k);
                        });
                    },
                );
                let rect = card.response.rect;
                if let (Some(_), Some(p)) = (&dragged, pointer) {
                    // the card's slot, gaps included, so there's no dead zone
                    if rect.expand2(Vec2::new(gap / 2.0, gap / 2.0)).contains(p) {
                        target = Some((idx, p.x > rect.center().x));
                    }
                }
                rects.push(rect);
            }
        });
        ui.add_space(gap);
    }

    let dragged = dragged?;
    let p = pal(ui);
    let from = keys.iter().position(|k| *k == dragged);
    if let Some(i) = from {
        // dim the card being moved
        ui.painter().rect_filled(
            rects[i],
            CornerRadius::same(6),
            p.page_bg.gamma_multiply(0.6),
        );
    }
    if let Some((i, after)) = target {
        let r = rects[i];
        let x = if after {
            r.right() + gap / 2.0
        } else {
            r.left() - gap / 2.0
        };
        ui.painter().line_segment(
            [Pos2::new(x, r.top()), Pos2::new(x, r.bottom())],
            Stroke::new(3.0, p.primary),
        );
    }
    autoscroll_while_dragging(ui, pointer);

    if !ui.input(|i| i.pointer.any_released()) {
        return None;
    }
    egui::DragAndDrop::take_payload::<DraggedChart>(ui.ctx());
    let (i, after) = target?;
    let slot = if after { i + 1 } else { i };
    // Dropping a card right before or after itself changes nothing.
    if from.is_some_and(|f| slot == f || slot == f + 1) {
        return None;
    }
    Some(ChartMove {
        key: dragged,
        before: keys.get(slot).cloned(),
    })
}

/// While dragging near the top/bottom edge of the visible area, scroll the
/// surrounding `ScrollArea` so cards far away can be reached.
fn autoscroll_while_dragging(ui: &mut Ui, pointer: Option<Pos2>) {
    let Some(p) = pointer else {
        return;
    };
    let clip = ui.clip_rect();
    let edge = 48.0;
    let dy = if p.y < clip.top() + edge {
        clip.top() + edge - p.y
    } else if p.y > clip.bottom() - edge {
        clip.bottom() - edge - p.y
    } else {
        0.0
    };
    if dy != 0.0 {
        ui.scroll_with_delta(Vec2::new(0.0, dy * 0.3));
        ui.ctx().request_repaint();
    }
}

const LEGEND_MAX: usize = 12;
const LEGEND_ROW_GAP: f32 = 3.0;

fn legend(ui: &mut Ui, items: &[(String, Color32)]) {
    ui.scope(|ui| {
        // Compact rows: entries are small text, not 28 px tall buttons. (Set
        // before `horizontal_wrapped`, which sizes its rows when it starts.)
        ui.spacing_mut().interact_size.y = 0.0;
        ui.spacing_mut().item_spacing.y = LEGEND_ROW_GAP;
        ui.horizontal_wrapped(|ui| {
            for (name, c) in items.iter().take(LEGEND_MAX) {
                legend_entry(ui, name, *c);
            }
            if items.len() > LEGEND_MAX {
                ui.label(RichText::new(format!("+{} more", items.len() - LEGEND_MAX)).small());
            }
        });
    });
}

/// Height the legend will take at the current width, so the plot above it can
/// leave exactly that much room (immediate mode: we measure before drawing).
fn legend_height(ui: &Ui, items: &[(String, Color32)]) -> f32 {
    let width = ui.available_width();
    let gap = ui.spacing().item_spacing.x;
    let (mut rows, mut x, mut row_h) = (0usize, 0.0f32, 0.0f32);
    let entries = items.len().min(LEGEND_MAX) + usize::from(items.len() > LEGEND_MAX);
    for i in 0..entries {
        let size = match items.get(i).filter(|_| i < LEGEND_MAX) {
            Some((name, _)) => legend_galley(ui, name).size() + Vec2::new(18.0, 0.0),
            None => Vec2::new(60.0, 14.0),
        };
        row_h = row_h.max(size.y);
        if rows == 0 || x + size.x > width {
            rows += 1;
            x = 0.0;
        }
        x += size.x + gap;
    }
    rows as f32 * (row_h + LEGEND_ROW_GAP)
}

fn legend_galley(ui: &Ui, name: &str) -> std::sync::Arc<egui::Galley> {
    let swatch_and_gap = 18.0;
    let mut job = egui::text::LayoutJob::single_section(
        name.to_string(),
        egui::TextFormat::simple(egui::TextStyle::Small.resolve(ui.style()), pal(ui).text),
    );
    job.wrap = egui::text::TextWrapping {
        max_width: (ui.max_rect().width() - swatch_and_gap).max(40.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.painter().layout_job(job)
}

/// Color swatch + name, laid out as ONE fixed-size widget. With a swatch and
/// a separate label, the label could break mid-name at the end of a wrapped
/// row ("resnet50 (loss" / ")"); as one widget the whole entry moves down.
fn legend_entry(ui: &mut Ui, name: &str, color: Color32) {
    let p = pal(ui);
    let swatch = Vec2::new(14.0, 10.0);
    let gap = 4.0;
    let galley = legend_galley(ui, name);
    let size = Vec2::new(
        swatch.x + gap + galley.size().x,
        galley.size().y.max(swatch.y),
    );
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let y = rect.center().y;
        ui.painter().line_segment(
            [
                Pos2::new(rect.left(), y),
                Pos2::new(rect.left() + swatch.x, y),
            ],
            Stroke::new(2.5, color),
        );
        let text_pos = Pos2::new(rect.left() + swatch.x + gap, y - galley.size().y / 2.0);
        let elided = galley.elided;
        ui.painter().galley(text_pos, galley, p.text);
        if elided {
            resp.on_hover_text(name);
        }
    }
}

// ---------------------------------------------------------------------------
// hover: snap to the nearest data point and show it in a tooltip
// ---------------------------------------------------------------------------
//
// egui_plot 0.39 only draws a hover label if the plot has a `label_formatter`
// (none of ours had one, hence "hovering shows nothing"), and even then only
// when the pointer is within a few pixels of a line. MLflow's charts are
// friendlier: anywhere over the chart, the tooltip snaps to the closest point
// along x. We do the same, for every chart, with egui_plot's own hover off:
//
// 1. inside the plot closure, where the plot<->screen transform is known, find
//    the snapped point (`snap`) and mark it (`mark`): a dot plus a rule line;
// 2. return its index out of the closure;
// 3. after the plot is drawn, show the tooltip at the pointer (`tooltip`).

/// The points of one plotted line, for hover lookups (plot coordinates).
struct Series<'a> {
    color: Color32,
    pts: &'a [[f64; 2]],
}

/// Which point the pointer snapped to: `(series index, point index)`.
type Snap = (usize, usize);

/// For each series, take the point closest to the pointer along x (in screen
/// pixels, so zoom doesn't matter); among those, pick the one closest to the
/// pointer. `None` when the pointer isn't over the plot.
fn snap(pui: &PlotUi<'_>, series: &[Series<'_>]) -> Option<Snap> {
    let pointer = pui.response().hover_pos()?;
    let screen = |p: &[f64; 2]| pui.screen_from_plot(PlotPoint::new(p[0], p[1]));
    let mut best: Option<(f32, Snap)> = None;
    for (si, s) in series.iter().enumerate() {
        let nearest_x = s
            .pts
            .iter()
            .enumerate()
            .map(|(i, p)| ((screen(p).x - pointer.x).abs(), i))
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, i)) = nearest_x {
            let d = screen(&s.pts[i]).distance(pointer);
            if best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, (si, i)));
            }
        }
    }
    best.map(|(_, snap)| snap)
}

/// Highlight a snapped point: a vertical rule at its x and a dot on it.
fn mark(pui: &mut PlotUi<'_>, color: Color32, p: [f64; 2], rule: Color32) {
    pui.vline(VLine::new("", p[0]).color(rule).width(1.0));
    pui.points(
        Points::new("", PlotPoints::from(vec![p]))
            .color(color)
            .radius(4.5)
            .filled(true),
    );
}

fn rule_color(ui: &Ui) -> Color32 {
    pal(ui).text_secondary.gamma_multiply(0.6)
}

/// Show `rows` in a tooltip that follows the pointer, right away (no delay).
fn tooltip(resp: &egui::Response, rows: impl FnOnce(&mut Ui)) {
    egui::Tooltip::always_open(
        resp.ctx.clone(),
        resp.layer_id,
        resp.id,
        egui::PopupAnchor::Pointer,
    )
    .gap(12.0)
    .show(rows);
}

/// Tooltip header: color dot + title.
fn tooltip_title(ui: &mut Ui, color: Color32, title: &str) {
    ui.horizontal(|ui| {
        w::color_dot(ui, color);
        ui.label(RichText::new(title).strong());
    });
}

/// Tooltip body: aligned `label  value` rows.
fn tooltip_rows(ui: &mut Ui, rows: &[(&str, String)]) {
    egui::Grid::new("chart-tip")
        .num_columns(2)
        .spacing([12.0, 2.0])
        .show(ui, |ui| {
            for (k, v) in rows {
                w::secondary(ui, *k);
                ui.label(v);
                ui.end_row();
            }
        });
}

/// One run's line: plot points and the metric records they came from.
type RunSeries<'a> = (Vec<[f64; 2]>, Vec<&'a MetricWithRunId>);

/// One metric across runs: line chart over steps, or a bar chart when every run has one value.
pub fn metric_chart(
    ui: &mut Ui,
    key: &str,
    points: &[MetricWithRunId],
    names: &HashMap<String, (String, Color32)>,
    runs: &[&Run],
) {
    // per run: plot points + the metrics they came from (for the tooltip)
    let mut by_run: BTreeMap<&str, RunSeries> = BTreeMap::new();
    for p in points {
        if p.value.is_finite() {
            let e = by_run.entry(p.run_id.as_str()).or_default();
            e.0.push([p.step as f64, p.value]);
            e.1.push(p);
        }
    }
    let single = by_run
        .values()
        .all(|(s, _)| s.len() <= 1 && s.first().is_none_or(|p| p[0] == 0.0));
    let rule = rule_color(ui);
    if single {
        // bar chart of latest values, one bar per run (MLflow shows these horizontally)
        let mut bars = vec![];
        let mut labels = vec![];
        let mut leg = vec![];
        for r in runs.iter() {
            if let Some(m) = r.metric(key) {
                let (name, c) = names.get(&r.info.run_id).cloned().unwrap_or_default();
                let y = bars.len() as f64;
                bars.push(Bar::new(y, m.value).name(&name).fill(c).width(0.6));
                labels.push((y, m.value));
                leg.push((name, c));
            }
        }
        let n = bars.len().max(1) as f64;
        let count = bars.len();
        let plot_h = (ui.available_height() - legend_height(ui, &leg) - 6.0).max(120.0);
        let resp = Plot::new(("bar", key))
            .height(plot_h)
            .allow_scroll(false)
            .allow_zoom(false)
            .allow_drag(false)
            .show_x(false)
            .show_y(false)
            .y_axis_formatter(|_, _| String::new())
            .include_x(0.0)
            .include_y(-0.6)
            .include_y(n - 0.4)
            .show(ui, |pui| {
                pui.bar_chart(BarChart::new(key, bars).horizontal());
                for (y, v) in labels {
                    pui.text(
                        egui_plot::Text::new(
                            "",
                            egui_plot::PlotPoint::new(v, y),
                            format!("{v:.2}"),
                        )
                        .anchor(egui::Align2::RIGHT_CENTER),
                    );
                }
                // the bar under the pointer: bars sit at y = 0, 1, 2...
                let y = pui.pointer_coordinate()?.y.round();
                (y >= 0.0 && (y as usize) < count).then_some(y as usize)
            });
        if let Some(i) = resp.inner {
            let (name, c) = &leg[i];
            let v = runs
                .iter()
                .filter_map(|r| r.metric(key))
                .nth(i)
                .map(|m| m.value);
            tooltip(&resp.response, |ui| {
                tooltip_title(ui, *c, name);
                tooltip_rows(ui, &[(key, v.map(w::fmt_value).unwrap_or_default())]);
            });
        }
        legend(ui, &leg);
    } else {
        let runs_in_order: Vec<(&str, &RunSeries)> = by_run.iter().map(|(k, v)| (*k, v)).collect();
        let styled: Vec<(String, Color32)> = runs_in_order
            .iter()
            .map(|(run_id, _)| {
                names
                    .get(*run_id)
                    .cloned()
                    .unwrap_or_else(|| (run_id.to_string(), Color32::GRAY))
            })
            .collect();
        // Legend shows run names (the chart title already says which metric).
        let leg: Vec<(String, Color32)> = styled.clone();
        let plot_h = (ui.available_height() - legend_height(ui, &leg) - 6.0).max(120.0);
        let resp = Plot::new(("line", key))
            .height(plot_h)
            .x_axis_label("Step")
            .allow_scroll(false)
            .show_x(false)
            .show_y(false)
            .show(ui, |pui| {
                for ((_, (pts, _)), (name, c)) in runs_in_order.iter().zip(&styled) {
                    let label = format!("{name} ({key})");
                    if pts.len() <= 25 {
                        pui.points(
                            Points::new(label.clone(), PlotPoints::from(pts.clone()))
                                .color(*c)
                                .radius(2.5),
                        );
                    }
                    pui.line(
                        Line::new(label.clone(), PlotPoints::from(pts.clone()))
                            .color(*c)
                            .width(1.8),
                    );
                }
                let series: Vec<Series> = runs_in_order
                    .iter()
                    .zip(&styled)
                    .map(|((_, (pts, _)), (_, c))| Series { color: *c, pts })
                    .collect();
                let (si, i) = snap(pui, &series)?;
                mark(pui, series[si].color, series[si].pts[i], rule);
                Some((si, i))
            });
        if let Some((si, i)) = resp.inner {
            let m = runs_in_order[si].1 .1[i];
            let (name, c) = &styled[si];
            tooltip(&resp.response, |ui| {
                tooltip_title(ui, *c, name);
                tooltip_rows(
                    ui,
                    &[
                        ("Step", m.step.to_string()),
                        (key, w::fmt_value(m.value)),
                        ("Time", w::fmt_ts(Some(m.timestamp))),
                    ],
                );
            });
        }
        legend(ui, &leg);
    }
}

/// Full history of one metric for one run (run page "Model metrics" tab).
pub fn history_chart(ui: &mut Ui, key: &str, hist: &[Metric], color: Color32, x_axis: XAxis) {
    let t0 = hist.first().map(|f| f.timestamp).unwrap_or(0);
    let ms: Vec<&Metric> = hist.iter().filter(|m| m.value.is_finite()).collect();
    let pts: Vec<[f64; 2]> = ms
        .iter()
        .map(|m| {
            let x = match x_axis {
                XAxis::Step => m.step as f64,
                XAxis::Time => (m.timestamp - t0) as f64 / 1000.0,
            };
            [x, m.value]
        })
        .collect();
    let plot_h = (ui.available_height() - 10.0).max(120.0);
    let single = pts.len() <= 1;
    let rule = rule_color(ui);
    let resp = Plot::new(("hist", key))
        .height(plot_h)
        .x_axis_label(match x_axis {
            XAxis::Step => "Step",
            XAxis::Time => "Relative time (s)",
        })
        .allow_scroll(false)
        .show_x(false)
        .show_y(false)
        .legend(Legend::default())
        .show(ui, |pui| {
            if single {
                if let Some(p) = pts.first() {
                    pui.bar_chart(BarChart::new(
                        key,
                        vec![Bar::new(0.0, p[1]).fill(color).width(0.6)],
                    ));
                }
                return (pui.response().hovered() && !pts.is_empty()).then_some(0);
            }
            if pts.len() <= 25 {
                pui.points(
                    Points::new(key, PlotPoints::from(pts.clone()))
                        .color(color)
                        .radius(2.5),
                );
            }
            pui.line(
                Line::new(key, PlotPoints::from(pts.clone()))
                    .color(color)
                    .width(1.8),
            );
            let (_, i) = snap(pui, &[Series { color, pts: &pts }])?;
            mark(pui, color, pts[i], rule);
            Some(i)
        });
    if let Some(i) = resp.inner {
        let m = ms[i];
        let mut rows = vec![("Step", m.step.to_string()), (key, w::fmt_value(m.value))];
        if x_axis == XAxis::Time {
            rows.push(("Relative time", format!("{} s", w::fmt_value(pts[i][0]))));
        }
        rows.push(("Time", w::fmt_ts(Some(m.timestamp))));
        tooltip(&resp.response, |ui| tooltip_rows(ui, &rows));
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum XAxis {
    #[default]
    Step,
    Time,
}

/// Numeric value of `metrics.x` / `params.x` for a run (params parsed as numbers when possible).
pub fn numeric(r: &Run, col: &str) -> Option<f64> {
    let (kind, key) = col.split_once('.')?;
    match kind {
        "metrics" => r.metric(key).map(|m| m.value),
        "params" => r.param(key).and_then(|v| v.parse().ok()),
        _ => None,
    }
}

/// Scatter plot of two columns across runs.
pub fn scatter(ui: &mut Ui, runs: &[Run], x: &str, y: &str, color: impl Fn(&Run) -> Color32) {
    let dots: Vec<(&Run, [f64; 2])> = runs
        .iter()
        .filter_map(|r| Some((r, [numeric(r, x)?, numeric(r, y)?])))
        .collect();
    let rule = rule_color(ui);
    let resp = Plot::new(("scatter", x, y))
        .height(ui.available_height().max(240.0))
        .x_axis_label(x)
        .y_axis_label(y)
        .show_x(false)
        .show_y(false)
        .show(ui, |pui| {
            for (r, p) in &dots {
                pui.points(
                    Points::new(r.display_name().to_string(), PlotPoints::from(vec![*p]))
                        .color(color(r))
                        .radius(5.0),
                );
            }
            // nearest dot, only when the pointer is really on it (a scatter
            // has no "along x" reading like a line does)
            let pointer = pui.response().hover_pos()?;
            let (i, d) = dots
                .iter()
                .enumerate()
                .map(|(i, (_, p))| {
                    let s = pui.screen_from_plot(PlotPoint::new(p[0], p[1]));
                    (i, s.distance(pointer))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))?;
            (d <= 14.0).then(|| {
                mark(pui, color(dots[i].0), dots[i].1, rule);
                i
            })
        });
    if let Some(i) = resp.inner {
        let (r, p) = dots[i];
        tooltip(&resp.response, |ui| {
            tooltip_title(ui, color(r), r.display_name());
            tooltip_rows(ui, &[(x, w::fmt_value(p[0])), (y, w::fmt_value(p[1]))]);
        });
    }
}

/// Parallel coordinates: one vertical axis per column, one polyline per run.
pub fn parallel_coordinates(
    ui: &mut Ui,
    runs: &[Run],
    cols: &[String],
    color: impl Fn(&Run) -> Color32,
) {
    let p = pal(ui);
    let h = ui.available_height().clamp(260.0, 420.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::hover());
    if cols.len() < 2 {
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Select at least two parameters/metrics",
            egui::FontId::proportional(13.0),
            p.text_secondary,
        );
        return;
    }
    let painter = ui.painter_at(rect);
    let top = rect.top() + 28.0;
    let bottom = rect.bottom() - 22.0;
    let n = cols.len();
    let xs: Vec<f32> = (0..n)
        .map(|i| rect.left() + 50.0 + (rect.width() - 130.0) * i as f32 / (n - 1) as f32)
        .collect();
    // per-axis ranges (numeric) or category indices (strings)
    let mut ranges = vec![];
    for c in cols {
        let vals: Vec<f64> = runs.iter().filter_map(|r| numeric(r, c)).collect();
        if !vals.is_empty() {
            let (mn, mx) = vals
                .iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
                    (a.min(*v), b.max(*v))
                });
            ranges.push(Ok((mn, mx)));
        } else {
            let mut cats: Vec<String> = runs
                .iter()
                .filter_map(|r| {
                    r.param(c.split_once('.').map(|x| x.1).unwrap_or(c))
                        .map(String::from)
                })
                .collect();
            cats.sort();
            cats.dedup();
            ranges.push(Err(cats));
        }
    }
    let y_of = |i: usize, r: &Run| -> Option<f32> {
        let frac = match &ranges[i] {
            Ok((mn, mx)) => {
                let v = numeric(r, &cols[i])?;
                if mx > mn {
                    ((v - mn) / (mx - mn)) as f32
                } else {
                    0.5
                }
            }
            Err(cats) => {
                let v = r.param(cols[i].split_once('.').map(|x| x.1).unwrap_or(&cols[i]))?;
                let idx = cats.iter().position(|c| c == v)?;
                if cats.len() > 1 {
                    idx as f32 / (cats.len() - 1) as f32
                } else {
                    0.5
                }
            }
        };
        Some(bottom - frac * (bottom - top))
    };
    let hover = resp.hover_pos();
    let mut hit: Option<String> = None;
    for r in runs {
        let pts: Vec<Option<Pos2>> = (0..n)
            .map(|i| y_of(i, r).map(|y| Pos2::new(xs[i], y)))
            .collect();
        let c = color(r);
        for win in pts.windows(2) {
            if let [Some(a), Some(b)] = win {
                painter.line_segment([*a, *b], Stroke::new(2.0, c));
            }
        }
        if let Some(hp) = hover {
            if pts.iter().flatten().any(|q| q.distance(hp) < 6.0) {
                hit = Some(r.display_name().to_string());
            }
        }
    }
    if let Some(name) = hit {
        resp.on_hover_text_at_pointer(name);
    }
    for (i, c) in cols.iter().enumerate() {
        painter.line_segment(
            [Pos2::new(xs[i], top), Pos2::new(xs[i], bottom)],
            Stroke::new(1.0, p.border),
        );
        painter.text(
            Pos2::new(xs[i], rect.top() + 4.0),
            egui::Align2::CENTER_TOP,
            c,
            egui::FontId::proportional(12.0),
            p.text,
        );
        let (lo, hi) = match &ranges[i] {
            Ok((mn, mx)) => (w::fmt_value(*mn), w::fmt_value(*mx)),
            Err(cats) => (
                cats.first().cloned().unwrap_or_default(),
                cats.last().cloned().unwrap_or_default(),
            ),
        };
        painter.text(
            Pos2::new(xs[i] + 4.0, top),
            egui::Align2::LEFT_CENTER,
            hi,
            egui::FontId::proportional(11.0),
            p.text_secondary,
        );
        painter.text(
            Pos2::new(xs[i] + 4.0, bottom + 10.0),
            egui::Align2::LEFT_CENTER,
            lo,
            egui::FontId::proportional(11.0),
            p.text_secondary,
        );
    }
}
