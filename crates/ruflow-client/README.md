# ruflow-client

Log machine learning runs from Rust: parameters, metrics, files, datasets and models. The client
writes to an MLflow-compatible tracking server, or straight into a local `mlflow.db`, with no
server and no Python.

It works with [ru-flow](https://github.com/cecinuga/ru-flow) and with the tracking server of
Python MLflow (`mlflow server`). It also reads everything back: runs, metric histories, artifacts,
traces and the model registry.

```bash
cargo add ruflow-client
```

It needs Rust 1.95 or newer, and a C compiler, because SQLite is built in.

## Example

```rust,no_run
use ruflow_client::{MlflowClient, Result};

fn main() -> Result<()> {
    // A server. For a local database: "sqlite:///mlflow.db".
    let client = MlflowClient::new(Some("http://127.0.0.1:5000"))?;
    let experiment = client.get_or_create_experiment("demo")?;

    let run = client.start_run(&experiment, Some("first-run"))?;
    run.log_param("lr", 0.01)?;
    for step in 0..10 {
        run.log_metric("loss", 1.0 / (step as f64 + 1.0), Some(step))?;
    }
    run.log_text("Went well.", "notes.txt")?;
    let id = run.end("FINISHED")?.run_id; // dropping the run ends it too

    let run = client.tracking.get_run(&id)?;
    println!("lr: {:?}, last loss: {:?}", run.param("lr"), run.metric("loss"));
    println!("{} bytes", client.download_artifact(&id, "notes.txt")?.len());
    Ok(())
}
```

## Where the runs go

`MlflowClient::new(None)` decides like MLflow does: it uses the environment variable
`MLFLOW_TRACKING_URI`, or the file `mlflow.db` in the current folder, which it creates if needed.

* **A server** can ask for a login. Set `MLFLOW_TRACKING_TOKEN`, or `MLFLOW_TRACKING_USERNAME` and
  `MLFLOW_TRACKING_PASSWORD`. HTTPS uses the certificates of the system, and `HTTPS_PROXY` and
  `NO_PROXY` work as usual.
* **A local database** has the same format as MLflow's, so you can open it with `mlflow ui` or with
  the ru-flow desktop app. New ones get the format of MLflow 3.19.0. If MLflow 3.18.2 has to open
  the file, choose its format with `MlflowClient::new_with` and `StoreOptions::new_db_schema`.

Everything else is in `client.tracking`, `client.registry` and `client.artifacts`. Their types are
in `ruflow_client::ruflow_core`, so you don't need to add another crate.

## License

Apache-2.0. The parts that come from MLflow are listed in `NOTICE`.

ru-flow is an independent project. It is not affiliated with, sponsored by or endorsed by the
MLflow project, the Linux Foundation or Databricks. "MLflow" is used here only to say what it is
compatible with.
