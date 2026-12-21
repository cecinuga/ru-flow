//! Experiment runs page: table view and chart view (MLflow's "Runs" tab).

use crate::app::{App, Dialog, Loadable, Route, RunTab};
use crate::pages::charts;
use crate::theme::run_color;
use crate::widgets::{self as w, pal};
use egui::{RichText, Ui};
use egui_extras::{Column, TableBuilder};
use ruflow_core::entities::{DatasetSummary, MetricWithRunId, Run, ViewType};
use ruflow_core::store::{SearchLoggedModels, SearchRuns};
use ruflow_core::{tags, util};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum View {
    #[default]
    Table,
    Chart,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum TimeRange {
    #[default]
    All,
    Hour,
    Day,
    Week,
    Month,
    Year,
}

impl TimeRange {
    fn label(self) -> &'static str {
        match self {
            TimeRange::All => "All time",
            TimeRange::Hour => "Last hour",
            TimeRange::Day => "Last 24 hours",
            TimeRange::Week => "Last 7 days",
            TimeRange::Month => "Last 30 days",
            TimeRange::Year => "Last year",
        }
    }
    fn ms(self) -> Option<i64> {
        let h = 3_600_000;
        match self {
            TimeRange::All => None,
            TimeRange::Hour => Some(h),
            TimeRange::Day => Some(24 * h),
            TimeRange::Week => Some(7 * 24 * h),
            TimeRange::Month => Some(30 * 24 * h),
            TimeRange::Year => Some(365 * 24 * h),
        }
    }
}

pub struct State {
    pub exp: String,
    pub runs: Loadable<Vec<Run>>,
    pub next_token: Option<String>,
    pub filter: String,
    pub deleted: bool,
    pub time_range: TimeRange,
    pub datasets: Vec<DatasetSummary>,
    pub dataset_filter: BTreeSet<String>,
    /// (order key, ascending)
    pub sort: (String, bool),
    pub columns: BTreeSet<String>,
    pub selected: BTreeSet<String>,
    pub expanded: HashSet<String>,
    pub view: View,
    pub hidden: HashSet<String>,
    pub charts: BTreeMap<String, Loadable<Vec<MetricWithRunId>>>,
    pub chart_runs: Vec<String>,
    pub chart_search: String,
    pub model_names: HashMap<String, String>,
}

impl Default for State {
    fn default() -> Self {
        State {
            exp: String::new(),
            runs: Loadable::Idle,
            next_token: None,
            filter: String::new(),
            deleted: false,
            time_range: TimeRange::All,
            datasets: vec![],
            dataset_filter: BTreeSet::new(),
            sort: ("attributes.start_time".into(), false),
            columns: BTreeSet::new(),
            selected: BTreeSet::new(),
            expanded: HashSet::new(),
            view: View::Table,
            hidden: HashSet::new(),
            charts: BTreeMap::new(),
            chart_runs: vec![],
            chart_search: String::new(),
            model_names: HashMap::new(),
        }
    }
}

const PAGE: usize = 100;
/// Like MLflow, only the first runs are plotted by default (the rest can be toggled on).
const DEFAULT_VISIBLE: usize = 10;

fn quote_key(k: &str) -> String {
    if k.chars().all(|c| c.is_alphanumeric() || c == '_') {
        k.to_string()
    } else {
        format!("`{k}`")
    }
}

/// Plain text searches run names (MLflow's quick search); anything else is
/// a filter expression like `metrics.rmse < 1 and params.model = "tree"`.
fn quick(text: &str) -> Option<String> {
    w::quick_filter(text, "attributes.run_name", |f| {
        ruflow_core::search::parse_run_filter(f).is_ok()
    })
}

