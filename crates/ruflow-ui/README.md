# ruflow-ui

The desktop app of [ru-flow](https://github.com/cecinuga/ru-flow), an independent,
MLflow-compatible experiment tracker written in Rust. It shows runs, metric charts, artifacts,
traces and the model registry in a native window, without a browser.

**Use it** if your Rust program should open that window itself, for example a training tool of
your own. If you just want the app, install the program instead: `cargo install ruflow --locked`,
then `ruflow ui`.

```bash
cargo add ruflow-ui ruflow-client
```

```rust,no_run
use ruflow_client::MlflowClient;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // A local database, or the address of a server such as "http://127.0.0.1:5000".
    let client = MlflowClient::new(Some("sqlite:///mlflow.db"))?;
    // Blocks until the window is closed. Call it from the main thread.
    ruflow_ui::run(client, None, || println!("the window is open"))
}
```

It needs a C compiler, and on Linux the usual window libraries at run time, such as `libgl1` and
`libxkbcommon-x11-0`.

Apache-2.0. The parts that come from MLflow, and the fonts, are listed in `NOTICE`. ru-flow is not
affiliated with the MLflow project, the Linux Foundation or Databricks.
