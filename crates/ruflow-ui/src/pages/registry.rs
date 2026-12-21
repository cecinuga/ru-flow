//! Model registry (and prompts): models list, model page, model version page.

use crate::app::{App, Dialog, Field, Loadable, Route, RunTab};
use crate::widgets::{self as w, pal};
use egui::{RichText, Ui};
use egui_extras::{Column, TableBuilder};
use ruflow_core::entities::{
    ModelVersion, ModelVersionTag, RegisteredModel, RegisteredModelTag, STAGES,
};
use ruflow_core::store::SearchRegistry;

const PROMPT_TEXT: &str = "mlflow.prompt.text";

#[derive(Default)]
pub struct State {
    pub prompts: bool,
    pub list: Loadable<Vec<RegisteredModel>>,
    pub search: String,
    pub name: String,
    pub model: Loadable<RegisteredModel>,
    pub versions: Loadable<Vec<ModelVersion>>,
    pub mv_key: (String, String),
    pub mv: Loadable<ModelVersion>,
    pub mv_run_name: Option<String>,
    pub schema: Option<String>,
    pub new_tag: (String, String),
}

pub fn enter_list(app: &mut App, prompts: bool) {
    if app.registry.prompts != prompts {
        app.registry.prompts = prompts;
        app.registry.list = Loadable::Idle;
    }
    if app.registry.list.is_idle() {
        app.registry.list = Loadable::Loading;
    }
    let q = app.registry.search.trim().replace('\'', "\\'");
    app.load(
        move |c| {
            let mut parts = vec![];
            if prompts {
                parts.push("tags.`mlflow.prompt.is_prompt` = 'true'".to_string());
            }
            if !q.is_empty() {
                parts.push(format!("name ILIKE '%{q}%'"));
            }
            c.registry
                .search_registered_models(&SearchRegistry {
                    filter: parts.join(" AND "),
                    max_results: Some(1000),
                    order_by: vec!["name ASC".into()],
                    page_token: None,
                })
                .map(|p| p.items)
        },
        |app, r| app.registry.list = r,
    );
}

pub fn enter_model(app: &mut App, name: &str) {
    if app.registry.name != name {
        app.registry.name = name.to_string();
        app.registry.model = Loadable::Loading;
        app.registry.versions = Loadable::Loading;
    }
    let n = name.to_string();
    app.load(
        move |c| {
            let m = c.registry.get_registered_model(&n)?;
            let v = c
                .registry
                .search_model_versions(&SearchRegistry {
                    filter: format!("name = '{}'", n.replace('\'', "\\'")),
                    max_results: Some(10_000),
                    order_by: vec!["version_number DESC".into()],
                    page_token: None,
                })?
                .items;
            Ok((m, v))
        },
        |app, r| match r {
            Loadable::Ready((m, v)) => {
                app.registry.model = Loadable::Ready(m);
                app.registry.versions = Loadable::Ready(v);
            }
            Loadable::Failed(e) => {
                app.registry.model = Loadable::Failed(e.clone());
                app.registry.versions = Loadable::Failed(e);
            }
            _ => {}
        },
    );
}