fn request(st: &State, token: Option<String>) -> SearchRuns {
    let mut parts = vec![];
    // An incomplete expression is only sent on Enter: then the server's
    // error message tells the user what's wrong.
    let filter = quick(&st.filter).unwrap_or_else(|| st.filter.trim().to_string());
    if !filter.is_empty() {
        parts.push(filter);
    }
    if let Some(ms) = st.time_range.ms() {
        parts.push(format!("attributes.start_time >= {}", util::now_ms() - ms));
    }
    if !st.dataset_filter.is_empty() {
        let names: Vec<String> = st
            .dataset_filter
            .iter()
            .map(|n| format!("'{}'", n.replace('\'', "\\'")))
            .collect();
        parts.push(format!("dataset.name IN ({})", names.join(", ")));
    }
    let (key, asc) = &st.sort;
    let order = if let Some((prefix, name)) = key.split_once('.') {
        format!(
            "{prefix}.{} {}",
            quote_key(name),
            if *asc { "ASC" } else { "DESC" }
        )
    } else {
        format!("{key} {}", if *asc { "ASC" } else { "DESC" })
    };
    SearchRuns {
        experiment_ids: vec![st.exp.clone()],
        filter: parts.join(" AND "),
        view: if st.deleted {
            ViewType::DeletedOnly
        } else {
            ViewType::ActiveOnly
        },
        max_results: Some(PAGE),
        order_by: vec![order],
        page_token: token,
    }
}

pub fn enter(app: &mut App, exp: &str) {
    if app.runs.exp != exp {
        app.runs = State {
            exp: exp.to_string(),
            ..Default::default()
        };
    }
    fetch(app);
}

pub fn fetch(app: &mut App) {
    let req = request(&app.runs, None);
    if app.runs.runs.is_idle() {
        app.runs.runs = Loadable::Loading;
    }
    let exp = app.runs.exp.clone();
    app.load(
        move |c| {
            let page = c.tracking.search_runs(&req)?;
            let datasets = c
                .tracking
                .search_datasets(std::slice::from_ref(&exp))
                .unwrap_or_default();
            let models = c
                .tracking
                .search_logged_models(&SearchLoggedModels {
                    experiment_ids: vec![exp],
                    max_results: Some(1000),
                    ..Default::default()
                })
                .map(|p| p.items)
                .unwrap_or_default();
            Ok((page, datasets, models))
        },
        |app, r| {
            let st = &mut app.runs;
            match r {
                Loadable::Ready((page, datasets, models)) => {
                    st.next_token = page.next_page_token;
                    st.datasets = datasets;
                    st.model_names = models
                        .into_iter()
                        .map(|m| (m.info.model_id, m.info.name))
                        .collect();
                    let ids: HashSet<String> =
                        page.items.iter().map(|r| r.info.run_id.clone()).collect();
                    st.selected.retain(|id| ids.contains(id));
                    if st.hidden.is_empty() {
                        st.hidden = page
                            .items
                            .iter()
                            .skip(DEFAULT_VISIBLE)
                            .map(|r| r.info.run_id.clone())
                            .collect();
                    }
                    st.runs = Loadable::Ready(page.items);
                    st.charts.clear();
                    st.chart_runs.clear();
                }
                other => {
                    st.runs = match other {
                        Loadable::Failed(e) => Loadable::Failed(e),
                        _ => Loadable::Loading,
                    }
                }
            }
        },
    );
}

fn load_more(app: &mut App) {
    let Some(token) = app.runs.next_token.take() else {
        return;
    };
    let req = request(&app.runs, Some(token));
    app.load(
        move |c| c.tracking.search_runs(&req),
        |app, r| {
            if let Loadable::Ready(page) = r {
                app.runs.next_token = page.next_page_token;
                if let Some(list) = app.runs.runs.ready_mut() {
                    list.extend(page.items);
                }
                app.runs.charts.clear();
            } else if let Loadable::Failed(e) = r {
                app.toast_err(e);
            }
        },
    );
}

