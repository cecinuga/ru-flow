//! App shell: state, navigation, background jobs, sidebar, dialogs and toasts.

use crate::pages::{compare, experiments, judges, logged_models, registry, run, runs, traces};
use crate::theme;
use crate::widgets::{self as w, pal};
use crate::worker::{Apply, Worker};
use egui::{Align2, Color32, CornerRadius, Frame, Margin, RichText, Stroke, Ui};
use ruflow_client::{MlflowClient, MlflowSchema};
use ruflow_core::entities::Experiment;
use std::collections::HashMap;
use std::net::SocketAddr;

// ---------------------------------------------------------------------------
// async data
// ---------------------------------------------------------------------------

/// The life cycle of a piece of remote data.
#[derive(Default)]
pub enum Loadable<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Loadable<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Loadable::Ready(t) => Some(t),
            _ => None,
        }
    }
    pub fn ready_mut(&mut self) -> Option<&mut T> {
        match self {
            Loadable::Ready(t) => Some(t),
            _ => None,
        }
    }
    pub fn is_idle(&self) -> bool {
        matches!(self, Loadable::Idle)
    }
    /// Show a spinner / error for non-ready states; returns the value when ready.
    pub fn show(&self, ui: &mut Ui, what: &str) -> Option<&T> {
        match self {
            Loadable::Ready(t) => Some(t),
            Loadable::Failed(e) => {
                w::error_row(ui, e);
                None
            }
            _ => {
                w::spinner_row(ui, what);
                None
            }
        }
    }
}

impl<T> From<ruflow_core::Result<T>> for Loadable<T> {
    fn from(r: ruflow_core::Result<T>) -> Self {
        match r {
            Ok(v) => Loadable::Ready(v),
            Err(e) => Loadable::Failed(e.message),
        }
    }
}

