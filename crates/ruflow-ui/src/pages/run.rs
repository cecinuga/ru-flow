//! Run page: Overview / Model metrics / System metrics / Traces / Artifacts.

use crate::app::{App, Dialog, Field, Loadable, Route, RunTab};
use crate::pages::artifacts::{self, Browser, Source};
use crate::pages::charts::{self, XAxis};
use crate::pages::traces;
use crate::theme::run_color;
use crate::widgets::{self as w, pal};
use egui::{RichText, Ui};
use egui_extras::{Column, TableBuilder};
use ruflow_core::entities::{LoggedModel, Metric, ModelVersion, Run, RunTag, TraceInfo};
use ruflow_core::store::{SearchRegistry, SearchTraces};
use ruflow_core::{tags, util};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct State {
    pub run_id: String,
    pub run: Loadable<Run>,
    pub registered: Vec<ModelVersion>,
    pub logged_models: Vec<LoggedModel>,
    pub parent_name: Option<String>,
    pub metric_filter: String,
    pub param_filter: String,
    pub histories: BTreeMap<String, Loadable<Vec<Metric>>>,
    pub x_axis: XAxis,
    pub chart_search: String,
    pub browser: Browser,
    pub traces: Loadable<Vec<TraceInfo>>,
}

fn browser(app: &mut App) -> &mut Browser {
    &mut app.run.browser
}

pub fn enter(app: &mut App, run_id: &str, tab: RunTab) {
    if app.run.run_id != run_id {
        app.run = State {
            run_id: run_id.to_string(),
            ..Default::default()
        };
    }
    let id = run_id.to_string();
    if app.run.run.is_idle() {
        app.run.run = Loadable::Loading;
    }
    app.load(
        move |c| {
            let run = c.tracking.get_run(&id)?;
            let registered = c
                .registry
                .search_model_versions(&SearchRegistry {
                    filter: format!("run_id = '{id}'"),
                    max_results: Some(100),
                    ..Default::default()
                })
                .map(|p| p.items)
                .unwrap_or_default();
            let logged = run
                .outputs
                .model_outputs
                .iter()
                .filter_map(|m| c.tracking.get_logged_model(&m.model_id).ok())
                .collect::<Vec<_>>();
            let parent = run
                .tag(tags::PARENT_RUN_ID)
                .and_then(|p| c.tracking.get_run(p).ok())
                .map(|p| p.display_name().to_string());
            Ok((run, registered, logged, parent))
        },
        |app, r| match r {
            Loadable::Ready((run, registered, logged, parent)) => {
                app.current_exp = Some(run.info.experiment_id.clone());
                let e = run.info.experiment_id.clone();
                app.ensure_experiment(&e);
                app.run.registered = registered;
                app.run.logged_models = logged;
                app.run.parent_name = parent;
                app.run.run = Loadable::Ready(run);
                let tab = match &app.route {
                    Route::Run { tab, .. } => *tab,
                    _ => RunTab::Overview,
                };
                after_load(app, tab);
            }
            Loadable::Failed(e) => app.run.run = Loadable::Failed(e),
            _ => {}
        },
    );
    if app.run.run.ready().is_some() {
        after_load(app, tab);
    }
}

fn after_load(app: &mut App, tab: RunTab) {
    match tab {
        RunTab::ModelMetrics | RunTab::SystemMetrics => load_histories(app),
        RunTab::Traces => load_traces(app),
        _ => {}
    }
}

fn load_histories(app: &mut App) {
    let Some(run) = app.run.run.ready() else {
        return;
    };
    let id = run.info.run_id.clone();
    let keys: Vec<String> = run
        .data
        .metrics
        .iter()
        .map(|m| m.key.clone())
        .filter(|k| !app.run.histories.contains_key(k))
        .collect();
    for key in keys {
        app.run.histories.insert(key.clone(), Loadable::Loading);
        let (id, k) = (id.clone(), key.clone());
        app.load(
            move |c| {
                let mut all = vec![];
                let mut token = None;
                loop {
                    let page =
                        c.tracking
                            .get_metric_history(&id, &k, Some(25_000), token.as_deref())?;
                    all.extend(page.items);
                    match page.next_page_token {
                        Some(t) if all.len() < 200_000 => token = Some(t),
                        _ => break,
                    }
                }
                all.sort_by_key(|m| (m.step, m.timestamp));
                Ok(all)
            },
            move |app, r| {
                app.run.histories.insert(key, r);
            },
        );
    }
}

