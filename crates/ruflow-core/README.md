# ruflow-core

The shared parts of [ru-flow](https://github.com/cecinuga/ru-flow), an independent,
MLflow-compatible experiment tracker: the types for experiments, runs, models and traces, the
errors, the search language, and the traits that every store implements. It does no input or output.

**Most people want [`ruflow-client`](https://crates.io/crates/ruflow-client) instead.** It logs and
reads runs, and re-exports this crate as `ruflow_client::ruflow_core`.

Apache-2.0. The parts that come from MLflow, such as the error messages, are listed in `NOTICE`.
ru-flow is not affiliated with the MLflow project, the Linux Foundation or Databricks.
