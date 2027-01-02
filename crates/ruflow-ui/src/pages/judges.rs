//! Judges: MLflow's name for the stored scorers of an experiment.

use crate::app::{App, Dialog, Field, Loadable, Route};
use crate::widgets::{self as w};
use egui::{RichText, Sense, Ui};
use egui_extras::{Column, TableBuilder};
use ruflow_client::MlflowSchema;
use ruflow_core::entities::{OnlineScoringConfig, ScorerVersion};
use ruflow_core::scorers::{Json, NO_SCORER_TAGS};
use ruflow_core::store::ScorerScope;
use ruflow_core::util;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// A version, and what its JSON says, which is read once and not in every frame.
pub struct Judge {
    pub s: ScorerVersion,
    kind: String,
    model: Option<String>,
    /// Instructions or source code, with a title.
    text: Option<(&'static str, String)>,
}

#[derive(Default)]
pub struct List {
    pub judges: Vec<Judge>,
    /// By scorer id.
    online: HashMap<String, OnlineScoringConfig>,
}

#[derive(Default)]
pub struct State {
    exp: String,
    pub list: Loadable<Arc<List>>,
    /// The name of the judge beside the table.
    selected: Option<String>,
    /// Its versions, the latest first.
    versions: Loadable<Arc<Vec<Judge>>>,
    /// The chosen version, or the latest.
    version: Option<i64>,
}

fn kind(json: &Json) -> String {
    if let Some(class) = json.get("builtin_scorer_class").and_then(Json::as_str) {
        return format!("Built-in: {class}");
    }
    [
        ("instructions_judge_pydantic_data", "LLM judge"),
        ("third_party_scorer_data", "Library"),
        ("call_source", "Custom code"),
        ("ensemble_scorer_data", "Ensemble"),
        ("memory_augmented_judge_data", "Judge with memory"),
    ]
    .into_iter()
    .find(|(key, _)| json.get(key).is_some_and(|v| *v != Json::Null))
    .map_or("Unknown", |(_, kind)| kind)
    .to_string()
}

fn text(json: &Json) -> Option<(&'static str, String)> {
    let str_of = |j: &Json, key: &str| j.get(key)?.as_str().map(str::to_string);
    if let Some(code) = str_of(json, "call_source") {
        return Some(("Source code", code));
    }
    if let Some(memory) = json.get("memory_augmented_judge_data") {
        if let Some(found) = memory.get("base_judge").and_then(text) {
            return Some(found);
        }
    }
    let judge = json.get("instructions_judge_pydantic_data")?;
    Some(("Instructions", str_of(judge, "instructions")?))
}

fn read(s: ScorerVersion) -> Judge {
    let mut json = Json::parse(&s.serialized_scorer).unwrap_or(Json::Null);
    let (kind, text) = (kind(&json), text(&json));
    let model = json.model_mut().ok().flatten();
    Judge {
        kind,
        text,
        model: model.and_then(|m| m.as_str().map(str::to_string)),
        s,
    }
}

fn rate(config: Option<&OnlineScoringConfig>) -> String {
    match config.map(|c| c.sample_rate) {
        None => String::new(),
        Some(0.0) => "off".into(),
        Some(r) => format!("{}%", w::fmt_value((r * 10_000.0).round() / 100.0)),
    }
}

pub fn enter(app: &mut App, exp: &str) {
    if app.judges.exp != exp {
        app.judges = State {
            exp: exp.to_string(),
            ..Default::default()
        };
    }
    let exp = exp.to_string();
    app.load(
        move |c| {
            let scorers = c.tracking.list_scorers(&ScorerScope::Experiment(exp))?;
            let ids: Vec<String> = scorers.iter().map(|s| s.scorer_id.clone()).collect();
            let online = c.tracking.get_online_scoring_configs(&ids)?;
            Ok(Arc::new(List {
                judges: scorers.into_iter().map(read).collect(),
                online: online
                    .into_iter()
                    .map(|c| (c.scorer_id.clone(), c))
                    .collect(),
            }))
        },
        |app, r| app.judges.list = r,
    );
    if let Some(name) = app.judges.selected.clone() {
        load_versions(app, name);
    }
}

/// Show a judge beside the table.
pub fn open(app: &mut App, name: &str) {
    app.judges.selected = Some(name.to_string());
    app.judges.versions = Loadable::Loading;
    app.judges.version = None;
    load_versions(app, name.to_string());
}

fn load_versions(app: &mut App, name: String) {
    let (exp, wanted) = (app.judges.exp.clone(), name.clone());
    app.load(
        move |c| {
            let versions = c.tracking.list_scorer_versions(&exp, &name)?;
            Ok(Arc::new(versions.into_iter().rev().map(read).collect()))
        },
        move |app, r| {
            // Another judge may have been opened while this one was loading.
            if app.judges.selected == Some(wanted) {
                app.judges.versions = r;
            }
        },
    );
}

pub fn ui(app: &mut App, ui: &mut Ui, exp: &str) {
    if w::breadcrumbs(ui, &["Experiments", &app.exp_name(exp)]) == Some(0) {
        app.current_exp = None;
        app.go(Route::Experiments);
        return;
    }
    w::page_title(ui, "⚖", "Judges");
    ui.add_space(6.0);
    let n = app.judges.list.ready().map_or(0, |l| l.judges.len());
    ui.horizontal(|ui| {
        if ui.button("⟳ Refresh").clicked() {
            app.reload();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            w::secondary(ui, format!("{n} judges"))
        });
    });
    ui.add_space(6.0);
    let Some(list) = app.judges.list.show(ui, "judges") else {
        return;
    };
    let list = list.clone();
    if list.judges.is_empty() {
        w::empty_state(
            ui,
            "No judges registered",
            "Judges grade the answers of an LLM. Register one from Python:",
        );
        let snippet = crate::snippets::judge(&app.address(), exp);
        w::copy_button(ui, &snippet);
        w::code_block(ui, &snippet, 300.0);
        return;
    }
    if app.judges.selected.is_some() {
        let width = ui.available_width() * 0.45;
        egui::Panel::right("judge-detail")
            .default_size(width)
            .resizable(true)
            .show(ui, |ui| detail(app, ui, &list));
    }
    egui::CentralPanel::default()
        .frame(egui::Frame::new())
        .show(ui, |ui| table(app, ui, &list));
}

