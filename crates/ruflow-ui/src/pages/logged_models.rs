//! MLflow 3 logged models: experiment "Models" tab and the model detail page.

use crate::app::{App, Loadable, Route, RunTab};
use crate::pages::artifacts::{self, Browser, Source};
use crate::widgets::{self as w};
use egui::{RichText, Ui};
use egui_extras::{Column, TableBuilder};
use ruflow_core::entities::LoggedModel;
use ruflow_core::store::SearchLoggedModels;
use ruflow_core::util;
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Overview,
    Artifacts,
}

#[derive(Default)]
pub struct State {
    pub exp: String,
    pub list: Loadable<Vec<LoggedModel>>,
    pub filter: String,
    pub detail_id: String,
    pub detail: Loadable<LoggedModel>,
    pub tab: Tab,
    pub browser: Browser,
}

fn browser(app: &mut App) -> &mut Browser {
    &mut app.lm.browser
}

/// Plain text searches model names; anything else is a filter expression.
fn quick(text: &str) -> Option<String> {
    w::quick_filter(text, "name", |f| {
        ruflow_core::search::parse_logged_model_filter(f).is_ok()
    })
}

fn filter_expr_ready(text: &str) -> bool {
    quick(text).is_some()
}

/// The filter to send; an incomplete expression goes as typed (on Enter) so
/// the user sees the server's error message.
fn filter_expr(text: &str) -> String {
    quick(text).unwrap_or_else(|| text.trim().to_string())
}

pub fn enter_list(app: &mut App, exp: &str) {
    if app.lm.exp != exp {
        app.lm.exp = exp.to_string();
        app.lm.list = Loadable::Loading;
    }
    let (e, f) = (exp.to_string(), filter_expr(&app.lm.filter));
    app.load(
        move |c| {
            c.tracking
                .search_logged_models(&SearchLoggedModels {
                    experiment_ids: vec![e],
                    filter: f,
                    max_results: Some(1000),
                    ..Default::default()
                })
                .map(|p| p.items)
        },
        |app, r| app.lm.list = r,
    );
}

pub fn enter_detail(app: &mut App, id: &str) {
    if app.lm.detail_id != id {
        app.lm.detail_id = id.to_string();
        app.lm.detail = Loadable::Loading;
        app.lm.tab = Tab::Overview;
    }
    let id = id.to_string();
    app.load(
        move |c| c.tracking.get_logged_model(&id),
        |app, r| {
            if let Loadable::Ready(m) = &r {
                app.current_exp = Some(m.info.experiment_id.clone());
                let e = m.info.experiment_id.clone();
                app.ensure_experiment(&e);
            }
            app.lm.detail = r;
        },
    );
}

pub fn list_ui(app: &mut App, ui: &mut Ui, exp: &str) {
    if w::breadcrumbs(ui, &["Experiments", &app.exp_name(exp)]) == Some(0) {
        app.current_exp = None;
        app.go(Route::Experiments);
        return;
    }
    w::page_title(ui, "⛭", "Models");
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if w::search_box(
            ui,
            &mut app.lm.filter,
            "Search by name, or metrics.accuracy > 0.9 AND params.alpha = '0.5'",
            380.0,
        ) && (w::search_submitted(ui) || filter_expr_ready(&app.lm.filter))
        {
            app.reload();
        }
    });
    ui.add_space(6.0);
    let Some(list) = app.lm.list.show(ui, "models") else {
        return;
    };
    let list = list.clone();
    if list.is_empty() {
        w::empty_state(
            ui,
            "No models logged",
            "Models logged with mlflow.<flavor>.log_model(...) in this experiment appear here.",
        );
        return;
    }
    let metric_keys: BTreeSet<String> = list
        .iter()
        .flat_map(|m| m.data.metrics.iter().map(|x| x.key.clone()))
        .collect();
    let metric_keys: Vec<String> = metric_keys.into_iter().take(6).collect();
    let now = util::now_ms();
    let mut go = None;
    let mut tb = TableBuilder::new(ui)
        .auto_shrink([false, false])
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::initial(200.0).resizable(true).clip(true))
        .column(Column::initial(90.0).resizable(true))
        .column(Column::initial(130.0).resizable(true))
        .column(Column::initial(180.0).resizable(true).clip(true))
        .column(Column::initial(120.0).resizable(true).clip(true));
    for _ in &metric_keys {
        tb = tb.column(Column::initial(100.0).resizable(true).clip(true));
    }
    tb.column(Column::remainder())
        .header(30.0, |mut h| {
            for t in ["Model", "Status", "Created", "Source run", "Model type"] {
                h.col(|ui| {
                    ui.label(RichText::new(t).strong());
                });
            }
            for k in &metric_keys {
                h.col(|ui| {
                    ui.label(RichText::new(k).strong());
                });
            }
            h.col(|_| {});
        })
        .body(|b| {
            b.rows(30.0, list.len(), |mut row| {
                let m = &list[row.index()];
                row.col(|ui| {
                    if w::link(ui, format!("⛭ {}", m.info.name))
                        .on_hover_text(&m.info.model_id)
                        .clicked()
                    {
                        go = Some(Route::LoggedModel {
                            id: m.info.model_id.clone(),
                        });
                    }
                });
                row.col(|ui| {
                    w::status_icon(ui, &m.info.status);
                    ui.label(w::status_text(&m.info.status));
                });
                row.col(|ui| {
                    ui.label(util::time_ago(m.info.creation_timestamp_ms, now));
                });
                row.col(|ui| match &m.info.source_run_id {
                    Some(r) => {
                        if w::link(ui, r).clicked() {
                            go = Some(Route::Run {
                                run: r.clone(),
                                tab: RunTab::Overview,
                            });
                        }
                    }
                    None => {
                        ui.label("-");
                    }
                });
                row.col(|ui| {
                    ui.label(m.info.model_type.as_deref().unwrap_or("-"));
                });
                for k in &metric_keys {
                    row.col(|ui| {
                        ui.label(
                            m.data
                                .metrics
                                .iter()
                                .find(|x| &x.key == k)
                                .map(|x| w::fmt_value(x.value))
                                .unwrap_or_else(|| "-".into()),
                        );
                    });
                }
                row.col(|_| {});
            });
        });
    if let Some(r) = go {
        app.go(r);
    }
}

