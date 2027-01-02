# ruflow-store

The storage of [ru-flow](https://github.com/cecinuga/ru-flow), an independent, MLflow-compatible
experiment tracker: a SQLite database with the same schema as MLflow 3.18.2 or 3.19.0, and
artifacts in local folders.

**Most people want [`ruflow-client`](https://crates.io/crates/ruflow-client) instead.** It opens the
same databases, also talks to servers, and is easier to use. This crate is separate because
ru-flow's own server needs the storage without the client.

Apache-2.0. The parts that come from MLflow, such as the schema, are listed in `NOTICE`. ru-flow is
not affiliated with the MLflow project, the Linux Foundation or Databricks.
