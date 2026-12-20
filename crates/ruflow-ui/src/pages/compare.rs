//! Compare runs: plots (parallel coordinates, scatter, box) and side-by-side tables.

use crate::app::{App, Loadable, Route, RunTab};
use crate::pages::charts;
use crate::theme::run_color;
use crate::widgets::{self as w, pal};
use egui::{RichText, Ui};
use egui_extras::{Column, TableBuilder};
use egui_plot::{BoxElem, BoxPlot, BoxSpread, Plot};
use ruflow_core::entities::Run;
use ruflow_core::util;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum PlotKind {
    #[default]
    Parallel,
    Scatter,
    Box,
}

#[derive(Default)]
pub struct State {
    pub ids: Vec<String>,
    pub runs: Loadable<Vec<Run>>,
    pub diff_only: bool,
    pub plot: PlotKind,
    pub x: String,
    pub y: String,
    pub pc_cols: Vec<String>,
}

pub fn enter(app: &mut App, ids: &[String]) {
    if app.compare.ids != ids {
        app.compare = State {
            ids: ids.to_vec(),
            ..Default::default()
        };
    }
    let ids = ids.to_vec();
    app.compare.runs = Loadable::Loading;
    app.load(
        move |c| {
            ids.iter()
                .map(|id| c.tracking.get_run(id))
                .collect::<ruflow_core::Result<Vec<_>>>()
        },
        |app, r| {
            if let Loadable::Ready(runs) = &r {
                let (m, p) = keys(runs);
                let st = &mut app.compare;
                if st.pc_cols.is_empty() {
                    st.pc_cols = p
                        .iter()
                        .map(|k| format!("params.{k}"))
                        .take(4)
                        .chain(m.iter().map(|k| format!("metrics.{k}")).take(2))
                        .collect();
                }
                if st.x.is_empty() {
                    st.x = p
                        .iter()
                        .next()
                        .map(|k| format!("params.{k}"))
                        .or_else(|| m.iter().next().map(|k| format!("metrics.{k}")))
                        .unwrap_or_default();
                }
                if st.y.is_empty() {
                    st.y = m
                        .iter()
                        .next()
                        .map(|k| format!("metrics.{k}"))
                        .unwrap_or_default();
                }
            }
            app.compare.runs = r;
        },
    );
}

fn keys(runs: &[Run]) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut m = BTreeSet::new();
    let mut p = BTreeSet::new();
    for r in runs {
        m.extend(r.data.metrics.iter().map(|x| x.key.clone()));
        p.extend(r.data.params.iter().map(|x| x.key.clone()));
    }
    (m, p)
}

fn col_picker(ui: &mut Ui, id: &str, label: &str, value: &mut String, options: &[String]) {
    ui.label(label);
    egui::ComboBox::from_id_salt(id)
        .selected_text(value.as_str())
        .width(200.0)
        .show_ui(ui, |ui| {
            for o in options {
                ui.selectable_value(value, o.clone(), o);
            }
        });
}

