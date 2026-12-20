//! `cargo run -p ruflow-client --example quickstart`
//!
//! Logs one run to `MLFLOW_TRACKING_URI` (or `./mlflow.db`), exactly like the
//! README snippet. Open it afterwards with `ruflow ui`.

fn main() -> ruflow_core::error::Result<()> {
    let client = ruflow_client::MlflowClient::new(None)?; // MLFLOW_TRACKING_URI or sqlite:///mlflow.db
    let exp = client.get_or_create_experiment("demo")?;
    let run = client.start_run(&exp, Some("first-run"))?;
    run.log_param("lr", 0.01)?;
    for step in 0..10 {
        run.log_metric("loss", 1.0 / (step as f64 + 1.0), Some(step))?;
    }
    let info = run.end("FINISHED")?;
    println!("logged run {} to {}", info.run_id, client.tracking_uri);
    Ok(())
}
