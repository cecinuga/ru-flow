# ruflow-server

The tracking server of [ru-flow](https://github.com/cecinuga/ru-flow), an independent,
MLflow-compatible experiment tracker written in Rust. It speaks MLflow's REST API (tracking,
model registry, artifacts and traces), so the Python `mlflow` client can log to it.

**Use it** if you want to run such a server inside your own Rust program, or add its routes to an
[axum](https://crates.io/crates/axum) app with `router`. If you just want a server, install the
program instead: `cargo install ruflow --locked`, then `ruflow server`.

```bash
cargo add ruflow-server
```

```rust,no_run
use ruflow_server::ServerConfig;

fn main() -> std::io::Result<()> {
    // Serves http://127.0.0.1:5000 from ./mlflow.db until Ctrl-C.
    ruflow_server::run(ServerConfig {
        port: 5000,
        backend_store_uri: "sqlite:///mlflow.db".into(),
        ..ServerConfig::default()
    })
}
```

It has no login, so keep it on a network that you trust. It needs a C compiler, because SQLite is
built in.

Apache-2.0. The parts that come from MLflow are listed in `NOTICE`. ru-flow is not affiliated with
the MLflow project, the Linux Foundation or Databricks.