/// Load sampled metric histories for the visible runs (one bulk request per metric).
fn ensure_charts(app: &mut App) {
    let Some(runs) = app.runs.runs.ready() else {
        return;
    };
    let visible: Vec<String> = runs
        .iter()
        .map(|r| r.info.run_id.clone())
        .filter(|id| !app.runs.hidden.contains(id))
        .take(100)
        .collect();
    if visible == app.runs.chart_runs && !app.runs.charts.is_empty() {
        return;
    }
    let keys: BTreeSet<String> = runs
        .iter()
        .flat_map(|r| r.data.metrics.iter().map(|m| m.key.clone()))
        .collect();
    app.runs.chart_runs = visible.clone();
    app.runs.charts.clear();
    for key in keys {
        app.runs.charts.insert(key.clone(), Loadable::Loading);
        let ids = visible.clone();
        let k = key.clone();
        app.load(
            move |c| {
                if ids.is_empty() {
                    return Ok(vec![]);
                }
                c.tracking
                    .get_metric_history_bulk_interval(&ids, &k, None, None, Some(320))
            },
            move |app, r| {
                app.runs.charts.insert(key, r);
            },
        );
    }
}

pub fn new_run_snippet(app: &App, exp: &str) -> String {
    let uri = app
        .served
        .map(|a| format!("http://{a}"))
        .unwrap_or_else(|| app.client.tracking_uri.clone());
    format!(
        "# Python (unchanged MLflow client)\nimport mlflow\nmlflow.set_tracking_uri(\"{uri}\")\nmlflow.set_experiment(experiment_id=\"{exp}\")\n\nwith mlflow.start_run():\n    mlflow.log_param(\"lr\", 0.01)\n    mlflow.log_metric(\"loss\", 0.42, step=1)\n\n// Rust (ruflow-client)\nlet c = ruflow_client::MlflowClient::new(Some(\"{uri}\"))?;\nlet run = c.start_run(\"{exp}\", None)?;\nrun.log_param(\"lr\", 0.01)?;\nrun.log_metric(\"loss\", 0.42, Some(1))?;"
    )
}