/// Pull `signature:` inputs/outputs out of an MLmodel YAML file (no YAML parser needed).
fn signature_of(mlmodel: &str) -> Option<String> {
    let mut out = String::new();
    let mut in_sig = false;
    for line in mlmodel.lines() {
        if line.starts_with("signature:") {
            in_sig = true;
            continue;
        }
        if in_sig {
            if !line.starts_with(' ') && !line.trim().is_empty() {
                break;
            }
            let l = line.trim();
            if let Some((k, v)) = l.split_once(": ") {
                let v = v.trim().trim_matches('\'');
                out += &format!("{k}:\n{}\n\n", w::pretty_json(v));
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

pub fn enter_version(app: &mut App, name: &str, version: &str) {
    let key = (name.to_string(), version.to_string());
    if app.registry.mv_key != key {
        app.registry.mv_key = key;
        app.registry.mv = Loadable::Loading;
        app.registry.mv_run_name = None;
        app.registry.schema = None;
    }
    let (n, v) = (name.to_string(), version.to_string());
    app.load(
        move |c| {
            let mv = c.registry.get_model_version(&n, &v)?;
            let run_name = mv
                .run_id
                .as_ref()
                .and_then(|r| c.tracking.get_run(r).ok())
                .map(|r| r.display_name().to_string());
            // Schema lives in the MLmodel file next to the model artifacts.
            let schema = mv
                .model_id
                .as_ref()
                .and_then(|id| c.tracking.get_logged_model(id).ok())
                .and_then(|lm| c.artifacts.read(&lm.info.artifact_uri, "MLmodel").ok())
                .and_then(|b| String::from_utf8(b).ok())
                .and_then(|t| signature_of(&t));
            Ok((mv, run_name, schema))
        },
        |app, r| match r {
            Loadable::Ready((mv, rn, schema)) => {
                app.registry.mv = Loadable::Ready(mv);
                app.registry.mv_run_name = rn;
                app.registry.schema = schema;
            }
            Loadable::Failed(e) => app.registry.mv = Loadable::Failed(e),
            _ => {}
        },
    );
}

pub fn list_ui(app: &mut App, ui: &mut Ui, prompts: bool) {
    let title = if prompts {
        "Prompts"
    } else {
        "Registered Models"
    };
    ui.horizontal(|ui| {
        w::page_title(ui, if prompts { "📝" } else { "🗄" }, title);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let label = if prompts {
                "+ Create prompt"
            } else {
                "+ Create Model"
            };
            if w::primary_button(ui, label).clicked() {
                app.dialog = Some(create_dialog(prompts));
            }
        });
    });
    ui.add_space(10.0);
    if w::search_box(
        ui,
        &mut app.registry.search,
        if prompts {
            "Search prompts"
        } else {
            "Search registered models"
        },
        320.0,
    ) {
        enter_list(app, prompts);
    }
    ui.add_space(8.0);
    let Some(list) = app.registry.list.show(ui, "models") else {
        return;
    };
    let list = list.clone();
    if list.is_empty() {
        if prompts {
            w::empty_state(
                ui,
                "No prompts",
                "Create a prompt, or register one with mlflow.genai.register_prompt().",
            );
        } else {
            w::empty_state(
                ui,
                "No registered models",
                "Register a model from a run, or with mlflow.register_model().",
            );
        }
        return;
    }
    let mut go = None;
    TableBuilder::new(ui)
        .auto_shrink([false, false])
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::initial(220.0).resizable(true).clip(true))
        .column(Column::initial(110.0).resizable(true))
        .column(Column::initial(200.0).resizable(true).clip(true))
        .column(Column::initial(120.0).resizable(true).clip(true))
        .column(Column::initial(160.0).resizable(true))
        .column(Column::remainder().clip(true))
        .header(30.0, |mut h| {
            for t in [
                "Name ↑",
                "Latest version",
                "Aliased versions",
                "Created by",
                "Last modified",
                "Tags",
            ] {
                h.col(|ui| {
                    ui.label(RichText::new(t).strong());
                });
            }
        })
        .body(|b| {
            b.rows(32.0, list.len(), |mut row| {
                let m = &list[row.index()];
                row.col(|ui| {
                    if w::link(ui, &m.name).clicked() {
                        go = Some(Route::Model {
                            name: m.name.clone(),
                        });
                    }
                });
                row.col(|ui| {
                    let latest = m
                        .latest_versions
                        .iter()
                        .filter_map(|v| v.version.parse::<i64>().ok())
                        .max();
                    match latest {
                        Some(v) => {
                            if w::link(ui, format!("Version {v}")).clicked() {
                                go = Some(Route::ModelVersion {
                                    name: m.name.clone(),
                                    version: v.to_string(),
                                });
                            }
                        }
                        None => {
                            ui.label("-");
                        }
                    }
                });
                row.col(|ui| {
                    for a in m.aliases.iter().take(2) {
                        w::alias_chip(ui, &a.alias);
                        ui.label(format!("v{}", a.version));
                    }
                    if m.aliases.len() > 2 {
                        w::chip(ui, format!("+{}", m.aliases.len() - 2));
                    }
                });
                row.col(|ui| {
                    ui.label(m.user_id.as_deref().unwrap_or("-"));
                });
                row.col(|ui| {
                    ui.label(w::fmt_ts(m.last_updated_timestamp));
                });
                row.col(|ui| {
                    for t in m
                        .tags
                        .iter()
                        .filter(|t| !t.key.starts_with("mlflow."))
                        .take(3)
                    {
                        w::kv_chip(ui, &t.key, &t.value);
                    }
                });
            });
        });
    if let Some(r) = go {
        app.go(r);
    }
}

fn create_dialog(prompts: bool) -> Dialog {
    let mut fields = vec![Field::new(
        if prompts { "Prompt name" } else { "Model name" },
        "",
    )];
    if prompts {
        fields.push(
            Field::new("Template", "")
                .multiline()
                .hint("Hello {{name}}!"),
        );
        fields.push(Field::new("Commit message", "").hint("Optional"));
    }
    Dialog::form(
        if prompts {
            "Create prompt"
        } else {
            "Create Model"
        },
        fields,
        "Create",
        move |app, v| {
            let name = v[0].clone();
            if prompts {
                let (tpl, msg) = (v[1].clone(), v[2].clone());
                app.mutate(
                    format!("Created prompt '{name}'"),
                    move |c| {
                        c.registry.create_registered_model(
                            &name,
                            &[RegisteredModelTag::new("mlflow.prompt.is_prompt", "true")],
                            None,
                        )?;
                        c.registry
                            .create_model_version(&ruflow_core::store::CreateModelVersion {
                                name: name.clone(),
                                source: String::new(),
                                description: (!msg.is_empty()).then_some(msg),
                                tags: vec![
                                    ModelVersionTag::new("mlflow.prompt.is_prompt", "true"),
                                    ModelVersionTag::new(PROMPT_TEXT, tpl),
                                ],
                                ..Default::default()
                            })
                    },
                    |app, mv| {
                        app.registry.list = Loadable::Idle;
                        app.go(Route::Model { name: mv.name })
                    },
                );
            } else {
                app.mutate(
                    format!("Created model '{name}'"),
                    move |c| c.registry.create_registered_model(&name, &[], None),
                    |app, m| {
                        app.registry.list = Loadable::Idle;
                        app.go(Route::Model { name: m.name })
                    },
                );
            }
        },
    )
}

fn tags_editor(
    ui: &mut Ui,
    tags: &[(String, String)],
    new_tag: &mut (String, String),
    on_set: &mut Option<(String, String)>,
    on_del: &mut Option<String>,
) {
    let p = pal(ui);
    w::boxed(ui, |ui| {
        egui::Grid::new(ui.next_auto_id())
            .num_columns(3)
            .min_col_width(140.0)
            .striped(true)
            .show(ui, |ui| {
                ui.label(RichText::new("Name").strong());
                ui.label(RichText::new("Value").strong());
                ui.label(RichText::new("Actions").strong());
                ui.end_row();
                for (k, v) in tags {
                    ui.label(k);
                    ui.label(v);
                    if ui.small_button("🗑").on_hover_text("Delete tag").clicked() {
                        *on_del = Some(k.clone());
                    }
                    ui.end_row();
                }
            });
        if tags.is_empty() {
            ui.label(RichText::new("No tags").color(p.text_secondary));
        }
    });
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut new_tag.0)
                .hint_text("Name")
                .desired_width(180.0),
        );
        ui.add(
            egui::TextEdit::singleline(&mut new_tag.1)
                .hint_text("Value")
                .desired_width(180.0),
        );
        if ui
            .add_enabled(!new_tag.0.trim().is_empty(), egui::Button::new("Add"))
            .clicked()
        {
            *on_set = Some((new_tag.0.trim().to_string(), new_tag.1.clone()));
            *new_tag = Default::default();
        }
    });
}

