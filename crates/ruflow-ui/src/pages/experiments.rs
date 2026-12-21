//! Experiments list (MLflow's home of "Model training" mode).

use crate::app::{App, Dialog, Field, Loadable, Route};
use crate::widgets::{self as w, pal};
use egui::{RichText, Ui};
use egui_extras::{Column, TableBuilder};
use ruflow_core::entities::{Experiment, ViewType};
use ruflow_core::store::SearchExperiments;
use std::collections::BTreeSet;

#[derive(Default)]
pub struct State {
    pub list: Loadable<Vec<Experiment>>,
    pub search: String,
    pub show_deleted: bool,
    pub selected: BTreeSet<String>,
}

pub fn enter(app: &mut App) {
    let q = app.exps.search.trim().to_string();
    let view = if app.exps.show_deleted {
        ViewType::DeletedOnly
    } else {
        ViewType::ActiveOnly
    };
    if app.exps.list.is_idle() {
        app.exps.list = Loadable::Loading;
    }
    app.load(
        move |c| {
            let filter = if q.is_empty() {
                String::new()
            } else {
                format!("name ILIKE '%{}%'", q.replace('\'', "\\'"))
            };
            let mut all = Vec::new();
            let mut token = None;
            loop {
                let page = c.tracking.search_experiments(&SearchExperiments {
                    view,
                    max_results: Some(1000),
                    filter: filter.clone(),
                    order_by: vec!["last_update_time DESC".into()],
                    page_token: token.take(),
                })?;
                all.extend(page.items);
                match page.next_page_token {
                    Some(t) if all.len() < 20_000 => token = Some(t),
                    _ => break,
                }
            }
            Ok(all)
        },
        |app, r| {
            if let Loadable::Ready(list) = &r {
                for e in list {
                    app.exp_cache.insert(e.experiment_id.clone(), e.clone());
                }
            }
            app.exps.list = r;
        },
    );
}

pub fn create_dialog() -> Dialog {
    Dialog::form(
        "Create Experiment",
        vec![
            Field::new("Name", ""),
            Field::new("Artifact location", "").hint("Optional (default: server artifact root)"),
        ],
        "Create",
        |app, v| {
            let (name, loc) = (v[0].clone(), v[1].clone());
            app.mutate(
                format!("Created experiment '{name}'"),
                move |c| {
                    c.tracking.create_experiment(
                        &name,
                        (!loc.is_empty()).then_some(loc.as_str()),
                        &[],
                    )
                },
                |app, id| {
                    app.exps.list = Loadable::Idle;
                    app.go(Route::Runs { exp: id })
                },
            );
        },
    )
}

