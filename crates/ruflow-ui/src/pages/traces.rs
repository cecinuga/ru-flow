//! Traces: table of trace infos + trace detail (span tree, timeline, inputs/outputs).

use crate::app::{App, Loadable, Route, RunTab};
use crate::widgets::{self as w, pal};
use egui::{Color32, RichText, Sense, Ui, Vec2};
use egui_extras::{Column, TableBuilder};
use ruflow_core::entities::{SpanRecord, Trace, TraceInfo};
use ruflow_core::store::SearchTraces;
use ruflow_core::util;
use serde_json::Value;

#[derive(Default)]
pub struct State {
    pub exp: String,
    pub list: Loadable<Vec<TraceInfo>>,
    pub next_token: Option<String>,
    pub filter: String,
    pub selected: Option<String>,
    pub trace: Loadable<Trace>,
    pub span: Option<String>,
}

pub fn enter(app: &mut App, exp: &str) {
    if app.traces.exp != exp {
        app.traces = State {
            exp: exp.to_string(),
            ..Default::default()
        };
    }
    fetch(app);
}

/// Plain text searches trace names; anything else is a filter expression
/// (checked for syntax here, the server validates the keys).
fn quick(text: &str) -> Option<String> {
    w::quick_filter(text, "trace.name", |f| {
        ruflow_core::search::parse_raw(f).is_ok()
    })
}

fn fetch(app: &mut App) {
    let req = SearchTraces {
        experiment_ids: vec![app.traces.exp.clone()],
        filter: quick(&app.traces.filter).unwrap_or_else(|| app.traces.filter.trim().to_string()),
        max_results: Some(100),
        order_by: vec!["timestamp_ms DESC".into()],
        page_token: None,
    };
    if app.traces.list.is_idle() {
        app.traces.list = Loadable::Loading;
    }
    app.load(
        move |c| c.tracking.search_traces(&req),
        |app, r| match r {
            Loadable::Ready(page) => {
                app.traces.next_token = page.next_page_token;
                app.traces.list = Loadable::Ready(page.items);
            }
            Loadable::Failed(e) => app.traces.list = Loadable::Failed(e),
            _ => {}
        },
    );
    if let Some(id) = app.traces.selected.clone() {
        open_trace(app, &id);
    }
}

pub fn open_trace(app: &mut App, id: &str) {
    app.traces.selected = Some(id.to_string());
    app.traces.trace = Loadable::Loading;
    app.traces.span = None;
    let id = id.to_string();
    app.load(
        move |c| c.tracking.get_trace(&id),
        |app, r| app.traces.trace = r,
    );
}

fn tokens(t: &TraceInfo) -> Option<i64> {
    let u: Value = serde_json::from_str(t.trace_metadata.get("mlflow.trace.tokenUsage")?).ok()?;
    u.get("total_tokens").and_then(|v| v.as_i64())
}

fn preview(s: &Option<String>) -> String {
    let s = s.as_deref().unwrap_or("");
    let one = s.replace('\n', " ");
    if one.chars().count() > 80 {
        one.chars().take(80).collect::<String>() + "…"
    } else {
        one
    }
}

/// Trace table, shared by the experiment Traces page and the run Traces tab.
pub fn table(app: &mut App, ui: &mut Ui, list: &[TraceInfo], exp: &str) {
    let now = util::now_ms();
    let mut open: Option<String> = None;
    TableBuilder::new(ui)
        .id_salt("traces-tbl")
        .auto_shrink([false, false])
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::initial(150.0).resizable(true).clip(true))
        .column(Column::initial(240.0).resizable(true).clip(true))
        .column(Column::initial(240.0).resizable(true).clip(true))
        .column(Column::initial(120.0).resizable(true))
        .column(Column::initial(80.0).resizable(true))
        .column(Column::initial(80.0).resizable(true))
        .column(Column::initial(70.0).resizable(true))
        .column(Column::remainder().clip(true))
        .header(30.0, |mut h| {
            for t in [
                "Trace ID", "Request", "Response", "Time", "Duration", "State", "Tokens", "Tags",
            ] {
                h.col(|ui| {
                    ui.label(RichText::new(t).strong());
                });
            }
        })
        .body(|b| {
            b.rows(30.0, list.len(), |mut row| {
                let t = &list[row.index()];
                row.col(|ui| {
                    if w::link(ui, &t.trace_id).clicked() {
                        open = Some(t.trace_id.clone());
                    }
                });
                row.col(|ui| {
                    ui.label(preview(&t.request_preview))
                        .on_hover_text(t.request_preview.as_deref().unwrap_or(""));
                });
                row.col(|ui| {
                    ui.label(preview(&t.response_preview))
                        .on_hover_text(t.response_preview.as_deref().unwrap_or(""));
                });
                row.col(|ui| {
                    ui.label(
                        t.request_time_ms()
                            .map(|ms| util::time_ago(ms, now))
                            .unwrap_or_default(),
                    );
                });
                row.col(|ui| {
                    ui.label(
                        t.execution_ms()
                            .map(util::human_duration)
                            .unwrap_or_else(|| "-".into()),
                    );
                });
                row.col(|ui| {
                    w::status_icon(ui, &t.state);
                    ui.label(w::status_text(&t.state));
                });
                row.col(|ui| {
                    ui.label(
                        tokens(t)
                            .map(|n| n.to_string())
                            .unwrap_or_else(|| "-".into()),
                    );
                });
                row.col(|ui| {
                    for (k, v) in t
                        .tags
                        .iter()
                        .filter(|(k, _)| !k.starts_with("mlflow."))
                        .take(3)
                    {
                        w::kv_chip(ui, k, v);
                    }
                });
            });
        });
    if let Some(id) = open {
        if !matches!(app.route, Route::Traces { .. }) {
            app.traces.selected = Some(id.clone());
            app.go(Route::Traces {
                exp: exp.to_string(),
            });
        }
        open_trace(app, &id);
    }
}