fn load_traces(app: &mut App) {
    let Some(run) = app.run.run.ready() else {
        return;
    };
    let (exp, id) = (run.info.experiment_id.clone(), run.info.run_id.clone());
    app.run.traces = Loadable::Loading;
    app.load(
        move |c| {
            c.tracking
                .search_traces(&SearchTraces {
                    experiment_ids: vec![exp],
                    filter: format!("run_id = '{id}'"),
                    max_results: Some(100),
                    ..Default::default()
                })
                .map(|p| p.items)
        },
        |app, r| app.run.traces = r,
    );
}

pub fn ui(app: &mut App, ui: &mut Ui, run_id: &str, tab: RunTab) {
    let Some(run) = app.run.run.show(ui, "run") else {
        return;
    };
    let run = run.clone();
    let exp = run.info.experiment_id.clone();
    if w::breadcrumbs(ui, &[&app.exp_name(&exp), "Runs"]).is_some() {
        app.go(Route::Runs { exp });
        return;
    }
    ui.horizontal(|ui| {
        crate::widgets::color_dot(ui, run_color(run_id));
        ui.label(RichText::new(run.display_name()).size(22.0).strong());
        if run.info.lifecycle_stage == "deleted" {
            w::chip(ui, "Deleted");
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.menu_button("⋯", |ui| run_menu(app, ui, &run));
        });
    });
    // tabs
    ui.horizontal(|ui| {
        for (t, label) in [
            (RunTab::Overview, "Overview"),
            (RunTab::ModelMetrics, "Model metrics"),
            (RunTab::SystemMetrics, "System metrics"),
            (RunTab::Traces, "Traces"),
            (RunTab::Artifacts, "Artifacts"),
        ] {
            let sel = t == tab;
            let p = pal(ui);
            let r = ui.add(
                egui::Button::new(
                    RichText::new(label)
                        .color(if sel { p.text } else { p.text_secondary })
                        .strong(),
                )
                .frame(false),
            );
            if sel {
                let rect = r.rect;
                ui.painter().hline(
                    rect.x_range(),
                    rect.bottom() + 3.0,
                    egui::Stroke::new(2.0, p.primary),
                );
            }
            if r.clicked() && !sel {
                app.switch(Route::Run {
                    run: run_id.to_string(),
                    tab: t,
                });
            }
        }
    });
    ui.separator();
    match tab {
        RunTab::Overview => overview(app, ui, &run),
        RunTab::ModelMetrics => metrics_tab(app, ui, &run, false),
        RunTab::SystemMetrics => metrics_tab(app, ui, &run, true),
        RunTab::Traces => {
            if let Some(list) = app.run.traces.show(ui, "traces") {
                let list = list.clone();
                if list.is_empty() {
                    w::empty_state(ui, "No traces", "Traces generated inside this run (e.g. with @mlflow.trace) are linked here.");
                } else {
                    traces::table(app, ui, &list, &exp);
                }
            }
        }
        RunTab::Artifacts => {
            let uri = run.info.artifact_uri.clone().unwrap_or_default();
            artifacts::ui(app, ui, browser, Source::Run(run_id.to_string()), &uri);
        }
    }
}

