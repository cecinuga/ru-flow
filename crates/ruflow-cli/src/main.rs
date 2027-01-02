//! `ruflow` — one small binary that replaces the `mlflow` command:
//! tracking server, native desktop UI, and the handy CLI subcommands.

use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{Args, Parser, Subcommand};
use ruflow_client::{MlflowClient, MlflowSchema, StoreOptions};
use ruflow_core::entities::{ViewType, LIFECYCLE_DELETED};
use ruflow_core::store::{SearchExperiments, SearchRuns};
use ruflow_core::util;
use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(windows)]
mod console;

#[derive(Parser)]
#[command(name = "ruflow", version, about = "MLflow, rewritten in Rust: tracking server + native desktop UI", long_about = None)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the tracking server (MLflow-compatible REST API: works with the Python `mlflow` client).
    Server(ServerArgs),
    /// Open the native desktop UI.
    #[cfg(feature = "ui")]
    Ui(UiArgs),
    /// Manage experiments.
    #[command(subcommand)]
    Experiments(ExpCmd),
    /// Manage runs.
    #[command(subcommand)]
    Runs(RunCmd),
    /// Upload, list and download run artifacts.
    #[command(subcommand)]
    Artifacts(ArtCmd),
    /// Permanently delete runs/experiments in the `deleted` lifecycle stage (local DB only).
    Gc(GcArgs),
}

#[derive(Args)]
struct NewDb {
    /// If the database doesn't exist yet, create it for this version of MLflow. MLflow 3.18.2
    /// can't open a database of 3.19.0. An existing database is never converted.
    #[arg(
        long,
        env = "RUFLOW_MLFLOW_SCHEMA",
        value_name = "VERSION",
        default_value_t,
        value_parser = PossibleValuesParser::new(MlflowSchema::ALL.iter().map(|s| s.version()))
            .try_map(|s| s.parse::<MlflowSchema>())
    )]
    mlflow_schema: MlflowSchema,
}

impl NewDb {
    fn options(&self) -> StoreOptions {
        StoreOptions::default().new_db_schema(self.mlflow_schema)
    }
}

#[derive(Args)]
#[command(disable_help_flag = true)]
struct ServerArgs {
    /// SQLite URI for experiment/run/registry data.
    #[arg(
        long,
        env = "MLFLOW_BACKEND_STORE_URI",
        default_value = "sqlite:///mlflow.db"
    )]
    backend_store_uri: String,
    /// Accepted for compatibility: the registry always lives in the backend store.
    #[arg(long)]
    registry_store_uri: Option<String>,
    /// Artifact root for new experiments (default: `mlflow-artifacts:/` when serving artifacts, else ./mlruns).
    #[arg(long, env = "MLFLOW_DEFAULT_ARTIFACT_ROOT")]
    default_artifact_root: Option<String>,
    /// Proxy artifact uploads/downloads through the server (default on, as in MLflow).
    #[arg(long, overrides_with = "no_serve_artifacts")]
    serve_artifacts: bool,
    #[arg(long)]
    no_serve_artifacts: bool,
    /// Where proxied artifacts are stored.
    #[arg(
        long,
        env = "MLFLOW_ARTIFACTS_DESTINATION",
        default_value = "./mlartifacts"
    )]
    artifacts_destination: PathBuf,
    #[arg(short = 'h', long, env = "MLFLOW_HOST", default_value = "127.0.0.1")]
    host: String,
    #[arg(short, long, env = "MLFLOW_PORT", default_value_t = 5000)]
    port: u16,
    /// Async worker threads (requests are cheap; 2 is plenty for most teams).
    #[arg(short, long, env = "MLFLOW_WORKERS", default_value_t = 2)]
    workers: usize,
    #[command(flatten)]
    new_db: NewDb,
    #[arg(long, action = clap::ArgAction::Help)]
    help: Option<bool>,
}