pub fn ui(app: &mut App, ui: &mut Ui, exp: &str, _ids: &[String]) {
    if w::breadcrumbs(ui, &[&app.exp_name(exp), "Runs"]).is_some() {
        app.go(Route::Runs {
            exp: exp.to_string(),
        });
        return;
    }
    let Some(runs) = app.compare.runs.show(ui, "runs") else {
        return;
    };
    let runs = runs.clone();
    ui.label(
        RichText::new(format!("Comparing {} Runs from 1 Experiment", runs.len()))
            .size(22.0)
            .strong(),
    );
    ui.add_space(8.0);
    let (mkeys, pkeys) = keys(&runs);
    let options: Vec<String> = pkeys
        .iter()
        .map(|k| format!("params.{k}"))
        .chain(mkeys.iter().map(|k| format!("metrics.{k}")))
        .collect();
    let mut go = None;
    egui::ScrollArea::vertical()
        .id_salt("compare")
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for (k, label) in [
                    (PlotKind::Parallel, "Parallel Coordinates Plot"),
                    (PlotKind::Scatter, "Scatter Plot"),
                    (PlotKind::Box, "Box Plot"),
                ] {
                    ui.selectable_value(&mut app.compare.plot, k, label);
                }
            });
            w::boxed(ui, |ui| {
                ui.set_min_height(320.0);
                match app.compare.plot {
                    PlotKind::Parallel => {
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Axes:");
                            for o in &options {
                                let mut on = app.compare.pc_cols.contains(o);
                                if ui.checkbox(&mut on, o).changed() {
                                    if on {
                                        app.compare.pc_cols.push(o.clone());
                                    } else {
                                        app.compare.pc_cols.retain(|c| c != o);
                                    }
                                }
                            }
                        });
                        let cols = app.compare.pc_cols.clone();
                        ui.allocate_ui(egui::vec2(ui.available_width(), 320.0), |ui| {
                            charts::parallel_coordinates(ui, &runs, &cols, |r| {
                                run_color(&r.info.run_id)
                            })
                        });
                    }
                    PlotKind::Scatter => {
                        ui.horizontal(|ui| {
                            col_picker(ui, "sx", "X-axis:", &mut app.compare.x, &options);
                            col_picker(ui, "sy", "Y-axis:", &mut app.compare.y, &options);
                        });
                        let (x, y) = (app.compare.x.clone(), app.compare.y.clone());
                        ui.allocate_ui(egui::vec2(ui.available_width(), 300.0), |ui| {
                            charts::scatter(ui, &runs, &x, &y, |r| run_color(&r.info.run_id))
                        });
                    }
                    PlotKind::Box => {
                        ui.horizontal(|ui| {
                            col_picker(ui, "bx", "Group by:", &mut app.compare.x, &options);
                            col_picker(ui, "by", "Value:", &mut app.compare.y, &options);
                        });
                        box_plot(ui, &runs, &app.compare.x, &app.compare.y);
                    }
                }
            });
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                w::section(ui, "Run details");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.checkbox(&mut app.compare.diff_only, "Show diff only");
                });
            });
            let diff_only = app.compare.diff_only;
            let mut rows: Vec<(String, Vec<String>)> = vec![
                (
                    "Run ID:".into(),
                    runs.iter().map(|r| r.info.run_id.clone()).collect(),
                ),
                (
                    "Run Name:".into(),
                    runs.iter().map(|r| r.display_name().to_string()).collect(),
                ),
                (
                    "Start Time:".into(),
                    runs.iter().map(|r| w::fmt_ts(r.info.start_time)).collect(),
                ),
                (
                    "End Time:".into(),
                    runs.iter().map(|r| w::fmt_ts(r.info.end_time)).collect(),
                ),
                (
                    "Duration:".into(),
                    runs.iter()
                        .map(|r| match (r.info.start_time, r.info.end_time) {
                            (Some(s), Some(e)) => util::human_duration(e - s),
                            _ => "-".into(),
                        })
                        .collect(),
                ),
            ];
            if let Some(r) = table(ui, "details", &runs, &mut rows, false, true) {
                go = Some(r);
            }
            for (title, kind) in [("Parameters", "p"), ("Metrics", "m"), ("Tags", "t")] {
                let mut keyset: BTreeMap<String, Vec<String>> = BTreeMap::new();
                for (i, r) in runs.iter().enumerate() {
                    let kv: Vec<(String, String)> = match kind {
                        "p" => r
                            .data
                            .params
                            .iter()
                            .map(|p| (p.key.clone(), p.value.clone()))
                            .collect(),
                        "m" => r
                            .data
                            .metrics
                            .iter()
                            .map(|m| (m.key.clone(), w::fmt_value(m.value)))
                            .collect(),
                        _ => r
                            .data
                            .tags
                            .iter()
                            .filter(|t| !t.key.starts_with("mlflow."))
                            .map(|t| (t.key.clone(), t.value.clone()))
                            .collect(),
                    };
                    for (k, v) in kv {
                        keyset
                            .entry(k)
                            .or_insert_with(|| vec!["-".to_string(); runs.len()])[i] = v;
                    }
                }
                let mut rows: Vec<(String, Vec<String>)> = keyset
                    .into_iter()
                    .filter(|(_, vals)| !diff_only || vals.iter().any(|v| v != &vals[0]))
                    .collect();
                ui.add_space(12.0);
                w::section(ui, &format!("{title} ({})", rows.len()));
                if !rows.is_empty() {
                    table(ui, title, &runs, &mut rows, kind != "t", false);
                }
            }
        });
    if let Some(r) = go {
        app.go(r);
    }
}