fn run_menu(app: &mut App, ui: &mut Ui, run: &Run) {
    let id = run.info.run_id.clone();
    if ui.button("Rename").clicked() {
        let id = id.clone();
        app.dialog = Some(Dialog::form(
            "Rename run",
            vec![Field::new("New run name", run.display_name())],
            "Save",
            move |app, v| {
                let name = v[0].clone();
                app.mutate_reload("Run renamed", move |c| {
                    c.tracking.update_run_info(&id, None, None, Some(&name))
                });
            },
        ));
    }
    if run.info.lifecycle_stage == "deleted" {
        if ui.button("Restore").clicked() {
            let id = id.clone();
            app.mutate_reload("Run restored", move |c| c.tracking.restore_run(&id));
        }
    } else if ui.button("Delete").clicked() {
        let id = id.clone();
        let exp = run.info.experiment_id.clone();
        app.dialog = Some(Dialog::confirm(
            "Delete run",
            "Delete this run? You can restore it from the deleted runs view.",
            "Delete",
            move |app| {
                app.mutate(
                    "Run deleted",
                    move |c| c.tracking.delete_run(&id),
                    move |app, _| {
                        app.runs.runs = Loadable::Idle;
                        app.go(Route::Runs { exp })
                    },
                );
            },
        ));
    }
    if !run.outputs.model_outputs.is_empty() && ui.button("Register model").clicked() {
        let m = app
            .run
            .logged_models
            .first()
            .map(|m| (m.info.model_id.clone(), m.info.name.clone()));
        if let Some((model_id, name)) = m {
            let run_id = id.clone();
            app.dialog = Some(Dialog::form(
                "Register model",
                vec![Field::new("Model name", name).hint("Existing or new registered model name")],
                "Register",
                move |app, v| {
                    let name = v[0].clone();
                    app.mutate(
                        format!("Registered model '{name}'"),
                        move |c| {
                            if c.registry.get_registered_model(&name).is_err() {
                                c.registry.create_registered_model(&name, &[], None)?;
                            }
                            c.registry.create_model_version(
                                &ruflow_core::store::CreateModelVersion {
                                    name: name.clone(),
                                    source: format!("models:/{model_id}"),
                                    run_id: Some(run_id),
                                    model_id: Some(model_id),
                                    ..Default::default()
                                },
                            )
                        },
                        |app, mv| {
                            app.go(Route::ModelVersion {
                                name: mv.name,
                                version: mv.version,
                            })
                        },
                    );
                },
            ));
        }
    }
}

