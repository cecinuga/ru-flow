# ruflow

An independent, MLflow-compatible experiment tracker written in Rust. Tracking server,
model registry, traces, a native desktop app and a command line, all in one program.

**Use it** if you train machine learning models, in Python or Rust, and want to record and compare
the runs on your own machine or server.

```bash
cargo install ruflow --locked
```

```bash
ruflow ui                    # open ./mlflow.db in the desktop app
ruflow server --port 5000    # a tracking server for the Python `mlflow` client
```

To install it without Rust, get the Windows installer, the Mac app or the `.deb` for Ubuntu
and Debian from the [latest release](https://github.com/cecinuga/ru-flow/releases/latest).
Add `--no-default-features` to leave out the desktop app.

Screenshots, documentation and source: <https://github.com/cecinuga/ru-flow>

ru-flow is not affiliated with the MLflow project, the Linux Foundation or Databricks.
Apache-2.0. The parts that come from MLflow are listed in `NOTICE`.
