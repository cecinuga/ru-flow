//! Chart widgets: metric line/bar charts, scatter and parallel-coordinates plots.

use crate::widgets::{self as w, pal};
use egui::{Color32, Pos2, RichText, Sense, Stroke, Ui, Vec2};
use egui_plot::{Bar, BarChart, Legend, Line, Plot, PlotPoints, Points};
use ruflow_core::entities::{Metric, MetricWithRunId, Run};
use std::collections::{BTreeMap, HashMap};

pub const CARD_W: f32 = 300.0;
pub const CARD_H: f32 = 300.0;

/// Lay out chart cards in a responsive grid.
pub fn grid(ui: &mut Ui, keys: &[String], mut cell: impl FnMut(&mut Ui, &String)) {
    let gap = 8.0;
    let avail = ui.available_width();
    let cols = ((avail + gap) / (CARD_W + gap)).floor().max(1.0) as usize;
    let cw = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
    for row in keys.chunks(cols) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for k in row {
                ui.allocate_ui_with_layout(
                    Vec2::new(cw, CARD_H),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        w::boxed(ui, |ui| {
                            ui.set_width(cw - 18.0);
                            ui.set_height(CARD_H - 18.0);
                            ui.label(RichText::new(format!("≡  {k}")).strong());
                            cell(ui, k);
                        });
                    },
                );
            }
        });
        ui.add_space(gap);
    }
}

fn legend(ui: &mut Ui, items: &[(String, Color32)]) {
    ui.horizontal_wrapped(|ui| {
        for (name, c) in items.iter().take(12) {
            let (r, _) = ui.allocate_exact_size(Vec2::new(14.0, 10.0), Sense::hover());
            ui.painter().line_segment(
                [
                    Pos2::new(r.left(), r.center().y),
                    Pos2::new(r.right(), r.center().y),
                ],
                Stroke::new(2.5, *c),
            );
            ui.label(RichText::new(name).small());
        }
        if items.len() > 12 {
            ui.label(RichText::new(format!("+{} more", items.len() - 12)).small());
        }
    });
}

/// One metric across runs: line chart over steps, or a bar chart when every run has one value.
pub fn metric_chart(
    ui: &mut Ui,
    key: &str,
    points: &[MetricWithRunId],
    names: &HashMap<String, (String, Color32)>,
    runs: &[&Run],
) {
    let mut series: BTreeMap<&str, Vec<[f64; 2]>> = BTreeMap::new();
    for p in points {
        if p.value.is_finite() {
            series
                .entry(p.run_id.as_str())
                .or_default()
                .push([p.step as f64, p.value]);
        }
    }
    let single = series
        .values()
        .all(|s| s.len() <= 1 && s.first().is_none_or(|p| p[0] == 0.0));
    let plot_h = (ui.available_height() - 48.0).max(120.0);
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
        Plot::new(("bar", key))
            .height(plot_h)
            .allow_scroll(false)
            .allow_zoom(false)
            .allow_drag(false)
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
            });
        legend(ui, &leg);
    } else {
        let mut leg = vec![];
        Plot::new(("line", key))
            .height(plot_h)
            .x_axis_label("Step")
            .allow_scroll(false)
            .show(ui, |pui| {
                for (run_id, pts) in &series {
                    let (name, c) = names
                        .get(*run_id)
                        .cloned()
                        .unwrap_or_else(|| (run_id.to_string(), Color32::GRAY));
                    let label = format!("{name} ({key})");
                    if pts.len() <= 25 {
                        pui.points(
                            Points::new(label.clone(), PlotPoints::from(pts.clone()))
                                .color(c)
                                .radius(2.5),
                        );
                    }
                    pui.line(
                        Line::new(label.clone(), PlotPoints::from(pts.clone()))
                            .color(c)
                            .width(1.8),
                    );
                    leg.push((label, c));
                }
            });
        legend(ui, &leg);
    }
}

/// Full history of one metric for one run (run page "Model metrics" tab).
pub fn history_chart(ui: &mut Ui, key: &str, hist: &[Metric], color: Color32, x_axis: XAxis) {
    let pts: Vec<[f64; 2]> = hist
        .iter()
        .filter(|m| m.value.is_finite())
        .map(|m| {
            let x = match x_axis {
                XAxis::Step => m.step as f64,
                XAxis::Time => {
                    (m.timestamp - hist.first().map(|f| f.timestamp).unwrap_or(0)) as f64 / 1000.0
                }
            };
            [x, m.value]
        })
        .collect();
    let plot_h = (ui.available_height() - 10.0).max(120.0);
    let single = pts.len() <= 1;
    Plot::new(("hist", key))
        .height(plot_h)
        .x_axis_label(match x_axis {
            XAxis::Step => "Step",
            XAxis::Time => "Relative time (s)",
        })
        .allow_scroll(false)
        .legend(Legend::default())
        .show(ui, |pui| {
            if single {
                if let Some(p) = pts.first() {
                    pui.bar_chart(BarChart::new(
                        key,
                        vec![Bar::new(0.0, p[1]).fill(color).width(0.6)],
                    ));
                }
            } else {
                if pts.len() <= 25 {
                    pui.points(
                        Points::new(key, PlotPoints::from(pts.clone()))
                            .color(color)
                            .radius(2.5),
                    );
                }
                pui.line(
                    Line::new(key, PlotPoints::from(pts))
                        .color(color)
                        .width(1.8),
                );
            }
        });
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
    Plot::new(("scatter", x, y))
        .height(ui.available_height().max(240.0))
        .x_axis_label(x)
        .y_axis_label(y)
        .show(ui, |pui| {
            for r in runs {
                if let (Some(a), Some(b)) = (numeric(r, x), numeric(r, y)) {
                    pui.points(
                        Points::new(r.display_name().to_string(), PlotPoints::from(vec![[a, b]]))
                            .color(color(r))
                            .radius(5.0),
                    );
                }
            }
        });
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