fn overview(app: &mut App, ui: &mut Ui, run: &Run) {
    let p = pal(ui);
    let mut go: Option<Route> = None;
    egui::ScrollArea::vertical()
        .id_salt("run-overview")
        .show(ui, |ui| {
            ui.columns(2, |cols| {
                // ---------------- left column ----------------
                let ui = &mut cols[0];
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Description").strong().size(14.5));
                    if ui
                        .small_button("✏")
                        .on_hover_text("Edit description")
                        .clicked()
                    {
                        let id = run.info.run_id.clone();
                        let cur = run.tag(tags::NOTE).unwrap_or("").to_string();
                        app.dialog = Some(Dialog::form(
                            "Edit description",
                            vec![Field::new("Description", cur)
                                .multiline()
                                .hint("Markdown supported")],
                            "Save",
                            move |app, v| {
                                let text = v[0].clone();
                                app.mutate_reload("Description saved", move |c| {
                                    c.tracking.set_tag(&id, &RunTag::new(tags::NOTE, text))
                                });
                            },
                        ));
                    }
                });
                crate::markdown::show_or(
                    ui,
                    ("run-note", &run.info.run_id),
                    run.tag(tags::NOTE),
                    "No description",
                );
                ui.add_space(14.0);
                w::section(ui, &format!("Metrics ({})", run.data.metrics.len()));
                w::boxed(ui, |ui| {
                    w::search_box(
                        ui,
                        &mut app.run.metric_filter,
                        "Search metrics",
                        ui.available_width(),
                    );
                    let q = app.run.metric_filter.to_lowercase();
                    let rows: Vec<_> = run
                        .data
                        .metrics
                        .iter()
                        .filter(|m| m.key.to_lowercase().contains(&q))
                        .collect();
                    TableBuilder::new(ui)
                        .id_salt("metrics-tbl")
                        .column(Column::remainder().at_least(140.0).clip(true))
                        .column(Column::remainder().clip(true))
                        .max_scroll_height(240.0)
                        .header(28.0, |mut h| {
                            h.col(|ui| {
                                ui.label(RichText::new("Metric").strong());
                            });
                            h.col(|ui| {
                                ui.label(RichText::new("Value").strong());
                            });
                        })
                        .body(|b| {
                            b.rows(28.0, rows.len(), |mut row| {
                                let m = rows[row.index()];
                                row.col(|ui| {
                                    if w::link(ui, &m.key).clicked() {
                                        app.run.chart_search = m.key.clone();
                                        let tab = if m.key.starts_with("system/") {
                                            RunTab::SystemMetrics
                                        } else {
                                            RunTab::ModelMetrics
                                        };
                                        go = Some(Route::Run {
                                            run: run.info.run_id.clone(),
                                            tab,
                                        });
                                    }
                                });
                                row.col(|ui| {
                                    ui.label(w::fmt_value(m.value));
                                });
                            });
                        });
                });
                ui.add_space(14.0);
                w::section(ui, &format!("Parameters ({})", run.data.params.len()));
                w::boxed(ui, |ui| {
                    w::search_box(
                        ui,
                        &mut app.run.param_filter,
                        "Search parameters",
                        ui.available_width(),
                    );
                    let q = app.run.param_filter.to_lowercase();
                    let rows: Vec<_> = run
                        .data
                        .params
                        .iter()
                        .filter(|m| {
                            m.key.to_lowercase().contains(&q) || m.value.to_lowercase().contains(&q)
                        })
                        .collect();
                    TableBuilder::new(ui)
                        .id_salt("params-tbl")
                        .column(Column::remainder().at_least(140.0).clip(true))
                        .column(Column::remainder().clip(true))
                        .max_scroll_height(240.0)
                        .header(28.0, |mut h| {
                            h.col(|ui| {
                                ui.label(RichText::new("Parameter").strong());
                            });
                            h.col(|ui| {
                                ui.label(RichText::new("Value").strong());
                            });
                        })
                        .body(|b| {
                            b.rows(28.0, rows.len(), |mut row| {
                                let m = rows[row.index()];
                                row.col(|ui| {
                                    ui.label(&m.key);
                                });
                                row.col(|ui| {
                                    ui.label(&m.value).on_hover_text(&m.value);
                                });
                            });
                        });
                });

                // ---------------- right column ----------------
                let ui = &mut cols[1];
                ui.label(RichText::new("About this run").strong().size(14.5));
                ui.add_space(4.0);
                let i = &run.info;
                w::about_row(ui, "Created at", |ui| {
                    ui.label(w::fmt_ts(i.start_time));
                });
                w::about_row(ui, "Created by", |ui| {
                    ui.label(
                        RichText::new(i.user_id.clone().unwrap_or_else(|| "-".into()))
                            .color(p.link),
                    );
                });
                w::about_row(ui, "Experiment ID", |ui| {
                    if w::link(ui, &i.experiment_id).clicked() {
                        go = Some(Route::Runs {
                            exp: i.experiment_id.clone(),
                        });
                    }
                    w::copy_button(ui, &i.experiment_id);
                });
                w::about_row(ui, "Status", |ui| {
                    w::status_icon(ui, &i.status);
                    ui.label(w::status_text(&i.status));
                });
                w::about_row(ui, "Run ID", |ui| {
                    ui.label(&i.run_id);
                    w::copy_button(ui, &i.run_id);
                });
                w::about_row(ui, "Duration", |ui| {
                    let d = match (i.start_time, i.end_time) {
                        (Some(s), Some(e)) => util::human_duration(e - s),
                        (Some(s), None) => util::human_duration(util::now_ms() - s),
                        _ => "-".into(),
                    };
                    ui.label(d);
                });
                if let Some(parent) = run.tag(tags::PARENT_RUN_ID) {
                    w::about_row(ui, "Parent run", |ui| {
                        let name = app
                            .run
                            .parent_name
                            .clone()
                            .unwrap_or_else(|| parent.to_string());
                        if w::link(ui, name).clicked() {
                            go = Some(Route::Run {
                                run: parent.to_string(),
                                tab: RunTab::Overview,
                            });
                        }
                    });
                }
                w::about_row(ui, "Source", |ui| {
                    let s = run.tag(tags::SOURCE_NAME).unwrap_or("-");
                    ui.label(format!("🗋 {}", s.rsplit(['/', '\\']).next().unwrap_or(s)))
                        .on_hover_text(s);
                });
                if let Some(commit) = run.tag(tags::SOURCE_GIT_COMMIT) {
                    w::about_row(ui, "Git commit", |ui| {
                        ui.monospace(commit.get(..8).unwrap_or(commit))
                            .on_hover_text(commit);
                    });
                }
                w::about_row(ui, "Logged models", |ui| {
                    if app.run.logged_models.is_empty() {
                        ui.label("—");
                    }
                    for m in &app.run.logged_models {
                        if w::link(ui, format!("⛭ {}", m.info.name)).clicked() {
                            go = Some(Route::LoggedModel {
                                id: m.info.model_id.clone(),
                            });
                        }
                    }
                });
                w::about_row(ui, "Registered prompts", |ui| {
                    ui.label("—");
                });
                ui.separator();
                ui.label(RichText::new("Datasets").strong().size(14.5));
                if run.inputs.dataset_inputs.is_empty() {
                    w::secondary(ui, "—");
                }
                for d in &run.inputs.dataset_inputs {
                    ui.horizontal(|ui| {
                        ui.label(format!("▦ {} ({})", d.dataset.name, d.dataset.digest))
                            .on_hover_text(format!(
                                "source: {}\nsource type: {}\nschema: {}",
                                d.dataset.source,
                                d.dataset.source_type,
                                d.dataset.schema.as_deref().unwrap_or("-")
                            ));
                        if let Some(c) = d.context() {
                            w::chip(ui, c);
                        }
                    });
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Tags").strong().size(14.5));
                    if ui.small_button("+").on_hover_text("Add tag").clicked() {
                        let id = run.info.run_id.clone();
                        app.dialog = Some(Dialog::form(
                            "Add tag",
                            vec![Field::new("Key", ""), Field::new("Value", "")],
                            "Add",
                            move |app, v| {
                                let (k, val) = (v[0].clone(), v[1].clone());
                                app.mutate_reload("Tag saved", move |c| {
                                    c.tracking.set_tag(&id, &RunTag::new(k, val))
                                });
                            },
                        ));
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    let user_tags: Vec<_> = run
                        .data
                        .tags
                        .iter()
                        .filter(|t| !t.key.starts_with("mlflow."))
                        .collect();
                    if user_tags.is_empty() {
                        w::secondary(ui, "—");
                    }
                    for t in user_tags {
                        let r = w::kv_chip(ui, &t.key, &t.value);
                        r.context_menu(|ui| {
                            if ui.button("Remove tag").clicked() {
                                let (id, k) = (run.info.run_id.clone(), t.key.clone());
                                app.mutate_reload("Tag removed", move |c| {
                                    c.tracking.delete_tag(&id, &k)
                                });
                                ui.close();
                            }
                        });
                    }
                });
                ui.separator();
                ui.label(RichText::new("Registered models").strong().size(14.5));
                if app.run.registered.is_empty() {
                    w::secondary(ui, "—");
                }
                for mv in &app.run.registered {
                    ui.horizontal(|ui| {
                        if w::link(ui, format!("🗄 {}", mv.name)).clicked() {
                            go = Some(Route::ModelVersion {
                                name: mv.name.clone(),
                                version: mv.version.clone(),
                            });
                        }
                        w::chip(ui, format!("v{}", mv.version));
                    });
                }
            });
        });
    if let Some(r) = go {
        app.go(r);
    }
}