// ---------------------------------------------------------------------------
// routes
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RunTab {
    #[default]
    Overview,
    ModelMetrics,
    SystemMetrics,
    Traces,
    Artifacts,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Route {
    Experiments,
    Runs { exp: String },
    LoggedModels { exp: String },
    LoggedModel { id: String },
    Traces { exp: String },
    Judges { exp: String },
    Run { run: String, tab: RunTab },
    Compare { exp: String, runs: Vec<String> },
    Registry,
    Model { name: String },
    ModelVersion { name: String, version: String },
    Prompts,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    ModelTraining,
    GenAi,
}

// ---------------------------------------------------------------------------
// dialogs
// ---------------------------------------------------------------------------

pub struct Field {
    pub label: String,
    pub value: String,
    pub multiline: bool,
    pub hint: String,
}

impl Field {
    pub fn new(label: &str, value: impl Into<String>) -> Self {
        Field {
            label: label.into(),
            value: value.into(),
            multiline: false,
            hint: String::new(),
        }
    }
    pub fn multiline(mut self) -> Self {
        self.multiline = true;
        self
    }
    pub fn hint(mut self, h: &str) -> Self {
        self.hint = h.into();
        self
    }
}

pub type OnOk = Box<dyn FnOnce(&mut App, Vec<String>)>;

/// One generic modal: a title, optional text, some fields, and an OK action.
pub struct Dialog {
    pub title: String,
    pub body: String,
    pub code: Option<String>,
    pub fields: Vec<Field>,
    pub ok_label: String,
    pub danger: bool,
    pub on_ok: Option<OnOk>,
}

impl Dialog {
    pub fn form(
        title: &str,
        fields: Vec<Field>,
        ok: &str,
        on_ok: impl FnOnce(&mut App, Vec<String>) + 'static,
    ) -> Self {
        Dialog {
            title: title.into(),
            body: String::new(),
            code: None,
            fields,
            ok_label: ok.into(),
            danger: false,
            on_ok: Some(Box::new(on_ok)),
        }
    }
    pub fn confirm(
        title: &str,
        body: &str,
        ok: &str,
        on_ok: impl FnOnce(&mut App) + 'static,
    ) -> Self {
        Dialog {
            title: title.into(),
            body: body.into(),
            code: None,
            fields: vec![],
            ok_label: ok.into(),
            danger: true,
            on_ok: Some(Box::new(move |app, _| on_ok(app))),
        }
    }
    pub fn info(title: &str, body: &str, code: String) -> Self {
        Dialog {
            title: title.into(),
            body: body.into(),
            code: Some(code),
            fields: vec![],
            ok_label: "Close".into(),
            danger: false,
            on_ok: None,
        }
    }
}

struct Toast {
    text: String,
    error: bool,
    until: f64,
}

// ---------------------------------------------------------------------------
// the app
// ---------------------------------------------------------------------------

pub struct App {
    pub client: MlflowClient,
    pub served: Option<SocketAddr>,
    /// The code on the Settings page, built once instead of in every frame.
    connect_code: String,
    pub worker: Worker<App>,
    pub route: Route,
    back: Vec<Route>,
    /// Navigation generation: results of loads started for an older page are dropped.
    pub nav: u64,
    pub dark: bool,
    /// Saved UI preferences (charts per row, ...); see `prefs.rs`.
    pub prefs: crate::prefs::Prefs,
    pub mode: Mode,
    toasts: Vec<Toast>,
    pub current_exp: Option<String>,
    pub exp_cache: HashMap<String, Experiment>,
    pub dialog: Option<Dialog>,
    pub exps: experiments::State,
    pub runs: runs::State,
    pub run: run::State,
    pub compare: compare::State,
    pub registry: registry::State,
    pub lm: logged_models::State,
    pub traces: traces::State,
    pub judges: judges::State,
    tour: Option<crate::tour::Tour>,
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        client: MlflowClient,
        served: Option<SocketAddr>,
    ) -> Self {
        // Dark is the default theme; `RUFLOW_THEME=light` starts in light mode.
        let dark = std::env::var("RUFLOW_THEME")
            .map(|t| !t.eq_ignore_ascii_case("light"))
            .unwrap_or(true);
        theme::install_fonts(&cc.egui_ctx);
        theme::apply(&cc.egui_ctx, dark);
        egui_extras::install_image_loaders(&cc.egui_ctx);
        let tour = crate::tour::Tour::from_env();
        let connect_code = match served {
            Some(a) => crate::snippets::connect(&format!("http://{a}")),
            None => crate::snippets::connect(&client.tracking_uri),
        };
        let mut app = App {
            client,
            served,
            connect_code,
            worker: Worker::new(2, cc.egui_ctx.clone()),
            route: Route::Experiments,
            back: vec![],
            nav: 0,
            dark,
            prefs: crate::prefs::Prefs::load(),
            mode: Mode::ModelTraining,
            toasts: vec![],
            current_exp: None,
            exp_cache: HashMap::new(),
            dialog: None,
            exps: Default::default(),
            runs: Default::default(),
            run: Default::default(),
            compare: Default::default(),
            registry: Default::default(),
            lm: Default::default(),
            traces: Default::default(),
            judges: Default::default(),
            tour,
        };
        app.enter();
        app
    }

    // ----- navigation -----

    pub fn go(&mut self, r: Route) {
        if r != self.route {
            let prev = std::mem::replace(&mut self.route, r);
            self.back.push(prev);
            if self.back.len() > 50 {
                self.back.remove(0);
            }
        }
        self.enter();
    }

    /// Replace the route without adding a history entry (tabs, view toggles).
    pub fn switch(&mut self, r: Route) {
        self.route = r;
        self.enter();
    }

    pub fn go_back(&mut self) {
        if let Some(r) = self.back.pop() {
            self.route = r;
            self.enter();
        }
    }

    fn enter(&mut self) {
        self.nav += 1;
        match self.route.clone() {
            Route::Experiments => experiments::enter(self),
            Route::Runs { exp } => {
                self.current_exp = Some(exp.clone());
                runs::enter(self, &exp);
            }
            Route::LoggedModels { exp } => {
                self.current_exp = Some(exp.clone());
                logged_models::enter_list(self, &exp);
            }
            Route::LoggedModel { id } => logged_models::enter_detail(self, &id),
            Route::Traces { exp } => {
                self.current_exp = Some(exp.clone());
                traces::enter(self, &exp);
            }
            Route::Judges { exp } => {
                self.current_exp = Some(exp.clone());
                judges::enter(self, &exp);
            }
            Route::Run { run, tab } => run::enter(self, &run, tab),
            Route::Compare { exp, runs } => {
                self.current_exp = Some(exp);
                compare::enter(self, &runs);
            }
            Route::Registry => registry::enter_list(self, false),
            Route::Prompts => registry::enter_list(self, true),
            Route::Model { name } => registry::enter_model(self, &name),
            Route::ModelVersion { name, version } => registry::enter_version(self, &name, &version),
            Route::Settings => {}
        }
        if let Some(e) = self.current_exp.clone() {
            self.ensure_experiment(&e);
        }
    }

    /// Reload the current page's data, keeping its UI state.
    pub fn reload(&mut self) {
        self.enter();
    }

    pub fn ensure_experiment(&mut self, id: &str) {
        if self.exp_cache.contains_key(id) {
            return;
        }
        let id = id.to_string();
        let c = self.client.clone();
        self.worker.spawn(move || {
            let r = c.tracking.get_experiment(&id);
            Box::new(move |app: &mut App| {
                if let Ok(e) = r {
                    app.exp_cache.insert(e.experiment_id.clone(), e);
                }
            })
        });
    }

    /// What Python has to connect to, to see the data of this app.
    pub fn address(&self) -> String {
        match self.served {
            Some(a) => format!("http://{a}"),
            None => self.client.tracking_uri.clone(),
        }
    }

    pub fn exp_name(&self, id: &str) -> String {
        self.exp_cache
            .get(id)
            .map(|e| e.name.clone())
            .unwrap_or_else(|| format!("Experiment {id}"))
    }

    // ----- background jobs -----

    /// Load data for the current page; the result is dropped if the user navigated away.
    pub fn load<T: Send + 'static>(
        &mut self,
        f: impl FnOnce(&MlflowClient) -> ruflow_core::Result<T> + Send + 'static,
        set: impl FnOnce(&mut App, Loadable<T>) + Send + 'static,
    ) {
        let c = self.client.clone();
        let nav = self.nav;
        self.worker.spawn(move || {
            let r = f(&c);
            let apply: Apply<App> = Box::new(move |app: &mut App| {
                if app.nav == nav {
                    set(app, r.into());
                }
            });
            apply
        });
    }

    /// Run a mutation; toast the outcome, then call `then` on success.
    pub fn mutate<T: Send + 'static>(
        &mut self,
        ok_msg: impl Into<String>,
        f: impl FnOnce(&MlflowClient) -> ruflow_core::Result<T> + Send + 'static,
        then: impl FnOnce(&mut App, T) + Send + 'static,
    ) {
        let c = self.client.clone();
        let msg = ok_msg.into();
        self.worker.spawn(move || {
            let r = f(&c);
            let apply: Apply<App> = Box::new(move |app: &mut App| match r {
                Ok(v) => {
                    if !msg.is_empty() {
                        app.toast(msg);
                    }
                    then(app, v);
                }
                Err(e) => app.toast_err(e.message),
            });
            apply
        });
    }

    /// Mutation followed by a reload of the current page.
    pub fn mutate_reload<T: Send + 'static>(
        &mut self,
        ok_msg: impl Into<String>,
        f: impl FnOnce(&MlflowClient) -> ruflow_core::Result<T> + Send + 'static,
    ) {
        self.mutate(ok_msg, f, |app, _| app.reload());
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.toasts.push(Toast {
            text: text.into(),
            error: false,
            until: 0.0,
        });
    }

    pub fn toast_err(&mut self, text: impl Into<String>) {
        self.toasts.push(Toast {
            text: text.into(),
            error: true,
            until: 0.0,
        });
    }

    pub fn busy(&self) -> bool {
        self.worker.busy()
    }

    /// Order chart `keys` by experiment `exp`'s saved layout.
    pub fn order_charts(&self, exp: &str, keys: &mut [String]) {
        self.prefs.order_charts(exp, keys);
    }

    /// Apply (and save) a drag-and-drop from a chart grid that showed `shown`.
    pub fn apply_chart_move(
        &mut self,
        exp: &str,
        shown: &[String],
        mv: Option<crate::pages::charts::ChartMove>,
    ) {
        if let Some(mv) = mv {
            self.prefs
                .move_chart(exp, shown, &mv.key, mv.before.as_deref());
            self.prefs.save();
        }
    }

    /// "Reset layout" button that drops experiment `exp`'s custom chart order (only
    /// shown when there is one).
    pub fn chart_order_reset(&mut self, ui: &mut Ui, exp: &str) {
        if self.prefs.chart_order.contains_key(exp)
            && ui
                .button("⟳ Reset layout")
                .on_hover_text("Back to alphabetical chart order")
                .clicked()
        {
            self.prefs.chart_order.remove(exp);
            self.prefs.save();
        }
    }

    /// The "charts per row" control shared by every metrics page and Settings:
    /// changing it anywhere changes it everywhere, and it's saved right away.
    pub fn charts_per_row_picker(&mut self, ui: &mut Ui) {
        let mut n = self.prefs.charts_per_row;
        if crate::pages::charts::per_row_picker(ui, &mut n) {
            self.prefs.charts_per_row = n;
            self.prefs.save();
        }
    }

    // ----- chrome -----

    fn sidebar(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            // Exported from assets/logo at twice this height, so it is sharp on HiDPI too.
            let logo = if self.dark {
                egui::include_image!("images/sidebar-logo-dark.png")
            } else {
                egui::include_image!("images/sidebar-logo-light.png")
            };
            ui.add(
                egui::Image::new(logo)
                    .fit_to_exact_size(egui::vec2(155.0, 34.0))
                    .alt_text("ru-flow"),
            );
        });
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            w::secondary(
                ui,
                format!(
                    "{} · MLflow {}",
                    ruflow_core::VERSION,
                    ruflow_core::MLFLOW_COMPAT_VERSION
                ),
            );
        });
        ui.add_space(8.0);
        // GenAI / Model training segmented toggle
        Frame::new()
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(2))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for (m, label) in [
                        (Mode::GenAi, "GenAI"),
                        (Mode::ModelTraining, "Model training"),
                    ] {
                        let sel = self.mode == m;
                        let b = egui::Button::new(RichText::new(label).color(if sel {
                            p.text
                        } else {
                            p.text_secondary
                        }))
                        .fill(if sel { p.card_bg } else { Color32::TRANSPARENT })
                        .stroke(if sel {
                            Stroke::new(1.0, p.border)
                        } else {
                            Stroke::NONE
                        })
                        .corner_radius(CornerRadius::same(12));
                        if ui.add(b).clicked() {
                            self.mode = m;
                        }
                    }
                });
            });
        ui.add_space(10.0);

        let route = self.route.clone();
        let mut go: Option<Route> = None;
        let nav_item = |ui: &mut Ui, icon: &str, label: &str, selected: bool| -> bool {
            let p = pal(ui);
            let text = RichText::new(format!("{icon}   {label}")).color(if selected {
                p.nav_selected_text
            } else {
                p.text
            });
            let b = egui::Button::new(text)
                .fill(if selected {
                    p.nav_selected_bg
                } else {
                    Color32::TRANSPARENT
                })
                .stroke(Stroke::NONE)
                .corner_radius(CornerRadius::same(4))
                .min_size(egui::vec2(ui.available_width(), 30.0));
            ui.add(b).clicked()
        };

        if let Some(exp) = self.current_exp.clone() {
            // "← experiment" selector box
            let name = self.exp_name(&exp);
            let r = Frame::new()
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(format!("←   🔬  {name}")).color(p.text));
                })
                .response
                .interact(egui::Sense::click())
                .on_hover_text("All experiments");
            if r.clicked() {
                go = Some(Route::Experiments);
            }
            ui.add_space(6.0);
            let in_runs = matches!(
                route,
                Route::Runs { .. } | Route::Run { .. } | Route::Compare { .. }
            );
            let in_models = matches!(
                route,
                Route::LoggedModels { .. } | Route::LoggedModel { .. }
            );
            let in_traces = matches!(route, Route::Traces { .. });
            match self.mode {
                Mode::ModelTraining => {
                    if nav_item(ui, "☰", "Runs", in_runs) {
                        go = Some(Route::Runs { exp: exp.clone() });
                    }
                    if nav_item(ui, "⛭", "Models", in_models) {
                        go = Some(Route::LoggedModels { exp: exp.clone() });
                    }
                    if nav_item(ui, "🔀", "Traces", in_traces) {
                        go = Some(Route::Traces { exp: exp.clone() });
                    }
                }
                Mode::GenAi => {
                    if nav_item(ui, "🔀", "Traces", in_traces) {
                        go = Some(Route::Traces { exp: exp.clone() });
                    }
                    let in_judges = matches!(route, Route::Judges { .. });
                    if nav_item(ui, "⚖", "Judges", in_judges) {
                        go = Some(Route::Judges { exp: exp.clone() });
                    }
                    if nav_item(ui, "☰", "Training runs", in_runs) {
                        go = Some(Route::Runs { exp: exp.clone() });
                    }
                    if nav_item(ui, "⛭", "Agent versions", in_models) {
                        go = Some(Route::LoggedModels { exp: exp.clone() });
                    }
                }
            }
        } else if nav_item(ui, "🔬", "Experiments", route == Route::Experiments) {
            go = Some(Route::Experiments);
        }
        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);
        let in_registry = matches!(
            route,
            Route::Registry | Route::Model { .. } | Route::ModelVersion { .. }
        );
        match self.mode {
            Mode::ModelTraining => {
                if nav_item(ui, "🗄", "Model registry", in_registry) {
                    go = Some(Route::Registry);
                }
            }
            Mode::GenAi => {
                if nav_item(ui, "📝", "Prompts", route == Route::Prompts) {
                    go = Some(Route::Prompts);
                }
                if nav_item(ui, "🗄", "AI Registry", in_registry) {
                    go = Some(Route::Registry);
                }
            }
        }
        // bottom items
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(6.0);
            if nav_item(ui, "⚙", "Settings", route == Route::Settings) {
                go = Some(Route::Settings);
            }
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.hyperlink_to("📖   Docs ⤴", "https://mlflow.org/docs/latest/");
            });
            if let Some(addr) = self.served {
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    w::secondary(ui, format!("● serving http://{addr}"));
                });
            }
        });
        if let Some(r) = go {
            if r == Route::Experiments {
                self.current_exp = None;
            }
            self.go(r);
        }
    }

    fn content(&mut self, ui: &mut Ui) {
        match self.route.clone() {
            Route::Experiments => experiments::ui(self, ui),
            Route::Runs { exp } => runs::ui(self, ui, &exp),
            Route::LoggedModels { exp } => logged_models::list_ui(self, ui, &exp),
            Route::LoggedModel { id } => logged_models::detail_ui(self, ui, &id),
            Route::Traces { exp } => traces::ui(self, ui, &exp),
            Route::Judges { exp } => judges::ui(self, ui, &exp),
            Route::Run { run, tab } => run::ui(self, ui, &run, tab),
            Route::Compare { exp, runs } => compare::ui(self, ui, &exp, &runs),
            Route::Registry => registry::list_ui(self, ui, false),
            Route::Prompts => registry::list_ui(self, ui, true),
            Route::Model { name } => registry::model_ui(self, ui, &name),
            Route::ModelVersion { name, version } => {
                registry::version_ui(self, ui, &name, &version)
            }
            Route::Settings => {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| self.settings_ui(ui));
            }
        }
    }

    fn settings_ui(&mut self, ui: &mut Ui) {
        w::page_title(ui, "⚙", "Settings");
        ui.add_space(12.0);
        w::section(ui, "Appearance");
        ui.horizontal(|ui| {
            ui.label("Theme");
            let mut dark = self.dark;
            ui.selectable_value(&mut dark, false, "☀ Light");
            ui.selectable_value(&mut dark, true, "🌙 Dark");
            if dark != self.dark {
                self.dark = dark;
                theme::apply(ui.ctx(), dark);
            }
        });
        ui.horizontal(|ui| {
            ui.label("Metric charts");
            self.charts_per_row_picker(ui);
        });
        ui.add_space(12.0);
        w::section(ui, "Tracking backend");
        w::about_row(ui, "Tracking URI", |ui| {
            let uri = RichText::new(&self.client.tracking_uri).monospace();
            ui.add(egui::Label::new(uri).wrap());
        });
        w::about_row(ui, "Mode", |ui| {
            ui.label(if self.client.is_remote() {
                "Remote tracking server (REST)"
            } else {
                "Local database (direct SQLite access)"
            });
        });
        if !self.client.is_remote() {
            w::about_row(ui, "Database schema", |ui| {
                ui.label(match self.client.database_schema() {
                    Some(s) => format!("MLflow {s}"),
                    None => "Unknown (read-only)".into(),
                });
            });
        }
        if let Some(a) = self.served {
            w::about_row(ui, "Serving REST API", |ui| {
                ui.monospace(format!("http://{a}"));
                w::copy_button(ui, &format!("http://{a}"));
            });
        }
        ui.add_space(12.0);
        w::section(ui, "Log to this backend");
        w::code_block(ui, &self.connect_code, 80.0);
        ui.add_space(12.0);
        w::section(ui, "About");
        w::about_row(ui, "ru-flow", |ui| {
            ui.label(ruflow_core::VERSION);
        });
        w::about_row(ui, "MLflow compatibility", |ui| {
            ui.label(format!(
                "REST API of MLflow {}, databases of MLflow {}",
                ruflow_core::MLFLOW_COMPAT_VERSION,
                MlflowSchema::known_versions()
            ));
        });
    }

    fn dialog_ui(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialog.take() else {
            return;
        };
        let mut close = false;
        let mut ok = false;
        let p = theme::palette(ctx);
        let resp = egui::Modal::new(egui::Id::unique("ruflow-dialog")).show(ctx, |ui| {
            ui.set_width(480.0);
            ui.label(RichText::new(&d.title).size(18.0).strong());
            ui.add_space(8.0);
            if !d.body.is_empty() {
                ui.label(&d.body);
                ui.add_space(6.0);
            }
            if let Some(code) = &d.code {
                w::code_block(ui, code, 320.0);
            }
            let n = d.fields.len();
            for (i, f) in d.fields.iter_mut().enumerate() {
                ui.label(RichText::new(&f.label).strong());
                let te = if f.multiline {
                    egui::TextEdit::multiline(&mut f.value).desired_rows(5)
                } else {
                    egui::TextEdit::singleline(&mut f.value)
                };
                let r = ui.add(te.hint_text(f.hint.as_str()).desired_width(f32::INFINITY));
                if i == 0 && ui.memory(|m| m.focused().is_none()) {
                    r.request_focus();
                }
                if !f.multiline
                    && i + 1 == n
                    && r.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                {
                    ok = true;
                }
                ui.add_space(4.0);
            }
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if d.on_ok.is_some() {
                    let b = if d.danger {
                        w::danger_button(ui, &d.ok_label)
                    } else {
                        w::primary_button(ui, &d.ok_label)
                    };
                    if b.clicked() {
                        ok = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                } else if ui.button(&d.ok_label).clicked() {
                    close = true;
                }
            });
        });
        let _ = p;
        if resp.should_close() {
            close = true;
        }
        if ok {
            if let Some(f) = d.on_ok.take() {
                let values = d
                    .fields
                    .iter()
                    .map(|f| f.value.trim().to_string())
                    .collect();
                f(self, values);
            }
            return;
        }
        if !close {
            self.dialog = Some(d);
        }
    }

    fn toasts_ui(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        for t in &mut self.toasts {
            if t.until == 0.0 {
                t.until = now + if t.error { 7.0 } else { 3.5 };
            }
        }
        self.toasts.retain(|t| t.until > now);
        if self.toasts.is_empty() {
            return;
        }
        let p = theme::palette(ctx);
        egui::Area::new(egui::Id::unique("ruflow-toasts"))
            .anchor(Align2::RIGHT_BOTTOM, egui::vec2(-20.0, -20.0))
            .show(ctx, |ui| {
                for t in &self.toasts {
                    Frame::new()
                        .fill(p.card_bg)
                        .stroke(Stroke::new(1.0, if t.error { p.danger } else { p.border }))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(12, 8))
                        .shadow(egui::Shadow {
                            offset: [0, 2],
                            blur: 8,
                            spread: 0,
                            color: Color32::from_black_alpha(30),
                        })
                        .show(ui, |ui| {
                            ui.set_max_width(420.0);
                            let (icon, c) = if t.error {
                                ("⚠", p.danger)
                            } else {
                                ("✔", p.success)
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(icon).color(c));
                                ui.label(&t.text);
                            });
                        });
                    ui.add_space(6.0);
                }
            });
        let next = self
            .toasts
            .iter()
            .map(|t| t.until)
            .fold(f64::INFINITY, f64::min);
        ctx.request_repaint_after(std::time::Duration::from_secs_f64((next - now).max(0.05)));
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        for apply in self.worker.drain() {
            apply(self);
        }
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.modifiers.alt && i.key_pressed(egui::Key::ArrowLeft))
            || ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra1))
        {
            self.go_back();
        }
        // Double-clicking the title bar maximizes/restores: that's the window
        // frame's job (the OS, the window manager, or winit's Adwaita bar on
        // GNOME/Wayland). F11 goes truly fullscreen, hiding the title bar too.
        if ctx.input(|i| i.key_pressed(egui::Key::F11)) {
            let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
        }
        let p = theme::palette(&ctx);
        egui::Panel::left("sidebar")
            .exact_size(204.0)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(p.page_bg)
                    .inner_margin(Margin::symmetric(8, 8)),
            )
            .show(ui, |ui| self.sidebar(ui));
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.page_bg).inner_margin(Margin {
                left: 0,
                right: 8,
                top: 8,
                bottom: 8,
            }))
            .show(ui, |ui| {
                for n in self.client.notices() {
                    w::warning_banner(ui, &n.message);
                }
                Frame::new()
                    .fill(p.card_bg)
                    .stroke(Stroke::new(1.0, p.divider))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        self.content(ui);
                    });
            });
        self.dialog_ui(&ctx);
        self.toasts_ui(&ctx);
        if let Some(mut tour) = self.tour.take() {
            let keep = tour.step(self, &ctx);
            if keep {
                self.tour = Some(tour);
            }
        }
    }
}
