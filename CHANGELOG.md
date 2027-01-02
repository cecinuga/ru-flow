# Changelog

The release workflow publishes the section of a version as its release notes.

## Unreleased

### New

- **Judges (scorers).** `make_judge(...).register()` and the other scorers of `mlflow.genai` now
  work against ru-flow: versions, tags, listing and deleting. The app shows them in GenAI mode, on
  the page *Judges*. They run in your Python process, as before; ru-flow stores them and never runs
  their code. Tags need a database with the schema of MLflow 3.19.0.

## 0.2.0

ru-flow 0.2 runs on the Mac and works with the databases of MLflow 3.19.0. It also takes
better care of your data: it no longer writes to a database version that it doesn't know, and
it uses a safer mode for databases on network drives.

### Download

| System | File |
|---|---|
| Windows 10, 11 (64-bit) | `ruflow-0.2.0-windows-x64-setup.exe`, or the `.zip` to run it without installing |
| macOS 11 or newer, Apple silicon and Intel | `ruflow-0.2.0-macos.dmg` |
| Ubuntu 22.04 or newer, Debian 12 or newer (64-bit) | `ruflow_0.2.0_amd64.deb`, then `sudo apt install ./ruflow_0.2.0_amd64.deb` |

The Windows files aren't signed yet, so Windows may show "Windows protected your PC".
Choose *More info*, then *Run anyway*. The Mac app isn't signed by an Apple developer either:
the [README](https://github.com/cecinuga/ru-flow#macos-11-and-newer) says how to open it the
first time. `SHA256SUMS` lets you check what you downloaded.

### New

- **Mac app.** One download for Apple silicon and Intel, for macOS 11 or newer.
- **MLflow 3.19.0 databases.** They open just like those of 3.18.2, and ru-flow never converts
  either.
- **Easier to install on Linux.** ru-flow is now in an apt repository and in the Snap Store. The
  [README](https://github.com/cecinuga/ru-flow#install) has the commands.
- **Rust client on crates.io.** `cargo add ruflow-client` lets your own Rust program log runs,
  without the `ruflow` program.

### Fixed

- The Python code that the app offers to copy now has the full path of the database, so it
  works from any folder. Before, it could log to a new, empty database without an error.
- A database on a network drive no longer uses SQLite's WAL mode, which isn't safe there, and
  ru-flow warns about it. For a team, run `ruflow server` on the computer that has the file.
- Downloaded artifacts now go to your real downloads folder, also in the snap and when the
  folder has another name, such as `Scaricati`.
- On Linux, the app shows its icon in the dock even if you built it yourself and never installed it.

### Before you update

- **New databases get the schema of MLflow 3.19.0**, and MLflow 3.18.2 can't open those. If you
  also use 3.18.2 on the same file, create the database with `--mlflow-schema 3.18.2`. Your
  existing databases stay as they are.
- **A database of any other MLflow version now opens read-only**, and `ruflow server` doesn't
  start with one. Version 0.1 only wrote a warning to the log. If your database is older, make a
  copy of it, then run `mlflow db upgrade` with MLflow 3.19.0.

### Known limits

- The Mac app is tested on macOS 15 and 26, not on 11 to 14. Windows network shares aren't
  tested yet.
- Still missing: PostgreSQL and MySQL, S3/GCS/Azure artifact storage, user accounts, and MLflow's
  GenAI evaluation tools. The [README](https://github.com/cecinuga/ru-flow#what-is-not-ported-yet)
  has the full list.

ru-flow is not affiliated with the MLflow project, the Linux Foundation or Databricks.

## 0.1.0

The first public release of ru-flow, an independent, MLflow-compatible experiment
tracker written in Rust: tracking server, model registry, traces, a native desktop
app and a command line, all in one program.

### Download

| System | File |
|---|---|
| Windows 10, 11 (64-bit) | `ruflow-0.1.0-windows-x64-setup.exe`, or the `.zip` to run it without installing |
| Ubuntu 22.04 or newer, Debian 12 or newer (64-bit) | `ruflow_0.1.0_amd64.deb`, then `sudo apt install ./ruflow_0.1.0_amd64.deb` |

The Windows files aren't signed yet, so Windows may show "Windows protected your PC".
Choose *More info*, then *Run anyway*. `SHA256SUMS` lets you check what you downloaded.

### What works

- The Python `mlflow` client works against `ruflow server` without changes. Tested with MLflow 3.18.2.
- An `mlflow.db` made by MLflow 3.18.2 opens in ru-flow, and the other way round.
- Experiments, runs, metrics, artifacts, logged models, model registry, prompts, webhooks and traces.
- The desktop app opens a local database directly, or connects to a server.

### Not there yet

- PostgreSQL and MySQL, S3/GCS/Azure artifact storage, user accounts, and MLflow's
  GenAI evaluation tools. The [README](https://github.com/cecinuga/ru-flow#what-is-not-ported-yet)
  has the full list.

ru-flow is not affiliated with the MLflow project, the Linux Foundation or Databricks.
