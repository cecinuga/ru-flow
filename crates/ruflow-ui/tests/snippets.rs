//! The code that people copy has to run, whatever the address is.

use ruflow_ui::snippets::{connect, new_run};

/// The string literal right after `before`, read the way Python and Rust read it. Only escapes
/// that mean the same in both languages are allowed. The argument list has to end after it.
fn read_literal(code: &str, before: &str) -> String {
    let (_, rest) = code.split_once(before).expect(before);
    let mut chars = rest.chars();
    assert_eq!(chars.next(), Some('"'), "no string after {before}");
    let mut value = String::new();
    loop {
        match chars.next().expect("the string doesn't end") {
            '"' => break,
            '\n' => panic!("a line break in the string"),
            '\\' => value.push(match chars.next() {
                Some(c @ ('\\' | '"' | '\'')) => c,
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                other => panic!("\\{other:?} doesn't exist in both languages: {rest}"),
            }),
            c => value.push(c),
        }
    }
    assert_eq!(chars.next(), Some(')'), "code after the string: {rest}");
    value
}

#[test]
fn python_and_rust_read_the_same_address() {
    for uri in [
        r#"sqlite:////home/ada/the "best" runs/mlflow.db"#,
        r"sqlite:////home/ada/new\table\runs/mlflow.db",
        r#"sqlite:////home/ada/\"both\"/mlflow.db"#,
        r"sqlite:////home/ada/ends with\",
    ] {
        let code = new_run(uri, "7");
        assert_eq!(read_literal(&code, "mlflow.set_tracking_uri("), uri);
        assert_eq!(read_literal(&code, "MlflowClient::new(Some("), uri);
        assert_eq!(read_literal(&connect(uri), "mlflow.set_tracking_uri("), uri);
    }
}

// Guard: also passes before the fix.
#[test]
fn other_addresses_are_copied_as_they_are() {
    const NEW_RUN: &str = r#"# Python (unchanged MLflow client)
import mlflow
mlflow.set_tracking_uri("ADDRESS")
mlflow.set_experiment(experiment_id="7")

with mlflow.start_run():
    mlflow.log_param("lr", 0.01)
    mlflow.log_metric("loss", 0.42, step=1)

// Rust (ruflow-client)
let c = ruflow_client::MlflowClient::new(Some("ADDRESS"))?;
let run = c.start_run("7", None)?;
run.log_param("lr", 0.01)?;
run.log_metric("loss", 0.42, Some(1))?;"#;
    const CONNECT: &str = "import mlflow\nmlflow.set_tracking_uri(\"ADDRESS\")";

    for uri in [
        "http://127.0.0.1:5000",
        "sqlite:///C:/Users/ada/mlflow.db",
        "sqlite:////home/ada/it's {100%20}/mlflow.db",
        // An accent in one character, and as macOS may store it, in two. Rust's `{:?}` writes the
        // second one as `\u{301}`, which Python can't read.
        "sqlite:////home/ada/d\u{e9}j\u{e0} e\u{301}/mlflow.db",
    ] {
        assert_eq!(new_run(uri, "7"), NEW_RUN.replace("ADDRESS", uri));
        assert_eq!(connect(uri), CONNECT.replace("ADDRESS", uri));
    }
}