/// Key column + one column per run. Highlights cells that differ across runs.
fn table(
    ui: &mut Ui,
    id: &str,
    runs: &[Run],
    rows: &mut [(String, Vec<String>)],
    highlight: bool,
    header_links: bool,
) -> Option<Route> {
    let p = pal(ui);
    let mut go = None;
    let mut tb = TableBuilder::new(ui)
        .id_salt(id)
        .vscroll(false)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::initial(180.0).resizable(true).clip(true));
    for _ in runs {
        tb = tb.column(Column::initial(170.0).resizable(true).clip(true));
    }
    tb.header(28.0, |mut h| {
        h.col(|_| {});
        for r in runs {
            h.col(|ui| {
                w::color_dot(ui, run_color(&r.info.run_id));
                if header_links {
                    if w::link(ui, r.display_name()).clicked() {
                        go = Some(Route::Run {
                            run: r.info.run_id.clone(),
                            tab: RunTab::Overview,
                        });
                    }
                } else {
                    ui.label(RichText::new(r.display_name()).strong());
                }
            });
        }
    })
    .body(|b| {
        b.rows(26.0, rows.len(), |mut row| {
            let (k, vals) = &rows[row.index()];
            let differs = highlight && vals.iter().any(|v| v != &vals[0]);
            row.col(|ui| {
                ui.label(RichText::new(k).strong());
            });
            for v in vals {
                row.col(|ui| {
                    let t = RichText::new(v);
                    ui.label(if differs {
                        t.color(p.primary_hover).strong()
                    } else {
                        t
                    })
                    .on_hover_text(v);
                });
            }
        });
    });
    go
}

fn box_plot(ui: &mut Ui, runs: &[Run], group: &str, value: &str) {
    let mut groups: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for r in runs {
        let g = match group.split_once('.') {
            Some(("params", k)) => r.param(k).map(String::from),
            Some(("metrics", k)) => r.metric(k).map(|m| w::fmt_value(m.value)),
            _ => None,
        };
        if let (Some(g), Some(v)) = (g, charts::numeric(r, value)) {
            groups.entry(g).or_default().push(v);
        }
    }
    let names: Vec<String> = groups.keys().cloned().collect();
    let boxes: Vec<BoxElem> = groups
        .values()
        .enumerate()
        .map(|(i, vals)| {
            let mut v = vals.clone();
            v.sort_by(|a, b| a.total_cmp(b));
            let q = |f: f64| v[((v.len() - 1) as f64 * f).round() as usize];
            BoxElem::new(
                i as f64,
                BoxSpread::new(v[0], q(0.25), q(0.5), q(0.75), v[v.len() - 1]),
            )
            .name(&names[i])
        })
        .collect();
    Plot::new(("box", group, value))
        .height(280.0)
        .x_axis_formatter(move |m, _| {
            names
                .get(m.value.round() as usize)
                .filter(|_| (m.value.fract()).abs() < 1e-6)
                .cloned()
                .unwrap_or_default()
        })
        .y_axis_label(value)
        .show(ui, |pui| pui.box_plot(BoxPlot::new(value, boxes)));
}