#[cfg(feature = "ui")]
#[derive(Args)]
struct UiArgs {
    /// `sqlite:///path.db` (opened directly) or `http(s)://server` (remote).
    #[arg(
        long,
        env = "MLFLOW_TRACKING_URI",
        default_value = "sqlite:///mlflow.db"
    )]
    tracking_uri: String,
    /// Also expose the local DB through the REST API on this port while the app is open.
    #[arg(long)]
    serve_port: Option<u16>,
    #[arg(long, default_value = "127.0.0.1")]
    serve_host: String,
    #[command(flatten)]
    new_db: NewDb,
}

#[derive(Args)]
struct Conn {
    #[arg(
        long,
        env = "MLFLOW_TRACKING_URI",
        default_value = "sqlite:///mlflow.db",
        global = true
    )]
    tracking_uri: String,
    #[command(flatten)]
    new_db: NewDb,
}

#[derive(Subcommand)]
enum ExpCmd {
    /// Create an experiment.
    Create {
        #[arg(short = 'n', long)]
        experiment_name: String,
        #[arg(short = 'l', long)]
        artifact_location: Option<String>,
        #[command(flatten)]
        c: Conn,
    },
    /// List experiments.
    Search {
        #[arg(short, long, default_value = "active_only")]
        view: String,
        #[command(flatten)]
        c: Conn,
    },
    Delete {
        #[arg(short = 'x', long)]
        experiment_id: String,
        #[command(flatten)]
        c: Conn,
    },
    Restore {
        #[arg(short = 'x', long)]
        experiment_id: String,
        #[command(flatten)]
        c: Conn,
    },
    Rename {
        #[arg(short = 'x', long)]
        experiment_id: String,
        #[arg(long)]
        new_name: String,
        #[command(flatten)]
        c: Conn,
    },
    /// Export all runs of an experiment as CSV (like `mlflow experiments csv`).
    Csv {
        #[arg(short = 'x', long)]
        experiment_id: String,
        #[arg(short, long)]
        filename: Option<PathBuf>,
        #[command(flatten)]
        c: Conn,
    },
}

#[derive(Subcommand)]
enum RunCmd {
    List {
        #[arg(long)]
        experiment_id: String,
        #[arg(short, long, default_value = "active_only")]
        view: String,
        #[command(flatten)]
        c: Conn,
    },
    Describe {
        #[arg(long)]
        run_id: String,
        #[command(flatten)]
        c: Conn,
    },
    Delete {
        #[arg(long)]
        run_id: String,
        #[command(flatten)]
        c: Conn,
    },
    Restore {
        #[arg(long)]
        run_id: String,
        #[command(flatten)]
        c: Conn,
    },
}

#[derive(Subcommand)]
enum ArtCmd {
    /// Upload a file or directory to a run's artifacts.
    LogArtifact {
        #[arg(short, long)]
        local_file: PathBuf,
        #[arg(long)]
        run_id: String,
        #[arg(short, long)]
        artifact_path: Option<String>,
        #[command(flatten)]
        c: Conn,
    },
    List {
        #[arg(short, long)]
        run_id: String,
        #[arg(short, long)]
        artifact_path: Option<String>,
        #[command(flatten)]
        c: Conn,
    },
    Download {
        #[arg(short, long)]
        run_id: String,
        #[arg(short, long)]
        artifact_path: String,
        #[arg(short, long)]
        dst_path: Option<PathBuf>,
        #[command(flatten)]
        c: Conn,
    },
}

#[derive(Args)]
struct GcArgs {
    #[arg(long, default_value = "sqlite:///mlflow.db")]
    backend_store_uri: String,
    /// Only delete things deleted more than this long ago, e.g. `30d`, `12h`, `45m`.
    #[arg(long)]
    older_than: Option<String>,
    /// Where `mlflow-artifacts:/` artifacts live (the server's --artifacts-destination).
    #[arg(long, default_value = "./mlartifacts")]
    artifacts_destination: PathBuf,
    #[command(flatten)]
    new_db: NewDb,
}

