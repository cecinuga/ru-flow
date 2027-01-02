# ruflow-core

The shared parts of [ru-flow](https://github.com/cecinuga/ru-flow), an independent,
MLflow-compatible experiment tracker written in Rust: the types for experiments, runs, models and
traces, the errors, the search language, and the traits that every store implements. It does no
input or output.

**Use it** if you write your own storage backend, or a tool that has to understand MLflow's data
and filters. To log training runs, you want
[`ruflow-client`](https://crates.io/crates/ruflow-client), which includes this crate.

```bash
cargo add ruflow-core
```

```rust
use ruflow_core::search::parse_run_filter;

fn main() -> ruflow_core::Result<()> {
    let filter = "metrics.loss < 0.5 and params.optimizer = 'adam'";
    for clause in parse_run_filter(filter)? {
        println!("{} {} {} {:?}", clause.entity.name(), clause.key, clause.op.sql(), clause.value);
    }
    Ok(())
}
```

Apache-2.0. The parts that come from MLflow, such as the error messages, are listed in `NOTICE`.
ru-flow is not affiliated with the MLflow project, the Linux Foundation or Databricks.