pub fn ui(app: &mut App, ui: &mut Ui, exp: &str) {
    if w::breadcrumbs(ui, &["Experiments", &app.exp_name(exp)]) == Some(0) {
        app.current_exp = None;
        app.go(Route::Experiments);
        return;
    }
    w::page_title(ui, "🔀", "Traces");
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if w::search_box(
            ui,
            &mut app.traces.filter,
            "Search by name, or tags.key = 'value', trace.status = 'ERROR'",
            420.0,
        ) && (w::search_submitted(ui) || quick(&app.traces.filter).is_some())
        {
            app.reload();
        }
        if ui.button("⟳ Refresh").clicked() {
            fetch(app);
        }
        let n = app.traces.list.ready().map(|l| l.len()).unwrap_or(0);
        let sel: Option<String> = app.traces.selected.clone();
        if let Some(id) = sel {
            if ui.button("Delete trace").clicked() {
                let e = exp.to_string();
                app.traces.selected = None;
                app.mutate_reload("Trace deleted", move |c| {
                    c.tracking.delete_traces(&e, None, None, &[id])
                });
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            w::secondary(ui, format!("{n} traces"))
        });
    });
    ui.add_space(6.0);
    let Some(list) = app.traces.list.show(ui, "traces") else {
        return;
    };
    let list = list.clone();
    if list.is_empty() {
        w::empty_state(ui, "No traces recorded", "Instrument your code with @mlflow.trace or mlflow.<flavor>.autolog() to record traces.");
        return;
    }
    if app.traces.selected.is_some() {
        let w = ui.available_width() * 0.58;
        egui::Panel::right("trace-detail")
            .default_size(w)
            .resizable(true)
            .show(ui, |ui| detail(app, ui));
    }
    egui::CentralPanel::default()
        .frame(egui::Frame::new())
        .show(ui, |ui| table(app, ui, &list, exp));
}

struct SpanView {
    id: String,
    depth: usize,
    rec: SpanRecord,
    content: Value,
}

fn ordered_spans(t: &Trace) -> Vec<SpanView> {
    let mut out = vec![];
    fn walk(t: &Trace, parent: Option<&str>, depth: usize, out: &mut Vec<SpanView>) {
        let mut kids: Vec<&SpanRecord> = t
            .spans
            .iter()
            .filter(|s| s.parent_span_id.as_deref() == parent)
            .collect();
        kids.sort_by_key(|s| s.start_time_unix_nano);
        for s in kids {
            out.push(SpanView {
                id: s.span_id.clone(),
                depth,
                rec: s.clone(),
                content: serde_json::from_str(&s.content).unwrap_or(Value::Null),
            });
            walk(t, Some(&s.span_id), depth + 1, out);
        }
    }
    walk(t, None, 0, &mut out);
    // orphans (parent not in this trace)
    let known: std::collections::HashSet<String> = out.iter().map(|s| s.id.clone()).collect();
    for s in &t.spans {
        if !known.contains(&s.span_id) {
            out.push(SpanView {
                id: s.span_id.clone(),
                depth: 0,
                rec: s.clone(),
                content: serde_json::from_str(&s.content).unwrap_or(Value::Null),
            });
        }
    }
    out
}

fn attr(content: &Value, key: &str) -> Option<String> {
    let raw = content.get("attributes")?.get(key)?;
    let s = raw
        .as_str()
        .map(String::from)
        .unwrap_or_else(|| raw.to_string());
    Some(w::pretty_json(&s))
}