fn client(c: &Conn) -> ruflow_core::Result<MlflowClient> {
    MlflowClient::new_with(Some(&c.tracking_uri), c.new_db.options())
}

fn print_json<T: serde::Serialize>(v: &T) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

fn parse_age(s: &str) -> Option<i64> {
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit() && c != '.')?);
    let n: f64 = num.parse().ok()?;
    let ms = match unit {
        "d" => 86_400_000.0,
        "h" => 3_600_000.0,
        "m" => 60_000.0,
        "s" => 1000.0,
        _ => return None,
    };
    Some((n * ms) as i64)
}

fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn experiments_csv(c: &MlflowClient, exp: &str) -> ruflow_core::Result<String> {
    let mut runs = Vec::new();
    let mut token = None;
    loop {
        let page = c.tracking.search_runs(&SearchRuns {
            experiment_ids: vec![exp.to_string()],
            view: ViewType::ActiveOnly,
            max_results: Some(1000),
            page_token: token.take(),
            ..Default::default()
        })?;
        runs.extend(page.items);
        match page.next_page_token {
            Some(t) => token = Some(t),
            None => break,
        }
    }
    let mut mkeys = std::collections::BTreeSet::new();
    let mut pkeys = std::collections::BTreeSet::new();
    let mut tkeys = std::collections::BTreeSet::new();
    for r in &runs {
        mkeys.extend(r.data.metrics.iter().map(|m| m.key.clone()));
        pkeys.extend(r.data.params.iter().map(|p| p.key.clone()));
        tkeys.extend(r.data.tags.iter().map(|t| t.key.clone()));
    }
    let mut out = String::from("run_id,experiment_id,status,artifact_uri,start_time,end_time");
    for k in &mkeys {
        out += &format!(",metrics.{}", csv_escape(k));
    }
    for k in &pkeys {
        out += &format!(",params.{}", csv_escape(k));
    }
    for k in &tkeys {
        out += &format!(",tags.{}", csv_escape(k));
    }
    out.push('\n');
    for r in &runs {
        let i = &r.info;
        let fmt_t = |t: Option<i64>| t.map(util::format_rfc3339_ms).unwrap_or_default();
        out += &format!(
            "{},{},{},{},{},{}",
            i.run_id,
            i.experiment_id,
            i.status,
            csv_escape(i.artifact_uri.as_deref().unwrap_or("")),
            fmt_t(i.start_time),
            fmt_t(i.end_time)
        );
        for k in &mkeys {
            out += &format!(
                ",{}",
                r.metric(k).map(|m| m.value.to_string()).unwrap_or_default()
            );
        }
        for k in &pkeys {
            out += &format!(",{}", csv_escape(r.param(k).unwrap_or("")));
        }
        for k in &tkeys {
            out += &format!(",{}", csv_escape(r.tag(k).unwrap_or("")));
        }
        out.push('\n');
    }
    Ok(out)
}

/// True if the app in a bundle was started with `/` as working folder, like Finder does.
#[cfg(all(target_os = "macos", feature = "ui"))]
fn from_finder() -> bool {
    // …/ru-flow.app/Contents/MacOS/ruflow
    let exe = std::env::current_exe().unwrap_or_default();
    let dir = exe.parent().unwrap_or(&exe);
    let app = dir.ancestors().nth(2).and_then(|app| app.extension());
    dir.ends_with("Contents/MacOS")
        && app.is_some_and(|extension| extension == "app")
        && std::env::current_dir().is_ok_and(|dir| dir == std::path::Path::new("/"))
}

fn args() -> std::io::Result<Vec<std::ffi::OsString>> {
    let args: Vec<_> = std::env::args_os().collect();
    // Double-clicked in Explorer: there was no way to give a command, so open the app.
    #[cfg(all(windows, feature = "ui"))]
    if args.len() == 1 && console::is_ours() {
        return Ok(vec![args[0].clone(), "ui".into()]);
    }
    // The same in Finder. Only root can write to `/`, so the data goes to the home folder.
    #[cfg(all(target_os = "macos", feature = "ui"))]
    if args.len() == 1 && from_finder() {
        std::env::set_current_dir(std::env::home_dir().unwrap_or_default())?;
        return Ok(vec![args[0].clone(), "ui".into()]);
    }
    Ok(args)
}

