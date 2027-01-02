//! Self-driving screenshot tour (`RUFLOW_TOUR=<dir>`), used to check the UI headlessly
//! (e.g. under Xvfb in CI): visits every page, waits for data, saves PNGs, exits.

use crate::app::{App, Mode, Route, RunTab};
use crate::pages::{artifacts, judges, runs, traces};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

type Action = fn(&mut App, &egui::Context);

struct Step {
    shot: Option<&'static str>,
    action: Action,
}

enum Phase {
    Act,
    Settle(u32),
    Shoot(Arc<AtomicBool>),
}

pub struct Tour {
    dir: PathBuf,
    steps: Vec<Step>,
    idx: usize,
    phase: Phase,
}

fn exp_id(app: &App) -> Option<String> {
    let list = app.exps.list.ready()?;
    list.iter()
        .find(|e| e.name != "Default")
        .or(list.first())
        .map(|e| e.experiment_id.clone())
}

fn run_ids(app: &App) -> Vec<String> {
    app.runs
        .runs
        .ready()
        .map(|r| r.iter().map(|r| r.info.run_id.clone()).collect())
        .unwrap_or_default()
}

fn steps() -> Vec<Step> {
    vec![
        Step {
            shot: Some("01-experiments"),
            action: |a, _| a.go(Route::Experiments),
        },
        Step {
            shot: Some("02-runs-table"),
            action: |a, _| {
                if let Some(e) = exp_id(a) {
                    a.go(Route::Runs { exp: e })
                }
            },
        },
        Step {
            shot: Some("03-runs-chart"),
            action: |a, _| a.runs.view = runs::View::Chart,
        },
        Step {
            shot: Some("04-run-overview"),
            action: |a, _| {
                a.runs.view = runs::View::Table;
                let best = a.runs.runs.ready().and_then(|r| {
                    r.iter()
                        .find(|r| !r.data.params.is_empty())
                        .or(r.first())
                        .map(|r| r.info.run_id.clone())
                });
                if let Some(r) = best {
                    a.go(Route::Run {
                        run: r,
                        tab: RunTab::Overview,
                    })
                }
            },
        },
        Step {
            shot: Some("05-run-metrics"),
            action: |a, _| {
                let r = a.run.run_id.clone();
                a.switch(Route::Run {
                    run: r,
                    tab: RunTab::ModelMetrics,
                })
            },
        },
        Step {
            shot: None,
            action: |a, _| {
                let r = a.run.run_id.clone();
                a.switch(Route::Run {
                    run: r,
                    tab: RunTab::Artifacts,
                })
            },
        },
        Step {
            shot: Some("06-run-artifacts"),
            action: |a, _| {
                let f = a
                    .run
                    .browser
                    .tree
                    .get("")
                    .and_then(|l| l.ready())
                    .and_then(|l| {
                        l.iter()
                            .find(|f| !f.is_dir)
                            .map(|f| (f.path.clone(), f.file_size))
                    });
                if let Some((p, s)) = f {
                    let src = artifacts::Source::Run(a.run.run_id.clone());
                    artifacts::select(a, |a| &mut a.run.browser, &src, &p, s);
                }
            },
        },
        Step {
            shot: Some("07-compare"),
            action: |a, _| {
                let ids: Vec<String> = run_ids(a).into_iter().take(3).collect();
                if let (Some(e), true) = (exp_id(a), ids.len() >= 2) {
                    a.go(Route::Compare { exp: e, runs: ids })
                }
            },
        },
        Step {
            shot: Some("08-logged-models"),
            action: |a, _| {
                if let Some(e) = exp_id(a) {
                    a.go(Route::LoggedModels { exp: e })
                }
            },
        },
        Step {
            shot: None,
            action: |a, _| {
                if let Some(e) = exp_id(a) {
                    a.go(Route::Traces { exp: e })
                }
            },
        },
        Step {
            shot: Some("09-traces"),
            action: |a, _| {
                if let Some(id) = a
                    .traces
                    .list
                    .ready()
                    .and_then(|l| l.first())
                    .map(|t| t.trace_id.clone())
                {
                    traces::open_trace(a, &id)
                }
            },
        },
        Step {
            shot: Some("10-registry"),
            action: |a, _| a.go(Route::Registry),
        },
        Step {
            shot: Some("11-model"),
            action: |a, _| {
                if let Some(n) = a
                    .registry
                    .list
                    .ready()
                    .and_then(|l| l.first())
                    .map(|m| m.name.clone())
                {
                    a.go(Route::Model { name: n })
                }
            },
        },
        Step {
            shot: Some("12-model-version"),
            action: |a, _| {
                let v = a
                    .registry
                    .versions
                    .ready()
                    .and_then(|l| l.first())
                    .map(|v| (v.name.clone(), v.version.clone()));
                if let Some((name, version)) = v {
                    a.go(Route::ModelVersion { name, version })
                }
            },
        },
        Step {
            shot: Some("13-light-run"),
            action: |a, ctx| {
                a.dark = false;
                crate::theme::apply(ctx, false);
                if let Some(r) = run_ids(a).first().cloned() {
                    a.go(Route::Run {
                        run: r,
                        tab: RunTab::Overview,
                    })
                }
            },
        },
        Step {
            shot: Some("14-judges"),
            action: |a, _| {
                a.mode = Mode::GenAi;
                if let Some(e) = exp_id(a) {
                    a.go(Route::Judges { exp: e })
                }
            },
        },
        Step {
            shot: Some("15-judge"),
            action: |a, _| {
                let list = a.judges.list.ready().cloned().unwrap_or_default();
                if let Some(j) = list.judges.first() {
                    judges::open(a, &j.s.scorer_name)
                }
            },
        },
    ]
}

impl Tour {
    pub fn from_env() -> Option<Tour> {
        let dir = PathBuf::from(std::env::var_os("RUFLOW_TOUR")?);
        std::fs::create_dir_all(&dir).ok()?;
        Some(Tour {
            dir,
            steps: steps(),
            idx: 0,
            phase: Phase::Act,
        })
    }

    /// Advance the tour; returns false when finished.
    pub fn step(&mut self, app: &mut App, ctx: &egui::Context) -> bool {
        ctx.request_repaint();
        if self.idx >= self.steps.len() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return false;
        }
        match &mut self.phase {
            Phase::Act => {
                (self.steps[self.idx].action)(app, ctx);
                self.phase = Phase::Settle(0);
            }
            Phase::Settle(n) => {
                *n = if app.busy() { 0 } else { *n + 1 };
                if *n >= 8 {
                    match self.steps[self.idx].shot {
                        Some(name) => {
                            let done = Arc::new(AtomicBool::new(false));
                            let flag = done.clone();
                            let path = self.dir.join(format!("{name}.png"));
                            ctx.request_screenshot(move |img| {
                                let bytes: Vec<u8> =
                                    img.pixels().iter().flat_map(|c| c.to_array()).collect();
                                if let Err(e) = image::save_buffer(
                                    &path,
                                    &bytes,
                                    img.width() as u32,
                                    img.height() as u32,
                                    image::ColorType::Rgba8,
                                ) {
                                    log::error!("screenshot {}: {e}", path.display());
                                }
                                flag.store(true, Ordering::SeqCst);
                            });
                            self.phase = Phase::Shoot(done);
                        }
                        None => {
                            self.idx += 1;
                            self.phase = Phase::Act;
                        }
                    }
                }
            }
            Phase::Shoot(done) => {
                if done.load(Ordering::SeqCst) {
                    self.idx += 1;
                    self.phase = Phase::Act;
                }
            }
        }
        true
    }
}