pub fn model_ui(app: &mut App, ui: &mut Ui, name: &str) {
    let prompts = app.registry.prompts;
    if w::breadcrumbs(
        ui,
        &[if prompts {
            "Prompts"
        } else {
            "Registered Models"
        }],
    )
    .is_some()
    {
        app.go(if prompts {
            Route::Prompts
        } else {
            Route::Registry
        });
        return;
    }
    let Some(m) = app.registry.model.show(ui, "model") else {
        return;
    };
    let m = m.clone();
    let is_prompt = m.is_prompt();
    ui.horizontal(|ui| {
        ui.label(RichText::new(&m.name).size(22.0).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.menu_button("⋯", |ui| {
                if ui.button("Rename").clicked() {
                    let n = name.to_string();
                    app.dialog = Some(Dialog::form(
                        "Rename model",
                        vec![Field::new("New name", name)],
                        "Save",
                        move |app, v| {
                            let new = v[0].clone();
                            app.mutate(
                                "Model renamed",
                                move |c| c.registry.rename_registered_model(&n, &new),
                                |app, m| app.go(Route::Model { name: m.name }),
                            );
                        },
                    ));
                }
                if ui.button("Delete").clicked() {
                    let n = name.to_string();
                    app.dialog = Some(Dialog::confirm(
                        "Delete model",
                        &format!("Delete registered model '{n}' and all its versions?"),
                        "Delete",
                        move |app| {
                            app.mutate(
                                "Model deleted",
                                move |c| c.registry.delete_registered_model(&n),
                                |app, _| {
                                    app.registry.list = Loadable::Idle;
                                    let r = if app.registry.prompts {
                                        Route::Prompts
                                    } else {
                                        Route::Registry
                                    };
                                    app.go(r)
                                },
                            );
                        },
                    ));
                }
            });
        });
    });
    ui.horizontal(|ui| {
        w::secondary(ui, "Created Time:");
        ui.label(w::fmt_ts(m.creation_timestamp));
        ui.add_space(20.0);
        w::secondary(ui, "Last Modified:");
        ui.label(w::fmt_ts(m.last_updated_timestamp));
    });
    let mut go = None;
    egui::ScrollArea::vertical()
        .id_salt("model-page")
        .show(ui, |ui| {
            egui::CollapsingHeader::new(RichText::new("Description").size(16.0))
                .default_open(true)
                .show(ui, |ui| {
                    crate::markdown::show_or(
                        ui,
                        ("model-desc", &m.name),
                        m.description.as_deref(),
                        "No description",
                    );
                    if ui.link("Edit").clicked() {
                        let n = name.to_string();
                        app.dialog = Some(Dialog::form(
                            "Edit description",
                            vec![Field::new(
                                "Description",
                                m.description.clone().unwrap_or_default(),
                            )
                            .multiline()
                            .hint("Markdown supported")],
                            "Save",
                            move |app, v| {
                                let d = v[0].clone();
                                app.mutate_reload("Description saved", move |c| {
                                    c.registry.update_registered_model(&n, Some(&d))
                                });
                            },
                        ));
                    }
                });
            egui::CollapsingHeader::new(RichText::new("Tags").size(16.0))
                .default_open(true)
                .show(ui, |ui| {
                    let tags: Vec<(String, String)> = m
                        .tags
                        .iter()
                        .filter(|t| !t.key.starts_with("mlflow."))
                        .map(|t| (t.key.clone(), t.value.clone()))
                        .collect();
                    let (mut set, mut del) = (None, None);
                    tags_editor(ui, &tags, &mut app.registry.new_tag, &mut set, &mut del);
                    if let Some((k, v)) = set {
                        let n = name.to_string();
                        app.mutate_reload("Tag saved", move |c| {
                            c.registry
                                .set_registered_model_tag(&n, &RegisteredModelTag::new(k, v))
                        });
                    }
                    if let Some(k) = del {
                        let n = name.to_string();
                        app.mutate_reload("Tag deleted", move |c| {
                            c.registry.delete_registered_model_tag(&n, &k)
                        });
                    }
                });
            egui::CollapsingHeader::new(RichText::new("Versions").size(16.0))
                .default_open(true)
                .show(ui, |ui| {
                    let Some(versions) = app.registry.versions.show(ui, "versions") else {
                        return;
                    };
                    let versions = versions.clone();
                    TableBuilder::new(ui)
                        .id_salt("versions")
                        .vscroll(false)
                        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                        .column(Column::initial(110.0).resizable(true))
                        .column(Column::initial(160.0).resizable(true))
                        .column(Column::initial(100.0).resizable(true).clip(true))
                        .column(Column::initial(160.0).resizable(true).clip(true))
                        .column(Column::initial(160.0).resizable(true).clip(true))
                        .column(Column::remainder().clip(true))
                        .header(30.0, |mut h| {
                            let last = if is_prompt { "Template" } else { "Description" };
                            for t in [
                                "Version",
                                "Registered at ↓",
                                "Created by",
                                "Tags",
                                "Aliases",
                                last,
                            ] {
                                h.col(|ui| {
                                    ui.label(RichText::new(t).strong());
                                });
                            }
                        })
                        .body(|b| {
                            b.rows(30.0, versions.len(), |mut row| {
                                let v = &versions[row.index()];
                                row.col(|ui| {
                                    w::status_icon(ui, v.status.as_deref().unwrap_or("READY"));
                                    if w::link(ui, format!("Version {}", v.version)).clicked() {
                                        go = Some(Route::ModelVersion {
                                            name: v.name.clone(),
                                            version: v.version.clone(),
                                        });
                                    }
                                });
                                row.col(|ui| {
                                    ui.label(w::fmt_ts(v.creation_timestamp));
                                });
                                row.col(|ui| {
                                    ui.label(v.user_id.as_deref().unwrap_or(""));
                                });
                                row.col(|ui| {
                                    for t in v
                                        .tags
                                        .iter()
                                        .filter(|t| !t.key.starts_with("mlflow."))
                                        .take(2)
                                    {
                                        w::kv_chip(ui, &t.key, &t.value);
                                    }
                                });
                                row.col(|ui| {
                                    for a in m.aliases.iter().filter(|a| a.version == v.version) {
                                        w::alias_chip(ui, &a.alias);
                                    }
                                });
                                row.col(|ui| {
                                    if is_prompt {
                                        ui.label(
                                            v.tag(PROMPT_TEXT).unwrap_or("").replace('\n', " "),
                                        )
                                        .on_hover_text(v.tag(PROMPT_TEXT).unwrap_or(""));
                                    } else {
                                        let d = v.description.as_deref().unwrap_or("");
                                        let r = ui.label(crate::markdown::preview(d));
                                        if !d.trim().is_empty() {
                                            r.on_hover_ui(|ui| {
                                                crate::markdown::show(ui, "mv-desc-tip", d)
                                            });
                                        }
                                    }
                                });
                            });
                        });
                    if is_prompt && ui.button("+ New version").clicked() {
                        let n = name.to_string();
                        app.dialog = Some(Dialog::form(
                            "New prompt version",
                            vec![
                                Field::new("Template", "").multiline(),
                                Field::new("Commit message", ""),
                            ],
                            "Create",
                            move |app, v| {
                                let (tpl, msg) = (v[0].clone(), v[1].clone());
                                app.mutate_reload("Prompt version created", move |c| {
                                    c.registry.create_model_version(
                                        &ruflow_core::store::CreateModelVersion {
                                            name: n,
                                            source: String::new(),
                                            description: (!msg.is_empty()).then_some(msg),
                                            tags: vec![
                                                ModelVersionTag::new(
                                                    "mlflow.prompt.is_prompt",
                                                    "true",
                                                ),
                                                ModelVersionTag::new(PROMPT_TEXT, tpl),
                                            ],
                                            ..Default::default()
                                        },
                                    )
                                });
                            },
                        ));
                    }
                });
        });
    if let Some(r) = go {
        app.go(r);
    }
}