fn real_main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse_from(args()?);
    match cli.cmd {
        Cmd::Server(a) => {
            let cfg = ruflow_server::ServerConfig {
                host: a.host,
                port: a.port,
                backend_store_uri: a.backend_store_uri,
                default_artifact_root: a.default_artifact_root,
                serve_artifacts: !a.no_serve_artifacts,
                artifacts_destination: a.artifacts_destination,
                workers: a.workers,
                store: a.new_db.options(),
            };
            ruflow_server::run(cfg)?;
        }
        #[cfg(feature = "ui")]
        Cmd::Ui(a) => {
            let client = MlflowClient::new_with(Some(&a.tracking_uri), a.new_db.options())?;
            let mut served = None;
            if let Some(port) = a.serve_port {
                let store = client
                    .sqlite()
                    .ok_or("--serve-port only works with a local sqlite:/// tracking URI")?;
                let state =
                    std::sync::Arc::new(ruflow_server::AppState::from_sqlite(store.clone(), None));
                served = Some(ruflow_server::spawn_background(state, &a.serve_host, port)?);
            }
            ruflow_ui::run(client, served, || {
                #[cfg(windows)]
                console::close();
            })?;
        }
        Cmd::Experiments(cmd) => match cmd {
            ExpCmd::Create {
                experiment_name,
                artifact_location,
                c,
            } => {
                let id = client(&c)?.tracking.create_experiment(
                    &experiment_name,
                    artifact_location.as_deref(),
                    &[],
                )?;
                println!("Created experiment '{experiment_name}' with id {id}");
            }
            ExpCmd::Search { view, c } => {
                let page = client(&c)?
                    .tracking
                    .search_experiments(&SearchExperiments {
                        view: ViewType::parse(Some(&view)),
                        max_results: Some(50_000),
                        ..Default::default()
                    })?;
                println!("{:<20} {:<40} Artifact Location", "Experiment Id", "Name");
                for e in page.items {
                    println!(
                        "{:<20} {:<40} {}",
                        e.experiment_id,
                        e.name,
                        e.artifact_location.as_deref().unwrap_or("")
                    );
                }
            }
            ExpCmd::Delete { experiment_id, c } => {
                client(&c)?.tracking.delete_experiment(&experiment_id)?;
                println!("Experiment with id {experiment_id} has been deleted.");
            }
            ExpCmd::Restore { experiment_id, c } => {
                client(&c)?.tracking.restore_experiment(&experiment_id)?;
                println!("Experiment with id {experiment_id} has been restored.");
            }
            ExpCmd::Rename {
                experiment_id,
                new_name,
                c,
            } => {
                client(&c)?
                    .tracking
                    .rename_experiment(&experiment_id, &new_name)?;
                println!("Experiment with id {experiment_id} has been renamed to '{new_name}'.");
            }
            ExpCmd::Csv {
                experiment_id,
                filename,
                c,
            } => {
                let csv = experiments_csv(&client(&c)?, &experiment_id)?;
                match filename {
                    Some(f) => std::fs::write(f, csv)?,
                    None => print!("{csv}"),
                }
            }
        },
        Cmd::Runs(cmd) => match cmd {
            RunCmd::List {
                experiment_id,
                view,
                c,
            } => {
                let page = client(&c)?.tracking.search_runs(&SearchRuns {
                    experiment_ids: vec![experiment_id],
                    view: ViewType::parse(Some(&view)),
                    max_results: Some(1000),
                    ..Default::default()
                })?;
                println!("{:<12} {:<28} ID", "Date", "Name");
                for r in page.items {
                    let d = r
                        .info
                        .start_time
                        .map(util::format_rfc3339_ms)
                        .unwrap_or_default();
                    println!(
                        "{:<12} {:<28} {}",
                        d.get(..10).unwrap_or(""),
                        r.display_name(),
                        r.info.run_id
                    );
                }
            }
            RunCmd::Describe { run_id, c } => print_json(&client(&c)?.tracking.get_run(&run_id)?),
            RunCmd::Delete { run_id, c } => {
                client(&c)?.tracking.delete_run(&run_id)?;
                println!("Run with id {run_id} has been deleted.");
            }
            RunCmd::Restore { run_id, c } => {
                client(&c)?.tracking.restore_run(&run_id)?;
                println!("Run with id {run_id} has been restored.");
            }
        },
        Cmd::Artifacts(cmd) => match cmd {
            ArtCmd::LogArtifact {
                local_file,
                run_id,
                artifact_path,
                c,
            } => {
                let cl = client(&c)?;
                let root = cl.run_artifact_root(&run_id)?;
                cl.log_artifacts_at(&root, &local_file, artifact_path.as_deref())?;
                println!(
                    "Logged artifact from local path {} to artifact_path={:?}",
                    local_file.display(),
                    artifact_path
                );
            }
            ArtCmd::List {
                run_id,
                artifact_path,
                c,
            } => {
                print_json(&serde_json::json!(
                    client(&c)?.list_artifacts(&run_id, artifact_path.as_deref())?
                ));
            }
            ArtCmd::Download {
                run_id,
                artifact_path,
                dst_path,
                c,
            } => {
                let cl = client(&c)?;
                let dst = dst_path.unwrap_or_else(|| PathBuf::from("."));
                let n = download_tree(&cl, &run_id, &artifact_path, &dst)?;
                println!(
                    "Downloaded {n} file(s) to {}",
                    dst.join(&artifact_path).display()
                );
            }
        },
        Cmd::Gc(a) => {
            let store = ruflow_store::SqliteStore::open_with(
                &a.backend_store_uri,
                "./mlruns",
                a.new_db.options(),
            )?;
            let older = match a.older_than.as_deref() {
                Some(s) => {
                    Some(parse_age(s).ok_or("invalid --older-than (use e.g. 30d, 12h, 45m)")?)
                }
                None => None,
            };
            let repo = ruflow_store::LocalArtifactRepo::new(Some(std::path::absolute(
                &a.artifacts_destination,
            )?));
            let delete = |uri: &str| {
                use ruflow_core::store::ArtifactRepo;
                if let Err(e) = repo.delete(uri, None) {
                    log::warn!("could not delete artifacts at {uri}: {e}");
                }
            };
            let (runs, exps) = store.gc(older.map(|ms| util::now_ms() - ms), &delete)?;
            println!("Permanently deleted {runs} run(s) and {exps} experiment(s) (lifecycle_stage={LIFECYCLE_DELETED}).");
        }
    }
    Ok(())
}

fn download_tree(
    c: &MlflowClient,
    run_id: &str,
    path: &str,
    dst: &std::path::Path,
) -> ruflow_core::Result<usize> {
    let listing = c.list_artifacts(run_id, Some(path)).unwrap_or_default();
    if listing.is_empty() {
        let data = c.download_artifact(run_id, path)?;
        let out = dst.join(path);
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::write(out, data)?;
        return Ok(1);
    }
    let mut n = 0;
    for f in listing {
        n += if f.is_dir {
            download_tree(c, run_id, &f.path, dst)?
        } else {
            let data = c.download_artifact(run_id, &f.path)?;
            let out = dst.join(&f.path);
            if let Some(p) = out.parent() {
                std::fs::create_dir_all(p)?;
            }
            std::fs::write(out, data)?;
            1
        };
    }
    Ok(n)
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .format_timestamp_millis()
        .init();
    match real_main() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            #[cfg(windows)]
            console::keep_open();
            ExitCode::FAILURE
        }
    }
}