fn detail(app: &mut App, ui: &mut Ui) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(app.traces.selected.clone().unwrap_or_default())
                .strong()
                .size(15.0),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("✖").clicked() {
                app.traces.selected = None;
            }
        });
    });
    let Some(trace) = app.traces.trace.show(ui, "trace") else {
        return;
    };
    let trace = trace.clone();
    let info = &trace.trace_info;
    ui.horizontal_wrapped(|ui| {
        w::status_icon(ui, &info.state);
        ui.label(w::status_text(&info.state));
        w::secondary(ui, "·");
        ui.label(
            info.execution_ms()
                .map(util::human_duration)
                .unwrap_or_default(),
        );
        if let Some(run) = info.trace_metadata.get("mlflow.sourceRun") {
            w::secondary(ui, "· run");
            if w::link(ui, run).clicked() {
                let r = run.clone();
                app.go(Route::Run {
                    run: r,
                    tab: RunTab::Overview,
                });
            }
        }
    });
    ui.separator();
    let spans = ordered_spans(&trace);
    if spans.is_empty() {
        w::secondary(
            ui,
            "No spans recorded for this trace (spans may still be exporting). Refresh in a moment.",
        );
        return;
    }
    if app.traces.span.is_none() {
        app.traces.span = spans.first().map(|s| s.id.clone());
    }
    let t0 = spans
        .iter()
        .map(|s| s.rec.start_time_unix_nano)
        .min()
        .unwrap_or(0);
    let t1 = spans
        .iter()
        .filter_map(|s| s.rec.end_time_unix_nano)
        .max()
        .unwrap_or(t0 + 1)
        .max(t0 + 1);
    let total = (t1 - t0) as f32;
    ui.columns(2, |cols| {
        let ui = &mut cols[0];
        egui::ScrollArea::vertical()
            .id_salt("span-tree")
            .max_height(ui.available_height())
            .show(ui, |ui| {
                for s in &spans {
                    let sel = app.traces.span.as_deref() == Some(s.id.as_str());
                    ui.horizontal(|ui| {
                        ui.add_space(s.depth as f32 * 14.0);
                        let icon = match s.rec.span_type.as_str() {
                            "LLM" | "CHAT_MODEL" => "✨",
                            "TOOL" => "🔧",
                            "RETRIEVER" => "🔍",
                            "CHAIN" | "AGENT" => "⛓",
                            _ => "▪",
                        };
                        let color = if s.rec.status == "ERROR" {
                            p.danger
                        } else {
                            p.text
                        };
                        if ui
                            .selectable_label(
                                sel,
                                RichText::new(format!("{icon} {}", s.rec.name)).color(color),
                            )
                            .clicked()
                        {
                            app.traces.span = Some(s.id.clone());
                        }
                    });
                    // timeline bar
                    let (rect, _) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 6.0), Sense::hover());
                    let start = (s.rec.start_time_unix_nano - t0) as f32 / total;
                    let end = (s.rec.end_time_unix_nano.unwrap_or(t1) - t0) as f32 / total;
                    let x0 = rect.left() + rect.width() * start;
                    let x1 = (rect.left() + rect.width() * end).max(x0 + 2.0);
                    ui.painter().rect_filled(
                        egui::Rect::from_x_y_ranges(x0..=x1, rect.y_range()),
                        2.0,
                        if sel {
                            p.primary
                        } else {
                            p.primary.gamma_multiply(0.45)
                        },
                    );
                }
            });
        let ui = &mut cols[1];
        let Some(s) = spans
            .iter()
            .find(|s| Some(&s.id) == app.traces.span.as_ref())
        else {
            return;
        };
        egui::ScrollArea::vertical()
            .id_salt("span-detail")
            .show(ui, |ui| {
                ui.label(RichText::new(&s.rec.name).strong().size(15.0));
                ui.horizontal_wrapped(|ui| {
                    w::chip(ui, &s.rec.span_type);
                    w::chip(ui, &s.rec.status);
                    if let Some(e) = s.rec.end_time_unix_nano {
                        ui.label(util::human_duration(
                            (e - s.rec.start_time_unix_nano) / 1_000_000,
                        ));
                    }
                });
                ui.add_space(6.0);
                for (title, key) in [
                    ("Inputs", "mlflow.spanInputs"),
                    ("Outputs", "mlflow.spanOutputs"),
                ] {
                    w::section(ui, title);
                    match attr(&s.content, key) {
                        Some(v) => w::code_block(ui, &v, 220.0),
                        None => w::secondary(ui, "—"),
                    }
                }
                w::section(ui, "Attributes");
                if let Some(Value::Object(m)) = s.content.get("attributes") {
                    for (k, v) in m.iter().filter(|(k, _)| {
                        !matches!(
                            k.as_str(),
                            "mlflow.spanInputs" | "mlflow.spanOutputs" | "mlflow.traceRequestId"
                        )
                    }) {
                        w::about_row(ui, k, |ui| {
                            let s = v
                                .as_str()
                                .map(String::from)
                                .unwrap_or_else(|| v.to_string());
                            ui.label(s.trim_matches('"').to_string());
                        });
                    }
                }
                if let Some(Value::Array(evs)) = s.content.get("events") {
                    if !evs.is_empty() {
                        w::section(ui, &format!("Events ({})", evs.len()));
                        for e in evs {
                            let name = e.get("name").and_then(|n| n.as_str()).unwrap_or("event");
                            ui.collapsing(
                                RichText::new(name).color(if name == "exception" {
                                    p.danger
                                } else {
                                    p.text
                                }),
                                |ui| {
                                    w::code_block(
                                        ui,
                                        &serde_json::to_string_pretty(e).unwrap_or_default(),
                                        200.0,
                                    );
                                },
                            );
                        }
                    }
                }
                let _ = Color32::TRANSPARENT;
            });
    });
}
