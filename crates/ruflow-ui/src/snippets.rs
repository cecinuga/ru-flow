//! The code that the app offers to copy.

/// `text` as it is written between the quotes of a Python or Rust string.
fn escape(text: &str) -> String {
    text.replace('\\', r"\\").replace('"', r#"\""#)
}

/// Python and Rust code that logs a run to the experiment.
pub fn new_run(uri: &str, experiment_id: &str) -> String {
    let uri = escape(uri);
    format!(
        "# Python (unchanged MLflow client)\nimport mlflow\nmlflow.set_tracking_uri(\"{uri}\")\nmlflow.set_experiment(experiment_id=\"{experiment_id}\")\n\nwith mlflow.start_run():\n    mlflow.log_param(\"lr\", 0.01)\n    mlflow.log_metric(\"loss\", 0.42, step=1)\n\n// Rust (ruflow-client)\nlet c = ruflow_client::MlflowClient::new(Some(\"{uri}\"))?;\nlet run = c.start_run(\"{experiment_id}\", None)?;\nrun.log_param(\"lr\", 0.01)?;\nrun.log_metric(\"loss\", 0.42, Some(1))?;"
    )
}

/// Python code that registers a judge in the experiment.
pub fn judge(uri: &str, experiment_id: &str) -> String {
    let uri = escape(uri);
    format!(
        "import mlflow\nfrom mlflow.genai.judges import make_judge\n\nmlflow.set_tracking_uri(\"{uri}\")\nmlflow.set_experiment(experiment_id=\"{experiment_id}\")\n\nmake_judge(\n    name=\"correct\",\n    instructions=\"Is {{{{ outputs }}}} a correct answer to {{{{ inputs }}}}?\",\n    model=\"openai:/gpt-4.1-mini\",\n).register()"
    )
}

/// Python code that connects to the database or server.
pub fn connect(uri: &str) -> String {
    let uri = escape(uri);
    format!("import mlflow\nmlflow.set_tracking_uri(\"{uri}\")")
}