fn table(app: &mut App, ui: &mut Ui, list: &List) {
    let now = util::now_ms();
    let mut go = None;
    // Text that can be selected would take the clicks away from the row.
    ui.style_mut().interaction.selectable_labels = false;
    TableBuilder::new(ui)
        .id_salt("judges-tbl")
        .sense(Sense::click())
        .auto_shrink([false, false])
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::initial(200.0).resizable(true).clip(true))
        .column(Column::initial(150.0).resizable(true).clip(true))
        .column(Column::initial(65.0).resizable(true))
        .column(Column::initial(180.0).resizable(true).clip(true))
        .column(Column::initial(65.0).resizable(true))
        .column(Column::initial(200.0).resizable(true).clip(true))
        .column(Column::remainder().clip(true))
        .header(30.0, |mut h| {
            for t in [
                "Name",
                "Type",
                "Version",
                "Model",
                "Online",
                "Tags",
                "Last version",
            ] {
                h.col(|ui| {
                    ui.label(RichText::new(t).strong());
                });
            }
        })
        .body(|b| {
            b.rows(30.0, list.judges.len(), |mut row| {
                let j = &list.judges[row.index()];
                if app.judges.selected.as_ref() == Some(&j.s.scorer_name) {
                    row.set_hovered(true);
                }
                let mut clicked = false;
                row.col(|ui| {
                    clicked = w::link(ui, &j.s.scorer_name)
                        .on_hover_text(&j.s.scorer_name)
                        .clicked();
                });
                row.col(|ui| {
                    ui.label(&j.kind);
                });
                row.col(|ui| {
                    ui.label(format!("v{}", j.s.scorer_version));
                });
                row.col(|ui| {
                    ui.label(j.model.as_deref().unwrap_or("-"));
                });
                row.col(|ui| {
                    ui.label(rate(list.online.get(&j.s.scorer_id)));
                });
                row.col(|ui| {
                    for (k, v) in j.s.tags.iter().take(3) {
                        w::kv_chip(ui, k, v);
                    }
                });
                row.col(|ui| {
                    ui.label(
                        j.s.creation_time
                            .map(|ms| util::time_ago(ms, now))
                            .unwrap_or_default(),
                    );
                });
                if clicked || row.response().clicked() {
                    go = Some(j.s.scorer_name.clone());
                }
            });
        });
    if let Some(name) = go {
        open(app, &name);
    }
}

