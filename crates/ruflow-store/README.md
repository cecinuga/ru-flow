# ruflow-store

The storage of [ru-flow](https://github.com/cecinuga/ru-flow), an independent, MLflow-compatible
experiment tracker written in Rust: a SQLite database with the same schema as MLflow 3.18.2 or
3.19.0, and artifacts in local folders.

**Use it** if your program has to read or write an `mlflow.db` directly, for example a report, a
migration or your own server. To log training runs, you want
[`ruflow-client`](https://crates.io/crates/ruflow-client), which is easier and also talks to
servers.

```bash
cargo add ruflow-store ruflow-core
```

```rust,no_run
use ruflow_core::{Param, TrackingStore};
use ruflow_store::SqliteStore;

fn main() -> ruflow_core::Result<()> {
    // Opens the database, or creates it. A new one has the experiment "0", named "Default".
    let artifacts = ruflow_store::default_artifact_root()?;
    let store = SqliteStore::open("sqlite:///mlflow.db", &artifacts)?;

    let run = store.create_run("0", None, None, &[], Some("first-run"))?;
    let lr = Param { key: "lr".into(), value: "0.01".into() };
    store.log_param(&run.info.run_id, &lr)?;

    println!("{:?}", store.get_run(&run.info.run_id)?.param("lr"));
    Ok(())
}
```

It needs a C compiler, because SQLite is built in.

Apache-2.0. The parts that come from MLflow, such as the schema, are listed in `NOTICE`. ru-flow is
not affiliated with the MLflow project, the Linux Foundation or Databricks.