pub fn detail_ui(app: &mut App, ui: &mut Ui, id: &str) {
    let Some(m) = app.lm.detail.show(ui, "model") else {
        return;
    };
    let m = m.clone();
    let exp = m.info.experiment_id.clone();
    if w::breadcrumbs(ui, &[&app.exp_name(&exp), "Models"]).is_some() {
        app.go(Route::LoggedModels { exp });
        return;
    }
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("⛭ {}", m.info.name))
                .size(22.0)
                .strong(),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.menu_button("⋯", |ui| {
                if ui.button("Delete model").clicked() {
                    let (id, e) = (id.to_string(), exp.clone());
                    app.mutate(
                        "Model deleted",
                        move |c| c.tracking.delete_logged_model(&id),
                        move |app, _| app.go(Route::LoggedModels { exp: e }),
                    );
                }
            });
        });
    });
    ui.horizontal(|ui| {
        ui.selectable_value(&mut app.lm.tab, Tab::Overview, "Overview");
        ui.selectable_value(&mut app.lm.tab, Tab::Artifacts, "Artifacts");
    });
    ui.separator();
    let mut go = None;
    match app.lm.tab {
        Tab::Overview => {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.columns(2, |cols| {
                    let ui = &mut cols[1];
                    ui.label(RichText::new("About this model").strong().size(14.5));
                    w::about_row(ui, "Model ID", |ui| {
                        ui.label(&m.info.model_id);
                        w::copy_button(ui, &m.info.model_id);
                    });
                    w::about_row(ui, "Created at", |ui| {
                        ui.label(w::fmt_ts(Some(m.info.creation_timestamp_ms)));
                    });
                    w::about_row(ui, "Status", |ui| {
                        w::status_icon(ui, &m.info.status);
                        ui.label(w::status_text(&m.info.status));
                    });
                    w::about_row(ui, "Experiment ID", |ui| {
                        ui.label(&m.info.experiment_id);
                    });
                    w::about_row(ui, "Source run", |ui| match &m.info.source_run_id {
                        Some(r) => {
                            if w::link(ui, r).clicked() {
                                go = Some(Route::Run {
                                    run: r.clone(),
                                    tab: RunTab::Overview,
                                });
                            }
                        }
                        None => {
                            ui.label("-");
                        }
                    });
                    w::about_row(ui, "Model type", |ui| {
                        ui.label(m.info.model_type.as_deref().unwrap_or("-"));
                    });
                    w::about_row(ui, "Artifact location", |ui| {
                        ui.label(&m.info.artifact_uri);
                    });
                    ui.separator();
                    ui.label(RichText::new("Tags").strong());
                    ui.horizontal_wrapped(|ui| {
                        for t in m.info.tags.iter().filter(|t| !t.key.starts_with("mlflow.")) {
                            w::kv_chip(ui, &t.key, &t.value);
                        }
                    });
                    let ui = &mut cols[0];
                    w::section(ui, &format!("Metrics ({})", m.data.metrics.len()));
                    w::boxed(ui, |ui| {
                        egui::Grid::new("lm-metrics")
                            .striped(true)
                            .num_columns(3)
                            .show(ui, |ui| {
                                ui.label(RichText::new("Metric").strong());
                                ui.label(RichText::new("Value").strong());
                                ui.label(RichText::new("Dataset").strong());
                                ui.end_row();
                                for x in &m.data.metrics {
                                    ui.label(&x.key);
                                    ui.label(w::fmt_value(x.value));
                                    ui.label(x.dataset_name.as_deref().unwrap_or("-"));
                                    ui.end_row();
                                }
                            });
                    });
                    w::section(ui, &format!("Parameters ({})", m.data.params.len()));
                    w::boxed(ui, |ui| {
                        egui::Grid::new("lm-params")
                            .striped(true)
                            .num_columns(2)
                            .show(ui, |ui| {
                                for x in &m.data.params {
                                    ui.label(&x.key);
                                    ui.label(&x.value);
                                    ui.end_row();
                                }
                            });
                    });
                });
            });
        }
        Tab::Artifacts => {
            let uri = m.info.artifact_uri.clone();
            artifacts::ui(app, ui, browser, Source::Root(uri.clone()), &uri);
        }
    }
    if let Some(r) = go {
        app.go(r);
    }
}
