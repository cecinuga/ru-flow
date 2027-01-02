# ruflow-client

Log machine learning runs from Rust: parameters, metrics, files and models. This is the client of
[ru-flow](https://github.com/cecinuga/ru-flow), an independent, MLflow-compatible experiment
tracker.

**Use it** if you train or evaluate models in Rust and want to keep and compare the results. It
writes to a tracking server (ru-flow or Python MLflow's `mlflow server`), or straight into a local
`mlflow.db`, with no server and no Python.

```bash
cargo add ruflow-client
```

```rust,no_run
use ruflow_client::{MlflowClient, Result};

fn main() -> Result<()> {
    // MLFLOW_TRACKING_URI, or else the file mlflow.db in this folder.
    // For a server: MlflowClient::new(Some("http://127.0.0.1:5000"))
    let client = MlflowClient::new(None)?;
    let experiment = client.get_or_create_experiment("demo")?;

    let run = client.start_run(&experiment, Some("first-run"))?;
    run.log_param("lr", 0.01)?;
    for step in 0..10 {
        run.log_metric("loss", 1.0 / (step as f64 + 1.0), Some(step))?;
    }
    run.end("FINISHED")?; // dropping the run ends it too
    Ok(())
}
```

Open the results with `ruflow ui` or `mlflow ui`. Reading them back, the model registry and
traces are in `client.tracking`, `client.registry` and `client.artifacts`. It needs Rust 1.95 or
newer, and a C compiler, because SQLite is built in.

Apache-2.0. The parts that come from MLflow are listed in `NOTICE`. ru-flow is not affiliated with
the MLflow project, the Linux Foundation or Databricks.