pub fn ui(app: &mut App, ui: &mut Ui, exp: &str) {
    let p = pal(ui);
    // breadcrumb + title
    if w::breadcrumbs(ui, &["Experiments", &app.exp_name(exp)]) == Some(0) {
        app.current_exp = None;
        app.go(Route::Experiments);
        return;
    }
    ui.horizontal(|ui| {
        w::page_title(ui, "☰", "Runs");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.menu_button("⋯", |ui| {
                if ui.button("Rename experiment").clicked() {
                    let id = exp.to_string();
                    let cur = app.exp_name(exp);
                    app.dialog = Some(Dialog::form(
                        "Rename Experiment",
                        vec![crate::app::Field::new("New name", cur)],
                        "Save",
                        move |app, v| {
                            let name = v[0].clone();
                            app.exp_cache.clear();
                            app.mutate_reload("Experiment renamed", move |c| {
                                c.tracking.rename_experiment(&id, &name)
                            });
                        },
                    ));
                }
                if ui.button("Delete experiment").clicked() {
                    let id = exp.to_string();
                    app.dialog = Some(Dialog::confirm(
                        "Delete Experiment",
                        "Delete this experiment and all its runs?",
                        "Delete",
                        move |app| {
                            app.mutate(
                                "Experiment deleted",
                                move |c| c.tracking.delete_experiment(&id),
                                |app, _| {
                                    app.current_exp = None;
                                    app.exp_cache.clear();
                                    app.exps.list = Loadable::Idle;
                                    app.go(Route::Experiments);
                                },
                            );
                        },
                    ));
                }
            });
        });
    });
    ui.add_space(6.0);
    ui.separator();

    // toolbar
    let mut refetch = false;
    let mut search_typed = false;
    ui.horizontal_wrapped(|ui| {
        for (v, icon, tip) in [
            (View::Table, "☰", "Table view"),
            (View::Chart, "📈", "Chart view"),
        ] {
            if ui
                .selectable_label(app.runs.view == v, RichText::new(icon).size(15.0))
                .on_hover_text(tip)
                .clicked()
            {
                app.runs.view = v;
            }
        }
        ui.add_space(4.0);
        if w::search_box(
            ui,
            &mut app.runs.filter,
            "Search runs by name, or metrics.rmse < 1 and params.model = \"tree\"",
            330.0,
        ) && (w::search_submitted(ui) || quick(&app.runs.filter).is_some())
        {
            search_typed = true;
        }
        let mut tr = app.runs.time_range;
        egui::ComboBox::from_id_salt("time-range")
            .selected_text(format!("◷ {}", tr.label()))
            .show_ui(ui, |ui| {
                for t in [
                    TimeRange::All,
                    TimeRange::Hour,
                    TimeRange::Day,
                    TimeRange::Week,
                    TimeRange::Month,
                    TimeRange::Year,
                ] {
                    ui.selectable_value(&mut tr, t, t.label());
                }
            });
        if tr != app.runs.time_range {
            app.runs.time_range = tr;
            refetch = true;
        }
        let mut deleted = app.runs.deleted;
        egui::ComboBox::from_id_salt("run-state")
            .selected_text(if deleted {
                "State: Deleted"
            } else {
                "State: Active"
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut deleted, false, "Active");
                ui.selectable_value(&mut deleted, true, "Deleted");
            });
        if deleted != app.runs.deleted {
            app.runs.deleted = deleted;
            app.runs.selected.clear();
            refetch = true;
        }
        let ds_label = if app.runs.dataset_filter.is_empty() {
            "Datasets".to_string()
        } else {
            format!("Datasets ({})", app.runs.dataset_filter.len())
        };
        ui.menu_button(ds_label, |ui| {
            let names: BTreeSet<String> =
                app.runs.datasets.iter().map(|d| d.name.clone()).collect();
            if names.is_empty() {
                ui.label("No datasets logged");
            }
            for n in names {
                let mut on = app.runs.dataset_filter.contains(&n);
                if ui.checkbox(&mut on, &n).changed() {
                    if on {
                        app.runs.dataset_filter.insert(n);
                    } else {
                        app.runs.dataset_filter.remove(&n);
                    }
                    refetch = true;
                }
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("+ New run").clicked() {
                let code = new_run_snippet(app, exp);
                app.dialog = Some(Dialog::info(
                    "New run",
                    "Runs are created by your training code. Log to this experiment with:",
                    code,
                ));
            }
        });
    });
    ui.horizontal(|ui| {
        let keys = all_keys(app.runs.runs.ready());
        let sort_label = sort_label(&app.runs.sort.0);
        ui.menu_button(format!("⇅ Sort: {sort_label}"), |ui| {
            let mut opts = vec![
                ("attributes.start_time".to_string(), "Created".to_string()),
                ("attributes.run_name".to_string(), "Run Name".to_string()),
                ("attributes.end_time".to_string(), "Finished".to_string()),
            ];
            opts.extend(
                keys.0
                    .iter()
                    .map(|k| (format!("metrics.{k}"), format!("metrics.{k}"))),
            );
            opts.extend(
                keys.1
                    .iter()
                    .map(|k| (format!("params.{k}"), format!("params.{k}"))),
            );
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    for (k, label) in opts {
                        if ui.selectable_label(app.runs.sort.0 == k, label).clicked() {
                            app.runs.sort.0 = k;
                            refetch = true;
                        }
                    }
                });
            ui.separator();
            let mut asc = app.runs.sort.1;
            ui.horizontal(|ui| {
                ui.selectable_value(&mut asc, true, "↑ Ascending");
                ui.selectable_value(&mut asc, false, "↓ Descending");
            });
            if asc != app.runs.sort.1 {
                app.runs.sort.1 = asc;
                refetch = true;
            }
        });
        if app.runs.view == View::Table {
            ui.menu_button("▥ Columns", |ui| {
                egui::ScrollArea::vertical()
                    .max_height(360.0)
                    .show(ui, |ui| {
                        for (group, list) in
                            [("metrics", &keys.0), ("params", &keys.1), ("tags", &keys.2)]
                        {
                            if list.is_empty() {
                                continue;
                            }
                            ui.label(
                                RichText::new(group.to_uppercase())
                                    .small()
                                    .color(p.text_secondary),
                            );
                            for k in list {
                                let col = format!("{group}.{k}");
                                let mut on = app.runs.columns.contains(&col);
                                if ui.checkbox(&mut on, k).changed() {
                                    if on {
                                        app.runs.columns.insert(col);
                                    } else {
                                        app.runs.columns.remove(&col);
                                    }
                                }
                            }
                        }
                    });
            });
        }
        let sel: Vec<String> = app.runs.selected.iter().cloned().collect();
        if !sel.is_empty() {
            ui.separator();
            ui.label(format!("{} selected", sel.len()));
            if ui
                .add_enabled(sel.len() >= 2, egui::Button::new("Compare"))
                .clicked()
            {
                app.go(Route::Compare {
                    exp: exp.to_string(),
                    runs: sel.clone(),
                });
                return;
            }
            if app.runs.deleted {
                if ui.button("Restore").clicked() {
                    let ids = sel.clone();
                    app.runs.selected.clear();
                    app.mutate_reload(format!("Restored {} run(s)", ids.len()), move |c| {
                        ids.iter().try_for_each(|id| c.tracking.restore_run(id))
                    });
                }
            } else if ui.button("Delete").clicked() {
                let ids = sel.clone();
                app.dialog = Some(Dialog::confirm(
                    "Delete runs",
                    &format!("Delete {} run(s)?", ids.len()),
                    "Delete",
                    move |app| {
                        app.runs.selected.clear();
                        app.mutate_reload(format!("Deleted {} run(s)", ids.len()), move |c| {
                            ids.iter().try_for_each(|id| c.tracking.delete_run(id))
                        });
                    },
                ));
            }
        }
    });
    if refetch {
        app.runs.runs = Loadable::Loading;
        app.runs.hidden.clear();
        fetch(app);
    } else if search_typed {
        // Search as you type: keep showing the current runs until the new
        // ones arrive (no spinner flashing on every pause), and reload() so
        // answers to older, slower queries are dropped.
        app.runs.hidden.clear();
        app.reload();
    }
    ui.add_space(6.0);

    let Some(runs) = app.runs.runs.show(ui, "runs") else {
        return;
    };
    let runs = runs.clone();
    let footer_h = 28.0;
    let avail = ui.available_height() - footer_h;
    ui.allocate_ui(egui::vec2(ui.available_width(), avail), |ui| {
        if runs.is_empty() {
            w::empty_state(ui, "No runs", "No runs match the current filters. Log a run to this experiment, or clear the search.");
        } else if app.runs.view == View::Table {
            table(app, ui, &runs);
        } else {
            ensure_charts(app);
            chart_view(app, ui, &runs);
        }
    });
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{} matching runs", runs.len())).strong());
        if app.runs.next_token.is_some() && ui.button("Load more").clicked() {
            load_more(app);
        }
    });
}