fn metrics_tab(app: &mut App, ui: &mut Ui, run: &Run, system: bool) {
    let color = run_color(&run.info.run_id);
    ui.horizontal(|ui| {
        w::search_box(ui, &mut app.run.chart_search, "Search metric charts", 320.0);
        ui.label("X-axis:");
        ui.selectable_value(&mut app.run.x_axis, XAxis::Step, "Step");
        ui.selectable_value(&mut app.run.x_axis, XAxis::Time, "Time");
        ui.add_space(8.0);
        app.charts_per_row_picker(ui);
        app.chart_order_reset(ui, &run.info.experiment_id);
    });
    ui.add_space(6.0);
    let q = app.run.chart_search.to_lowercase();
    let mut keys: Vec<String> = run
        .data
        .metrics
        .iter()
        .map(|m| m.key.clone())
        .filter(|k| k.starts_with("system/") == system && k.to_lowercase().contains(&q))
        .collect();
    let exp = run.info.experiment_id.clone();
    app.order_charts(&exp, &mut keys);
    if keys.is_empty() {
        w::empty_state(
            ui,
            "No charts in this section",
            if system {
                "System metrics (system/cpu_utilization_percentage, ...) appear when logged."
            } else {
                "Log metrics with mlflow.log_metric to see charts here."
            },
        );
        return;
    }
    let x_axis = app.run.x_axis;
    let per_row = app.prefs.charts_per_row;
    let moved = egui::ScrollArea::vertical()
        .id_salt("run-charts")
        .show(ui, |ui| {
            let grid_id = ("run-charts", system);
            charts::grid(ui, grid_id, &keys, per_row, |ui, key| {
                match app.run.histories.get(key) {
                    Some(Loadable::Ready(h)) => charts::history_chart(ui, key, h, color, x_axis),
                    Some(Loadable::Failed(e)) => w::error_row(ui, e),
                    _ => {
                        ui.spinner();
                    }
                }
            })
        })
        .inner;
    app.apply_chart_move(&exp, &keys, moved);
}
