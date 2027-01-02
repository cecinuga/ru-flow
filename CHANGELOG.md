# Changelog

The release workflow publishes the section of a version as its release notes.

## 0.2.0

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

- ru-flow for the Mac.
- Works with the databases of MLflow 3.19.0 as well as 3.18.2, and never converts them. New
  databases get the schema of 3.19.0. MLflow 3.18.2 can't open those, so if you also use it on
  the same file, create the database with `--mlflow-schema 3.18.2`.
- A database of any other MLflow version opens read-only, and the app says what to do.
  `ruflow server` doesn't start with one.
- The Rust client is a crate of its own: `cargo add ruflow-client`.

### Fixed

- The Python code that the app offers to copy now has the full path of the database, so it
  works from any folder. Before, it could log to a new, empty database without an error.
- A database on a network drive no longer uses SQLite's WAL mode, which isn't safe there, and
  ru-flow warns about it. For a team, run `ruflow server` on the computer that has the file.
- In the snap, downloaded artifacts now go to your own downloads folder, also when it has
  another name, such as `Scaricati`.
- On Linux, the app shows its icon in the dock even if you built it yourself and never installed it.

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