fn detail(app: &mut App, ui: &mut Ui, list: &List) {
    let name = app.judges.selected.clone().unwrap_or_default();
    let versions = app.judges.versions.ready().cloned().unwrap_or_default();
    let chosen = app.judges.version;
    let judge = versions
        .iter()
        .find(|j| Some(j.s.scorer_version) == chosen)
        .or(versions.first());
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("✖").clicked() {
                app.judges.selected = None;
            }
            if let Some(j) = judge {
                ui.menu_button("⋯", |ui| {
                    delete_menu(app, ui, &j.s, versions.len() == 1);
                });
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(&name).strong().size(15.0)).truncate());
            });
        });
    });
    if app.judges.versions.show(ui, "versions").is_none() {
        return;
    }
    let Some(j) = judge else {
        return;
    };
    egui::ScrollArea::vertical()
        .id_salt("judge-detail")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut number = j.s.scorer_version;
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("judge-version")
                    .selected_text(format!("Version {number}"))
                    .show_ui(ui, |ui| {
                        for v in versions.iter().map(|v| v.s.scorer_version) {
                            ui.selectable_value(&mut number, v, format!("Version {v}"));
                        }
                    });
                w::secondary(ui, w::fmt_ts(j.s.creation_time));
            });
            if number != j.s.scorer_version {
                app.judges.version = Some(number);
            }
            w::about_row(ui, "Type", |ui| {
                ui.label(&j.kind);
            });
            w::about_row(ui, "Model", |ui| {
                ui.label(j.model.as_deref().unwrap_or("-"));
            });
            let online = list.online.get(&j.s.scorer_id);
            w::about_row(ui, "Online", |ui| {
                ui.label(match online {
                    None => "-".into(),
                    config => rate(config),
                });
            });
            if let Some(filter) = online.and_then(|c| c.filter_string.as_deref()) {
                w::about_row(ui, "Online filter", |ui| {
                    ui.label(filter);
                });
            }
            tags(app, ui, &j.s);
            if let Some((title, text)) = &j.text {
                w::section(ui, title);
                w::code_block(ui, text, 300.0);
            }
            w::section(ui, "JSON");
            w::code_block(ui, &w::pretty_json(&j.s.serialized_scorer), 400.0);
        });
}

fn tags(app: &mut App, ui: &mut Ui, s: &ScorerVersion) {
    ui.separator();
    let editable = app.client.database_schema() != Some(MlflowSchema::V3_18_2);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Tags").strong().size(14.5));
        if editable && ui.small_button("+").on_hover_text("Add tag").clicked() {
            add_tag(app, s);
        }
    });
    if !editable {
        w::secondary(ui, NO_SCORER_TAGS);
        return;
    }
    ui.horizontal_wrapped(|ui| {
        if s.tags.is_empty() {
            w::secondary(ui, "—");
        }
        for (k, v) in &s.tags {
            w::kv_chip(ui, k, v).context_menu(|ui| {
                if ui.button("Remove tag").clicked() {
                    let (exp, name) = (s.experiment_id.clone(), s.scorer_name.clone());
                    let key = vec![k.clone()];
                    app.mutate_reload("Tag removed", move |c| {
                        c.tracking
                            .update_scorer_tags(&exp, &name, &BTreeMap::new(), &key)
                    });
                    ui.close();
                }
            });
        }
    });
}

fn add_tag(app: &mut App, s: &ScorerVersion) {
    let (exp, name) = (s.experiment_id.clone(), s.scorer_name.clone());
    let (exp2, name2) = (exp.clone(), name.clone());
    app.mutate(
        "",
        // Not every server has tags. Removing one that isn't there changes nothing, and tells
        // before anything is typed.
        move |c| {
            let key = ["ru-flow.not-there".to_string()];
            c.tracking
                .update_scorer_tags(&exp, &name, &BTreeMap::new(), &key)
        },
        move |app, _| {
            app.dialog = Some(Dialog::form(
                "Add tag",
                vec![Field::new("Key", ""), Field::new("Value", "")],
                "Add",
                move |app, v| {
                    let tags = BTreeMap::from([(v[0].clone(), v[1].clone())]);
                    app.mutate_reload("Tag saved", move |c| {
                        c.tracking.update_scorer_tags(&exp2, &name2, &tags, &[])
                    });
                },
            ));
        },
    );
}

fn delete_menu(app: &mut App, ui: &mut Ui, s: &ScorerVersion, is_last: bool) {
    let (name, version) = (&s.scorer_name, s.scorer_version);
    let mut ask = |title: &str, question: String, version: Option<i64>| {
        let (exp, name) = (s.experiment_id.clone(), name.clone());
        app.dialog = Some(Dialog::confirm(title, &question, "Delete", move |app| {
            app.mutate(
                "Deleted",
                move |c| c.tracking.delete_scorer(&exp, &name, version),
                move |app, _| {
                    app.judges.version = None;
                    if version.is_none() || is_last {
                        app.judges.selected = None;
                    }
                    app.reload();
                },
            );
        }));
    };
    if ui.button(format!("Delete version {version}")).clicked() {
        let question = format!("Delete version {version} of judge '{name}'?");
        ask("Delete version", question, Some(version));
    }
    if ui.button("Delete judge").clicked() {
        let question =
            format!("Delete judge '{name}' with all its versions, tags and online settings?");
        ask("Delete judge", question, None);
    }
}