fn sort_label(k: &str) -> String {
    match k {
        "attributes.start_time" => "Created".into(),
        "attributes.run_name" => "Run Name".into(),
        "attributes.end_time" => "Finished".into(),
        other => other.to_string(),
    }
}

/// (metric keys, param keys, user tag keys)
fn all_keys(runs: Option<&Vec<Run>>) -> (BTreeSet<String>, BTreeSet<String>, BTreeSet<String>) {
    let mut out = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    for r in runs.into_iter().flatten() {
        out.0.extend(r.data.metrics.iter().map(|m| m.key.clone()));
        out.1.extend(r.data.params.iter().map(|m| m.key.clone()));
        out.2.extend(
            r.data
                .tags
                .iter()
                .filter(|t| !t.key.starts_with("mlflow."))
                .map(|m| m.key.clone()),
        );
    }
    out
}

/// Parent runs first, each followed by its (expanded) children, like MLflow's nested runs.
fn ordered_rows<'a>(runs: &'a [Run], expanded: &HashSet<String>) -> Vec<(&'a Run, usize, usize)> {
    let ids: HashSet<&str> = runs.iter().map(|r| r.info.run_id.as_str()).collect();
    let mut children: HashMap<&str, Vec<&Run>> = HashMap::new();
    let mut roots = vec![];
    for r in runs {
        match r.tag(tags::PARENT_RUN_ID) {
            Some(p) if ids.contains(p) => children.entry(p).or_default().push(r),
            _ => roots.push(r),
        }
    }
    let mut out = vec![];
    fn walk<'a>(
        r: &'a Run,
        depth: usize,
        children: &HashMap<&str, Vec<&'a Run>>,
        expanded: &HashSet<String>,
        out: &mut Vec<(&'a Run, usize, usize)>,
    ) {
        let kids = children
            .get(r.info.run_id.as_str())
            .map(|v| v.len())
            .unwrap_or(0);
        out.push((r, depth, kids));
        if kids > 0 && expanded.contains(&r.info.run_id) {
            for c in &children[r.info.run_id.as_str()] {
                walk(c, depth + 1, children, expanded, out);
            }
        }
    }
    for r in roots {
        walk(r, 0, &children, expanded, &mut out);
    }
    out
}