pub fn ui(app: &mut App, ui: &mut Ui) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        w::page_title(ui, "🔬", "Experiments");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let sel: Vec<String> = app.exps.selected.iter().cloned().collect();
            if app.exps.show_deleted {
                if ui.add_enabled(!sel.is_empty(), egui::Button::new("Restore")).clicked() {
                    app.exps.selected.clear();
                    app.mutate_reload(format!("Restored {} experiment(s)", sel.len()), move |c| {
                        sel.iter().try_for_each(|id| c.tracking.restore_experiment(id))
                    });
                }
            } else if ui.add_enabled(!sel.is_empty(), egui::Button::new("Delete")).clicked() {
                let n = sel.len();
                app.dialog = Some(Dialog::confirm(
                    "Delete Experiment",
                    &format!("Delete {n} experiment(s)? Their runs will be deleted too. You can restore them from the deleted view."),
                    "Delete",
                    move |app| {
                        app.exps.selected.clear();
                        app.mutate_reload(format!("Deleted {n} experiment(s)"), move |c| {
                            sel.iter().try_for_each(|id| c.tracking.delete_experiment(id))
                        });
                    },
                ));
            }
            let sel: Vec<String> = app.exps.selected.iter().cloned().collect();
            if ui.add_enabled(sel.len() == 1, egui::Button::new("Rename")).clicked() {
                let id = sel[0].clone();
                let cur = app.exp_name(&id);
                app.dialog = Some(Dialog::form("Rename Experiment", vec![Field::new("New name", cur)], "Save", move |app, v| {
                    let name = v[0].clone();
                    app.mutate_reload("Experiment renamed", move |c| c.tracking.rename_experiment(&id, &name));
                    app.exp_cache.clear();
                }));
            }
            if w::primary_button(ui, "Create").clicked() {
                app.dialog = Some(create_dialog());
            }
        });
    });
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if w::search_box(ui, &mut app.exps.search, "Search experiments", 260.0) {
            // reload() also drops answers to older, slower queries.
            app.reload();
        }
        let mut deleted = app.exps.show_deleted;
        egui::ComboBox::from_id_salt("exp-state")
            .selected_text(if deleted {
                "State: Deleted"
            } else {
                "State: Active"
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut deleted, false, "Active");
                ui.selectable_value(&mut deleted, true, "Deleted");
            });
        if deleted != app.exps.show_deleted {
            app.exps.show_deleted = deleted;
            app.exps.selected.clear();
            enter(app);
        }
    });
    ui.add_space(8.0);
    let Some(list) = app.exps.list.show(ui, "experiments") else {
        return;
    };
    if list.is_empty() {
        w::empty_state(
            ui,
            "No experiments",
            "Create an experiment, or log one with mlflow.set_experiment(\"name\").",
        );
        return;
    }
    let list = list.clone();
    let mut go = None;
    let all_sel = list
        .iter()
        .all(|e| app.exps.selected.contains(&e.experiment_id));
    TableBuilder::new(ui)
        .striped(false)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::exact(28.0))
        .column(
            Column::initial(260.0)
                .at_least(120.0)
                .resizable(true)
                .clip(true),
        )
        .column(Column::initial(160.0).resizable(true))
        .column(Column::initial(160.0).resizable(true))
        .column(Column::initial(200.0).resizable(true).clip(true))
        .column(Column::remainder().clip(true))
        .header(32.0, |mut h| {
            h.col(|ui| {
                let mut v = all_sel;
                if ui.checkbox(&mut v, "").changed() {
                    if v {
                        app.exps.selected = list.iter().map(|e| e.experiment_id.clone()).collect();
                    } else {
                        app.exps.selected.clear();
                    }
                }
            });
            for t in [
                "Name",
                "Time created",
                "Last modified ↓",
                "Description",
                "Tags",
            ] {
                h.col(|ui| {
                    ui.label(RichText::new(t).strong());
                });
            }
        })
        .body(|body| {
            body.rows(36.0, list.len(), |mut row| {
                let e = &list[row.index()];
                row.col(|ui| {
                    let mut v = app.exps.selected.contains(&e.experiment_id);
                    if ui.checkbox(&mut v, "").changed() {
                        if v {
                            app.exps.selected.insert(e.experiment_id.clone());
                        } else {
                            app.exps.selected.remove(&e.experiment_id);
                        }
                    }
                });
                row.col(|ui| {
                    if w::link(ui, &e.name).clicked() {
                        go = Some(e.experiment_id.clone());
                    }
                });
                row.col(|ui| {
                    ui.label(w::fmt_ts(e.creation_time));
                });
                row.col(|ui| {
                    ui.label(w::fmt_ts(e.last_update_time));
                });
                row.col(|ui| match e.tag(ruflow_core::tags::NOTE) {
                    Some(note) if !note.trim().is_empty() => {
                        ui.label(crate::markdown::preview(note))
                            .on_hover_ui(|ui| crate::markdown::show(ui, "exp-note-tip", note));
                    }
                    _ => {
                        ui.label("-");
                    }
                });
                row.col(|ui| {
                    let tags: Vec<_> = e
                        .tags
                        .iter()
                        .filter(|t| !t.key.starts_with("mlflow."))
                        .collect();
                    for t in tags.iter().take(2) {
                        w::kv_chip(ui, &t.key, &t.value);
                    }
                    if tags.len() > 2 {
                        w::chip(ui, format!("+{}", tags.len() - 2));
                    }
                });
            });
        });
    let _ = p;
    if let Some(id) = go {
        app.go(Route::Runs { exp: id });
    }
}
