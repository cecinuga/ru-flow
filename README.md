<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/ru-flow-logo-dark.svg">
    <img alt="ru-flow" src="assets/logo/ru-flow-logo-light.svg" width="440">
  </picture>
</h1>

**ru-flow is a training monitoring and experiment tracking system for machine
learning that you can use from Python, with the MLflow client, or natively from Rust.**
It records the parameters, metrics, files and models that your training runs produce, and
lets you inspect and compare them in a native desktop app. It is written in Rust and runs on
your own machine or server. The tracking server, the desktop app and the command line come
as one program of under 20 MB (twice that on a Mac, where the file works on both types of
processor), and ru-flow itself needs no Python, browser or Node.

## Python and Rust, one experiment database

> [!IMPORTANT]
> **Track your experiments from Python with the MLflow client, natively from Rust, or
> both at once.** The runs land in the same experiments, and you compare them in the same app.

| | **From Python** | **Natively from Rust** |
|---|---|---|
| You log with | the official `mlflow` client, unchanged | the [`ruflow-client`](crates/ruflow-client/README.md) crate |
| Python needed | yes, to run your training code | no |
| Straight into a local `mlflow.db`, no server | yes | yes |
| Through a tracking server | `ruflow server` or `mlflow server` | `ruflow server` or `mlflow server` |
| Example | [Python quick start](#tracking-server-for-your-python-code) | [Rust quick start](#from-rust) |

This works because ru-flow, an independent project, is **MLflow-compatible** on two levels:

* **Same SQLite schema** as MLflow 3.18.2 or 3.19.0, so Python MLflow, the Rust client and
  ru-flow can all write and read one `mlflow.db` file. A new file that ru-flow or the Rust
  client creates has the schema of 3.19.0, see
  [databases and MLflow versions](#databases-and-mlflow-versions).
* **Same REST API** as `mlflow server` 3.19.0, so the official Python client
  (`mlflow.start_run()`, `mlflow.log_metric()`, `MlflowClient`, tracing, OTLP
  export...) works against `ruflow server` unchanged.

Some MLflow features are not available yet, see
[what is not ported](#what-is-not-ported-yet).

## What you can do

* **Record** every run from your training code.
* **Inspect** metric curves such as loss and accuracy, the system metrics your client
  logs, saved artifacts and traces.
* **Compare** runs with parallel coordinates, scatter plots, box plots and diff tables.
* **Manage** the models worth keeping in a registry with versions, stages and aliases.

| Runs table | Run charts |
|---|---|
| ![runs](docs/screenshots/02-runs-table.png) | ![charts](docs/screenshots/03-runs-chart.png) |
| **Run page** | **Compare runs** |
| ![run](docs/screenshots/04-run-overview.png) | ![compare](docs/screenshots/07-compare.png) |
| **Traces** | **Dark mode** |
| ![traces](docs/screenshots/09-traces.png) | ![dark](docs/screenshots/13-dark-run.png) |

## Why

Same features, a fraction of the machine. Measured in the same container with the
same workload (10 runs x 20 params x 5,000 metric points written with `log_batch`,
then 50 `search_runs` + 50 `get_metric_history`), driven by the **Python mlflow
client** against both servers. Memory is PSS summed over the whole process tree.

| | MLflow 3.18.2 (default) | MLflow, job runner off | MLflow, job runner off, `--workers 1` | **ru-flow** |
|---|---|---|---|---|
| Processes | 16 | 7 | 2 | **1** |
| Memory at idle | 2,416 MB | 920 MB | 367 MB | **8 MB** |
| Peak memory under load | 2,438 MB | 933 MB | 377 MB | **12 MB** |
| Startup until `/health` answers | 10.4 s | 4.6 s | 4.3 s | **0.06 s** |
| Server CPU time for the workload | 5.1 s | 5.2 s | 4.7 s | **0.34 s** |
| Client wall time: write / read | 3.9 s / 2.1 s | 3.6 s / 2.5 s | 3.4 s / 2.2 s | **0.7 s / 0.7 s** |
| Idle CPU (20 s window) | 0.30 s | 0.16 s | 0.03 s | **0.00 s** |

The UI side:

| | MLflow web UI (headless Chromium tab) | **ru-flow desktop UI** |
|---|---|---|
| Processes | 6 (+ the Python server above) | **1** (no server needed for a local DB) |
| Memory | 286 MB | **110 MB** total, of which ~63 MB is Mesa's *software* OpenGL driver (no GPU in the test box); the app itself is ~40 MB |
| Idle CPU (20 s window) | 0.11 s (the page polls) | **0.00 s** (repaints only on input or new data) |

The numbers come from `measure.py`-style scripts described in
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#7-measuring-it-honestly), which also
explains *why* the gap is this large.

## Install

### Ubuntu and Debian with apt

For 64-bit (amd64) Ubuntu 22.04+ and Debian 12+. You need `curl`. Add the ru-flow
repository once, then install it like any other package:

```bash
sudo install -d /etc/apt/keyrings
sudo curl -fsSL https://cecinuga.github.io/ru-flow-apt/ruflow.gpg -o /etc/apt/keyrings/ruflow.gpg
echo "deb [arch=amd64 signed-by=/etc/apt/keyrings/ruflow.gpg] https://cecinuga.github.io/ru-flow-apt stable main" | sudo tee /etc/apt/sources.list.d/ruflow.list
sudo apt update
sudo apt install ruflow
```

Update later with `sudo apt update && sudo apt upgrade`. A new version can appear on the
releases page before it reaches the apt repository.

### Linux with snap

For 64-bit (amd64) systems with `snapd`, which Ubuntu already has. On others,
[install snapd](https://snapcraft.io/docs/installing-snapd) first.

```bash
sudo snap install ruflow
```

Updates are automatic. The snap runs in a sandbox: it can open files in your home folder,
except in hidden folders. For files on other drives, also run
`sudo snap connect ruflow:removable-media`.

If you already installed ru-flow with apt or the `.deb` file, remove that first with
`sudo apt remove ruflow`, so that you don't have two copies. Your data stays.

### Ubuntu and Debian with a downloaded file

Download `ruflow_<version>_amd64.deb` from the
[latest release](https://github.com/cecinuga/ru-flow/releases/latest), then run:

```bash
sudo apt install ./ruflow_<version>_amd64.deb
```

### Windows 10 and 11

Download `ruflow-<version>-windows-x64-setup.exe` from the
[latest release](https://github.com/cecinuga/ru-flow/releases/latest), run it, then open
ru-flow from the Start menu. The `.zip` works without installing: unpack it and
double-click `ruflow.exe`. The files aren't signed yet, so Windows may warn you: choose
*More info*, then *Run anyway*.

### macOS 11 and newer

Download `ruflow-<version>-macos.dmg` from the
[latest release](https://github.com/cecinuga/ru-flow/releases/latest), open it, and drag
ru-flow to the Applications folder. The same file works on Macs with Apple silicon and with
Intel processors. It is built for macOS 11 and newer, and tested on macOS 15 and 26.

The app isn't signed by an Apple developer, so macOS blocks it the first time:

1. Open ru-flow once, and close the warning.
2. Open *System Settings*, then *Privacy & Security*, and scroll down to *Security*.
3. Click *Open Anyway*, and confirm with your password.
   [Apple shows that button](https://support.apple.com/guide/mac-help/mh40616/mac) for about
   an hour. If it's gone, open ru-flow again.

To also get the `ruflow` command in the terminal, link to the program inside the app:

```bash
sudo mkdir -p /usr/local/bin
sudo ln -sf /Applications/ru-flow.app/Contents/MacOS/ruflow /usr/local/bin/ruflow
```

### After installing

The apt package, the snap, the `.deb` file and the Windows installer all give you the
`ruflow` command used below. On a Mac, it's there after the last step above. On Linux,
ru-flow is also in the applications menu. Opened from a menu, or from Finder or the Dock on a
Mac, the app keeps its data in `mlflow.db` in your home folder.

### Build from source

With Rust 1.95+:

```bash
cargo build --release            # produces target/release/ruflow
```

You can run it from there without installing it. On Linux, the app then adds a hidden
`ruflow-portable.desktop` file to `~/.local/share/applications`, because desktops take the
icon of a window from such a file.

Linux needs the usual windowing libs for the UI (`libxkbcommon-x11-0`,
`libgl1`, `libwayland-client0`). Build without the UI with
`cargo build --release -p ruflow --no-default-features`.

## Quick start

### Desktop app on a local database (no server at all)

```bash
ruflow ui                                    # opens ./mlflow.db (MLflow's default)
ruflow ui --tracking-uri sqlite:////path/to/mlflow.db
```

### Desktop app on a remote server (ru-flow or Python MLflow)

```bash
ruflow ui --tracking-uri http://mlflow.my-company.internal:5000
```

`MLFLOW_TRACKING_URI`, `MLFLOW_TRACKING_TOKEN` and
`MLFLOW_TRACKING_USERNAME`/`MLFLOW_TRACKING_PASSWORD` are honoured, HTTPS uses the
system certificate store (or `SSL_CERT_FILE`), and `HTTPS_PROXY`/`NO_PROXY` work
like they do for Python `requests`.

### Tracking server for your Python code

```bash
ruflow server --port 5000                    # same flags as `mlflow server`
```

```python
import mlflow
mlflow.set_tracking_uri("http://127.0.0.1:5000")
with mlflow.start_run():
    mlflow.log_param("lr", 0.01)
    mlflow.log_metric("loss", 0.3, step=1)
    mlflow.log_artifact("model.pkl")          # goes through ru-flow's artifact proxy
```

On a single computer you can also skip the server: with
`mlflow.set_tracking_uri("sqlite:///mlflow.db")`, Python writes straight into the file that
`ruflow ui` opens.

Want the UI and a server for your training scripts at the same time?
`ruflow ui --serve-port 5000` starts both in one process.

### A team with one database

Run the server on the computer that has the database file, and let the others connect to it:

```bash
ruflow server --host 0.0.0.0 --port 5000             # on the computer that has mlflow.db
ruflow ui --tracking-uri http://that-computer:5000   # on everybody else's
```

Don't put the file on a network drive for everybody to open. SQLite is fastest in WAL mode, where
all programs share a piece of memory, and two computers can't do that. Its classic mode needs file
locks instead, and some network drives get them wrong, which can damage the file. If ru-flow finds
the file on a network drive, it uses the classic mode and warns you.
[The guide](docs/ARCHITECTURE.md#a-database-on-a-network-drive-send-the-questions-not-the-file)
explains more. ru-flow has no login, so only open the port in a network that you trust.

### From Rust

Add the client to your project. It works on its own: you don't need the `ruflow` program, and it
also talks to the server of Python MLflow.

```bash
cargo add ruflow-client
```

```rust
use ruflow_client::{MlflowClient, Result};

fn main() -> Result<()> {
    let client = MlflowClient::new(None)?;               // MLFLOW_TRACKING_URI or sqlite:///mlflow.db
    let exp = client.get_or_create_experiment("demo")?;
    let run = client.start_run(&exp, Some("first-run"))?;
    run.log_param("lr", 0.01)?;
    run.log_metric("loss", 0.3, Some(1))?;
    run.end("FINISHED")?;                                // or just drop it
    Ok(())
}
```

Its [README](crates/ruflow-client/README.md) says more, and the whole interface is on
[docs.rs](https://docs.rs/ruflow-client).

### CLI

```text
ruflow server       run the tracking server
ruflow ui           open the desktop app
ruflow experiments  create | search | delete | restore | rename | csv
ruflow runs         list | describe | delete | restore
ruflow artifacts    log-artifact | list | download
ruflow gc           permanently purge deleted runs/experiments (+ their artifacts)
```

## Databases and MLflow versions

ru-flow reads and writes the databases of MLflow 3.18.2 and 3.19.0, and never converts
them. A new database gets the schema of 3.19.0. Every command that can create a database
takes `--mlflow-schema 3.18.2` for the older one, or set `RUFLOW_MLFLOW_SCHEMA=3.18.2`:

```bash
ruflow server --mlflow-schema 3.18.2
```

Choose the older schema if MLflow 3.18.2 also has to open the file itself:

* MLflow 3.18.2 refuses a database of 3.19.0.
* MLflow 3.19.0 upgrades a database of 3.18.2 in place, without asking. From then on,
  MLflow 3.18.2 refuses it.
* MLflow 3.19.0 needs Python 3.11 or newer, so you may not be able to update yet.

Python code that only talks to `ruflow server` doesn't see the difference: the clients of
both versions work with both schemas.

Any other database opens **read-only**, because writing to a schema that ru-flow doesn't
know could damage it. The app says so at the top of every page, and `ruflow server` doesn't
start. If the database is from an older MLflow, make a copy of it, then run
`mlflow db upgrade sqlite:///mlflow.db` with MLflow 3.19.0. If it is from a newer MLflow,
update ru-flow.

## What is covered

**Tracking:** experiments (create, rename, tags, soft delete/restore), runs
(nested runs, status, description, rename), params / metrics / tags with MLflow's
exact validation rules and limits, `log_batch`, metric history and the bulk
"interval" history the charts use, datasets and run inputs, run outputs, the full
search filter language (`metrics.loss < 0.5 and tags."x" LIKE 'a%'`, `order_by`,
page tokens) with the same error messages, `gc`.

**Logged models (MLflow 3):** create, finalize, params, tags, metrics, search,
delete, artifacts.

**Model registry:** registered models, versions, stages, aliases, tags,
`get-download-uri`, model-version artifacts, prompts (stored the way MLflow stores
them), **webhooks** with MLflow's HMAC-SHA256 signature.

**Tracing:** v3 trace API (start/get/search/batch get/delete, tags, link to
run), OTLP/HTTP `/v1/traces` ingestion (protobuf, like MLflow) so the
standard OpenTelemetry exporter used by `mlflow.start_span` and autologging works unchanged.

**Judges (scorers):** register, list, versions, get, delete and tags (tags need a database with
the schema of MLflow 3.19.0), with MLflow's checks. `make_judge(...).register()` and the other scorers
of `mlflow.genai` work unchanged, and run in your Python process. ru-flow never runs the code of
a scorer. Like MLflow, `ruflow server` only stores scorers that contain code if
`MLFLOW_SERVER_ENABLE_CUSTOM_SCORERS=true` is set.

**Artifacts:** local artifact roots, the `mlflow-artifacts:/` proxy
(upload/download/list/delete), `/get-artifact`.

**Desktop UI:** experiments list; runs table (search, time range, state, datasets
filter, sort, column picker, nested runs, bulk delete/restore) and chart view;
run page (overview, model metrics, system metrics, traces, artifacts with
text/JSON/image preview); compare runs (parallel coordinates, scatter, box plot,
diff tables); logged models; traces with span tree, timeline and
inputs/outputs; judges (versions, instructions, tags, delete); model registry, model and version pages (aliases, stages,
schema from the `MLmodel` signature), prompts; GenAI/Model-training sidebar modes;
dark (default) and light theme (`RUFLOW_THEME=light` starts in light mode).
UI preferences (charts per row, drag-and-drop chart layout per experiment) are
saved in `ui.json` under the user config directory (`~/.config/ruflow` on
Linux, `~/Library/Application Support/ruflow` on a Mac; `RUFLOW_CONFIG_DIR` overrides it).

**Deliberate improvements:** `search_model_versions` and registered-model
`latest_versions` return their aliases (MLflow leaves that list empty there);
the server starts in milliseconds; the UI never polls.

## What is *not* ported (yet)

Some MLflow features live in Python by nature, a few are big subsystems on their
own. None of them are faked; they are simply absent:

* **Python-side libraries**: model flavors (`mlflow.sklearn.log_model`, pyfunc),
  autologging, `mlflow.evaluate`, system-metrics sampling, `mlflow models serve`.
  They keep working: they run in *your* Python process and talk to ru-flow over
  REST.
* **GenAI evaluation stack**: automatic evaluation (judges that the server runs on new
  traces: the settings are shown, and turning them on is refused), creating judges in the
  app, evaluation datasets, assessment write APIs (assessments are read and shown with
  traces), issue detection, review queues, the AI Gateway.
* **Other backends**: PostgreSQL/MySQL stores, the file store, S3/GCS/Azure/HDFS
  artifact stores, `mlflow db upgrade` (ru-flow never converts a database).
* **Auth app, workspaces, MLflow Projects.**
* UI bits: contour plot, run grouping, custom chart configs/saved views, the GenAI
  evaluation pages.

## Layout

```text
crates/
  ruflow-core    entities, errors, validation, search DSL parser, store traits
  ruflow-store   SQLite store (MLflow's schema, embedded) + local artifact repo + gc
  ruflow-server  axum REST server: MLflow API v2/v3, artifact proxy, OTLP, webhooks
  ruflow-client  REST implementation of the same store traits + MlflowClient + fluent runs
  ruflow-ui      eframe/egui desktop app
  ruflow-cli     the `ruflow` binary
docs/
  ARCHITECTURE.md   how MLflow works, how ru-flow maps onto it, and why it is lighter
  RELEASING.md      how releases are built, tested and published
packaging/          the .deb, the Windows installer, the Mac app, and the scripts that try them out
```

`cargo test --workspace` runs the unit and integration tests. The compatibility
checks (Python client against ru-flow, Python reading ru-flow's database and the
other way round, REST response shape diffs against a real MLflow server) are
described in the architecture guide.

## License

Apache-2.0, see [LICENSE](LICENSE). Some parts come from MLflow, which is also under
Apache-2.0: the database schema, the word lists for run names, the chart colors and some
error messages. [NOTICE](NOTICE) lists them, together with the fonts.

ru-flow is an independent project. It is not affiliated with, sponsored by or endorsed by
the MLflow project, the Linux Foundation or Databricks. "MLflow" is used here only to say
what ru-flow is compatible with.