fn source_name(r: &Run) -> String {
    let s = r.tag(tags::SOURCE_NAME).unwrap_or("-");
    s.rsplit(['/', '\\']).next().unwrap_or(s).to_string()
}

fn table(app: &mut App, ui: &mut Ui, runs: &[Run]) {
    let p = pal(ui);
    let rows = ordered_rows(runs, &app.runs.expanded);
    let cols: Vec<String> = app.runs.columns.iter().cloned().collect();
    let mut go: Option<Route> = None;
    let mut toggle_expand: Option<String> = None;
    let now = util::now_ms();
    let all_sel = !runs.is_empty()
        && runs
            .iter()
            .all(|r| app.runs.selected.contains(&r.info.run_id));
    let mut tb = TableBuilder::new(ui)
        .id_salt("runs-table")
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .auto_shrink([false, false])
        .column(Column::exact(28.0))
        .column(
            Column::initial(190.0)
                .at_least(100.0)
                .resizable(true)
                .clip(true),
        )
        .column(Column::initial(140.0).resizable(true).clip(true))
        .column(Column::initial(250.0).resizable(true).clip(true))
        .column(Column::initial(80.0).resizable(true))
        .column(Column::initial(110.0).resizable(true).clip(true))
        .column(Column::initial(110.0).resizable(true).clip(true));
    for _ in &cols {
        tb = tb.column(Column::initial(110.0).resizable(true).clip(true));
    }
    tb.column(Column::remainder())
        .header(32.0, |mut h| {
            h.col(|ui| {
                let mut v = all_sel;
                if ui.checkbox(&mut v, "").changed() {
                    app.runs.selected = if v {
                        runs.iter().map(|r| r.info.run_id.clone()).collect()
                    } else {
                        BTreeSet::new()
                    };
                }
            });
            for t in [
                "Run Name", "Created", "Dataset", "Duration", "Source", "Models",
            ] {
                h.col(|ui| {
                    ui.label(RichText::new(t).strong());
                });
            }
            for c in &cols {
                h.col(|ui| {
                    ui.label(RichText::new(c.split_once('.').map(|x| x.1).unwrap_or(c)).strong())
                        .on_hover_text(c);
                });
            }
            h.col(|_| {});
        })
        .body(|body| {
            body.rows(32.0, rows.len(), |mut row| {
                let (r, depth, kids) = rows[row.index()];
                let id = &r.info.run_id;
                row.col(|ui| {
                    let mut v = app.runs.selected.contains(id);
                    if ui.checkbox(&mut v, "").changed() {
                        if v {
                            app.runs.selected.insert(id.clone());
                        } else {
                            app.runs.selected.remove(id);
                        }
                    }
                });
                row.col(|ui| {
                    ui.add_space(depth as f32 * 16.0);
                    if kids > 0 {
                        let open = app.runs.expanded.contains(id);
                        if ui
                            .small_button(if open { "▾" } else { "▸" })
                            .on_hover_text(format!("{kids} child run(s)"))
                            .clicked()
                        {
                            toggle_expand = Some(id.clone());
                        }
                    }
                    w::color_dot(ui, run_color(id));
                    if w::link(ui, r.display_name()).clicked() {
                        go = Some(Route::Run {
                            run: id.clone(),
                            tab: RunTab::Overview,
                        });
                    }
                });
                row.col(|ui| {
                    w::status_icon(ui, &r.info.status)
                        .on_hover_text(w::status_text(&r.info.status));
                    ui.label(
                        r.info
                            .start_time
                            .map(|t| util::time_ago(t, now))
                            .unwrap_or_default(),
                    )
                    .on_hover_text(w::fmt_ts(r.info.start_time));
                });
                row.col(|ui| {
                    if let Some(d) = r.inputs.dataset_inputs.first() {
                        ui.label(
                            RichText::new(format!("▦ {} ({})", d.dataset.name, d.dataset.digest))
                                .color(p.link),
                        );
                        if let Some(ctx) = d.context() {
                            w::chip(ui, capitalize(ctx));
                        }
                        if r.inputs.dataset_inputs.len() > 1 {
                            w::chip(ui, format!("+{}", r.inputs.dataset_inputs.len() - 1));
                        }
                    } else {
                        ui.label("-");
                    }
                });
                row.col(|ui| {
                    let d = match (r.info.start_time, r.info.end_time) {
                        (Some(s), Some(e)) => util::human_duration(e - s),
                        (Some(s), None) if r.info.status == "RUNNING" => {
                            util::human_duration(now - s)
                        }
                        _ => "-".into(),
                    };
                    ui.label(d);
                });
                row.col(|ui| {
                    ui.label(format!("🗋 {}", source_name(r)))
                        .on_hover_text(r.tag(tags::SOURCE_NAME).unwrap_or(""));
                });
                row.col(|ui| {
                    let outs = &r.outputs.model_outputs;
                    if let Some(m) = outs.first() {
                        let name = app
                            .runs
                            .model_names
                            .get(&m.model_id)
                            .cloned()
                            .unwrap_or_else(|| m.model_id.clone());
                        if w::link(ui, format!("⛭ {name}")).clicked() {
                            go = Some(Route::LoggedModel {
                                id: m.model_id.clone(),
                            });
                        }
                        if outs.len() > 1 {
                            w::chip(ui, format!("+{}", outs.len() - 1));
                        }
                    } else {
                        ui.label("-");
                    }
                });
                for c in &cols {
                    row.col(|ui| {
                        let (kind, key) = c.split_once('.').unwrap_or(("", c));
                        let v = match kind {
                            "metrics" => r.metric(key).map(|m| w::fmt_value(m.value)),
                            "params" => r.param(key).map(String::from),
                            _ => r.tag(key).map(String::from),
                        };
                        ui.label(v.unwrap_or_else(|| "-".into()));
                    });
                }
                row.col(|_| {});
            });
        });
    if let Some(id) = toggle_expand {
        if !app.runs.expanded.remove(&id) {
            app.runs.expanded.insert(id);
        }
    }
    if let Some(r) = go {
        app.go(r);
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn chart_view(app: &mut App, ui: &mut Ui, runs: &[Run]) {
    let exp = &app.runs.exp.clone();
    let p = pal(ui);
    let mut go = None;
    egui::Panel::left("chart-runs")
        .default_size(290.0)
        .min_size(220.0)
        .resizable(true)
        .frame(egui::Frame::new().inner_margin(egui::Margin {
            left: 0,
            right: 8,
            top: 0,
            bottom: 0,
        }))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("chart-run-list")
                .show(ui, |ui| {
                    for r in runs {
                        let id = &r.info.run_id;
                        ui.horizontal(|ui| {
                            let visible = !app.runs.hidden.contains(id);
                            let eye = if visible { "👁" } else { "◌" };
                            if ui
                                .small_button(eye)
                                .on_hover_text(if visible {
                                    "Hide from charts"
                                } else {
                                    "Show in charts"
                                })
                                .clicked()
                            {
                                if visible {
                                    app.runs.hidden.insert(id.clone());
                                } else {
                                    app.runs.hidden.remove(id);
                                }
                            }
                            w::color_dot(ui, run_color(id));
                            if w::link(ui, r.display_name()).clicked() {
                                go = Some(Route::Run {
                                    run: id.clone(),
                                    tab: RunTab::ModelMetrics,
                                });
                            }
                        });
                    }
                });
        });
    egui::CentralPanel::default()
        .frame(egui::Frame::new())
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                w::search_box(
                    ui,
                    &mut app.runs.chart_search,
                    "Search metric charts",
                    (ui.available_width() - 150.0).clamp(120.0, 500.0),
                );
                app.charts_per_row_picker(ui);
                app.chart_order_reset(ui, exp);
            });
            let per_row = app.prefs.charts_per_row;
            let names: HashMap<String, (String, egui::Color32)> = runs
                .iter()
                .map(|r| {
                    (
                        r.info.run_id.clone(),
                        (r.display_name().to_string(), run_color(&r.info.run_id)),
                    )
                })
                .collect();
            let q = app.runs.chart_search.to_lowercase();
            let keys: Vec<String> = app
                .runs
                .charts
                .keys()
                .filter(|k| k.to_lowercase().contains(&q))
                .cloned()
                .collect();
            let (mut system, mut model): (Vec<String>, Vec<String>) =
                keys.into_iter().partition(|k| k.starts_with("system/"));
            app.order_charts(exp, &mut model);
            app.order_charts(exp, &mut system);
            // a drop in one of the two grids, applied once drawing is done
            let mut moved: Option<(Vec<String>, charts::ChartMove)> = None;
            egui::ScrollArea::vertical()
                .id_salt("charts")
                .show(ui, |ui| {
                    for (title, keys) in [("Model metrics", model), ("System metrics", system)] {
                        egui::CollapsingHeader::new(
                            RichText::new(format!("{title} ({})", keys.len())).strong(),
                        )
                        .default_open(true)
                        .show(ui, |ui| {
                            if keys.is_empty() {
                                w::empty_state(
                                    ui,
                                    "No charts in this section",
                                    "Metrics logged by the visible runs show up here.",
                                );
                                return;
                            }
                            let latest: Vec<&Run> = runs
                                .iter()
                                .filter(|r| !app.runs.hidden.contains(&r.info.run_id))
                                .collect();
                            let grid_id = ("runs-charts", title);
                            let mv = charts::grid(ui, grid_id, &keys, per_row, |ui, key| {
                                let data = app.runs.charts.get(key);
                                match data {
                                    Some(Loadable::Ready(points)) => {
                                        charts::metric_chart(ui, key, points, &names, &latest)
                                    }
                                    Some(Loadable::Failed(e)) => w::error_row(ui, e),
                                    _ => {
                                        ui.spinner();
                                    }
                                }
                            });
                            if let Some(mv) = mv {
                                moved = Some((keys.clone(), mv));
                            }
                        });
                    }
                });
            if let Some((shown, mv)) = moved {
                app.apply_chart_move(exp, &shown, Some(mv));
            }
            let _ = p;
        });
    if let Some(r) = go {
        app.go(r);
    }
}