pub fn version_ui(app: &mut App, ui: &mut Ui, name: &str, version: &str) {
    let prompts = app.registry.prompts;
    match w::breadcrumbs(
        ui,
        &[
            if prompts {
                "Prompts"
            } else {
                "Registered Models"
            },
            name,
        ],
    ) {
        Some(0) => {
            app.go(if prompts {
                Route::Prompts
            } else {
                Route::Registry
            });
            return;
        }
        Some(_) => {
            app.go(Route::Model {
                name: name.to_string(),
            });
            return;
        }
        None => {}
    }
    let Some(mv) = app.registry.mv.show(ui, "model version") else {
        return;
    };
    let mv = mv.clone();
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("Version {version}"))
                .size(22.0)
                .strong(),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.menu_button("⋯", |ui| {
                if ui.button("Delete version").clicked() {
                    let (n, v) = (name.to_string(), version.to_string());
                    app.dialog = Some(Dialog::confirm(
                        "Delete version",
                        &format!("Delete version {v} of '{n}'?"),
                        "Delete",
                        move |app| {
                            let n2 = n.clone();
                            app.mutate(
                                "Version deleted",
                                move |c| c.registry.delete_model_version(&n, &v),
                                move |app, _| app.go(Route::Model { name: n2 }),
                            );
                        },
                    ));
                }
            });
        });
    });
    let mut go = None;
    egui::ScrollArea::vertical().id_salt("mv-page").show(ui, |ui| {
        w::about_row(ui, "Registered At", |ui| {
            ui.label(w::fmt_ts(mv.creation_timestamp));
        });
        w::about_row(ui, "Creator", |ui| {
            ui.label(mv.user_id.as_deref().unwrap_or("-"));
        });
        w::about_row(ui, "Last Modified", |ui| {
            ui.label(w::fmt_ts(mv.last_updated_timestamp));
        });
        w::about_row(ui, "Source Run", |ui| match &mv.run_id {
            Some(r) if !r.is_empty() => {
                let label = app.registry.mv_run_name.clone().unwrap_or_else(|| r.clone());
                if w::link(ui, label).clicked() {
                    go = Some(Route::Run { run: r.clone(), tab: RunTab::Overview });
                }
            }
            _ => {
                ui.label("-");
            }
        });
        if let Some(id) = mv.model_id.clone().filter(|s| !s.is_empty()) {
            w::about_row(ui, "Logged model", |ui| {
                if w::link(ui, &id).clicked() {
                    go = Some(Route::LoggedModel { id: id.clone() });
                }
            });
        }
        w::about_row(ui, "Aliases", |ui| {
            let aliases = mv.aliases.clone();
            for a in &aliases {
                let r = w::alias_chip(ui, a).on_hover_text("Right-click to remove");
                r.context_menu(|ui| {
                    if ui.button("Remove alias").clicked() {
                        let (n, a) = (name.to_string(), a.clone());
                        app.mutate_reload("Alias removed", move |c| c.registry.delete_registered_model_alias(&n, &a));
                        ui.close();
                    }
                });
            }
            if ui.small_button("✏ Add").clicked() {
                let (n, v) = (name.to_string(), version.to_string());
                app.dialog = Some(Dialog::form("Add/Edit alias", vec![Field::new("Alias", "").hint("e.g. champion")], "Save", move |app, vals| {
                    let a = vals[0].clone();
                    app.mutate_reload(format!("Alias @{a} now points to version {v}"), move |c| c.registry.set_registered_model_alias(&n, &a, &v));
                }));
            }
        });
        w::about_row(ui, "Stage (deprecated)", |ui| {
            let cur = mv.current_stage.clone().unwrap_or_else(|| "None".into());
            egui::ComboBox::from_id_salt("stage").selected_text(&cur).show_ui(ui, |ui| {
                for s in STAGES {
                    if ui.selectable_label(cur == *s, *s).clicked() && cur != *s {
                        let (n, v, st) = (name.to_string(), version.to_string(), s.to_string());
                        app.mutate_reload(format!("Transitioned to {st}"), move |c| c.registry.transition_model_version_stage(&n, &v, &st, false));
                    }
                }
            });
        });
        ui.add_space(8.0);
        egui::CollapsingHeader::new(RichText::new("Description").size(16.0)).default_open(true).show(ui, |ui| {
            crate::markdown::show_or(ui, ("mv-desc", name, version), mv.description.as_deref(), "No description");
            if ui.link("Edit").clicked() {
                let (n, v) = (name.to_string(), version.to_string());
                app.dialog = Some(Dialog::form("Edit description", vec![Field::new("Description", mv.description.clone().unwrap_or_default()).multiline().hint("Markdown supported")], "Save", move |app, vals| {
                    let d = vals[0].clone();
                    app.mutate_reload("Description saved", move |c| c.registry.update_model_version(&n, &v, Some(&d)));
                }));
            }
        });
        if let Some(tpl) = mv.tag(PROMPT_TEXT) {
            egui::CollapsingHeader::new(RichText::new("Template").size(16.0)).default_open(true).show(ui, |ui| w::code_block(ui, tpl, 300.0));
        }
        egui::CollapsingHeader::new(RichText::new("Tags").size(16.0)).default_open(true).show(ui, |ui| {
            let tags: Vec<(String, String)> = mv.tags.iter().filter(|t| !t.key.starts_with("mlflow.")).map(|t| (t.key.clone(), t.value.clone())).collect();
            let (mut set, mut del) = (None, None);
            tags_editor(ui, &tags, &mut app.registry.new_tag, &mut set, &mut del);
            if let Some((k, val)) = set {
                let (n, v) = (name.to_string(), version.to_string());
                app.mutate_reload("Tag saved", move |c| c.registry.set_model_version_tag(&n, &v, &ModelVersionTag::new(k, val)));
            }
            if let Some(k) = del {
                let (n, v) = (name.to_string(), version.to_string());
                app.mutate_reload("Tag deleted", move |c| c.registry.delete_model_version_tag(&n, &v, &k));
            }
        });
        egui::CollapsingHeader::new(RichText::new("Schema").size(16.0)).default_open(true).show(ui, |ui| match &app.registry.schema {
            Some(s) => w::code_block(ui, s, 300.0),
            None => w::secondary(ui, "No schema. Log the model with a signature (or input_example) to record one."),
        });
        w::about_row(ui, "Source", |ui| {
            ui.monospace(mv.source.as_deref().unwrap_or("-"));
        });
    });
    if let Some(r) = go {
        app.go(r);
    }
}
