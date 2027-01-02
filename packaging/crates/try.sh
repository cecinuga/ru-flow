#!/bin/bash
# Packages the crates that are published on crates.io, builds each of them from its package, and
# looks at what is in them. Then uses them like somebody who has never seen this repository: a new
# project that depends only on ruflow-client logs a run to a database file and to a server, and
# reads it back.
# Uploads nothing. Needs cargo and the crates.io index, on Linux.
#
#   packaging/crates/try.sh
set -euo pipefail

ok() { echo "ok: $*"; }
fail() { echo "failed: $*" >&2; exit 1; }
says() { # <crate> <what its README should say> <pattern>
    # A line in Markdown can end anywhere, so look at the text as one line.
    grep -qiE -- "$3" <<< "$(tr -s '[:space:]' ' ' < "$packages/$1-$version/README.md")" ||
        fail "expected the README of $1 to say $2"
    ok "the README of $1 says $2"
}

cd "$(dirname "$0")/../.."
repository=$(pwd -P)
version=$(packaging/version.sh)
version=${version#version=}
# Settings of the person who runs this must not decide where the runs go.
unset "${!MLFLOW_@}" "${!RUFLOW_@}" RUST_LOG

work=$(cd "$(mktemp -d)" && pwd -P)
packages=$work/packages
outside=$work/outside
server=
stop_server() {
    kill "$server" 2>/dev/null
    wait "$server" 2>/dev/null
    server=
}
finish() {
    code=$?
    set +e
    if [ -n "$server" ]; then
        stop_server
        if [ "$code" -ne 0 ]; then
            echo '--- What the server said'
            cat "$work/server.log"
        fi
    fi
    rm -rf "$work"
    exit "$code"
}
trap finish EXIT
# Lets cargo stop first. It would go on writing into the folder that is being deleted.
trap 'exit 143' TERM
export CARGO_TARGET_DIR=$work/target
# CI asks for colors, but the checks below read what cargo prints.
export CARGO_TERM_COLOR=never

echo "--- The packages of version $version"
# Stops at a dependency without a version, at one that is neither here nor on crates.io, and at a
# crate that needs a file from outside its folder. Uncommitted changes are fine for a try. Uses the
# repository's target folder, where the libraries are built already.
cargo package --workspace --locked --allow-dirty --target-dir target
mkdir "$packages"
for crate in ruflow-core ruflow-store ruflow-client ruflow-server ruflow-ui ruflow; do
    tar -xzf "target/package/$crate-$version.crate" -C "$packages"
    package=$packages/$crate-$version
    [ -s "$package/README.md" ] || fail "expected README.md in $crate, found: $(ls -m "$package")"
    grep -qx 'readme = "README.md"' "$package/Cargo.toml" ||
        fail "expected crates.io to show README.md of $crate, found in Cargo.toml: $(grep '^readme' "$package/Cargo.toml")"
    for file in LICENSE NOTICE; do
        cmp "$file" "$package/$file" || fail "expected the repository's $file in $crate"
    done
    ok "$crate builds from its package, which has README.md, LICENSE and NOTICE"
done

for crate in ruflow-core ruflow-store; do
    says "$crate" 'what it is' "$crate"
    says "$crate" 'that most people want ruflow-client' ruflow-client
done
says ruflow-client 'how to add it' 'cargo add ruflow-client|ruflow-client = '
says ruflow-client 'that it works with Python MLflow servers' python
says ruflow-client "that ru-flow isn't affiliated with MLflow" affiliat

echo '--- A project outside the repository'
# The line from the README, if it has one: an old version there stops the build.
dependency=$(grep -m 1 '^ruflow-client = ' "$packages/ruflow-client-$version/README.md" ||
    echo "ruflow-client = \"$version\"")
mkdir -p "$outside/src"
cat > "$outside/Cargo.toml" <<END
[package]
name = "outside"
version = "0.0.0"
edition = "2021"

[dependencies]
$dependency

# What crates.io would deliver. Cargo only uses these where a crate asks for a version that fits.
[patch.crates-io]
ruflow-core = { path = "$packages/ruflow-core-$version" }
ruflow-store = { path = "$packages/ruflow-store-$version" }
ruflow-client = { path = "$packages/ruflow-client-$version" }
END
cat "$outside/Cargo.toml"
# The same libraries as in the repository, so that a new release of one of them can't break an
# unrelated pull request.
cp Cargo.lock "$outside"

cat > "$outside/src/main.rs" <<'END'
use ruflow_client::ruflow_core::{ErrorCode, Metric, Run};
use ruflow_client::{MlflowClient, MlflowError, Result};

fn log(client: &MlflowClient, model: &std::path::Path) -> Result<String> {
    let experiment = client.get_or_create_experiment("outside")?;
    let run = client.start_run(&experiment, Some("first"))?;
    run.log_param("lr", 0.01)?;
    for step in 0..3 {
        run.log_metric("loss", 1.0 / (step + 1) as f64, Some(step))?;
    }
    run.log_metrics([("accuracy", 0.9)], None)?;
    run.log_artifact(model, Some("models"))?;
    Ok(run.end("FINISHED")?.run_id)
}

fn main() -> Result<()> {
    let address = std::env::args().nth(1).expect("an address");
    let model = std::env::current_dir()?.join("model.bin");
    let bytes = [0, 255, 13, 10, 0];
    std::fs::write(&model, bytes)?;
    let id = log(&MlflowClient::new(Some(&address))?, &model)?;

    // A new client knows nothing about the run.
    let client = MlflowClient::new(Some(&address))?;
    let run: Run = client.tracking.get_run(&id)?;
    assert_eq!(run.info.run_name.as_deref(), Some("first"));
    assert_eq!(run.info.status, "FINISHED");
    assert_eq!(run.param("lr"), Some("0.01"));
    assert_eq!(run.metric("accuracy").map(|m| m.value), Some(0.9));
    let loss: Vec<Metric> = client.tracking.get_metric_history(&id, "loss", None, None)?.items;
    let loss: Vec<_> = loss.iter().map(|m| (m.step, m.value)).collect();
    assert_eq!(loss, [(0, 1.0), (1, 0.5), (2, 1.0 / 3.0)]);
    assert_eq!(client.list_artifacts(&id, Some("models"))?[0].path, "models/model.bin");
    assert_eq!(client.download_artifact(&id, "models/model.bin")?, bytes);

    let error: MlflowError = client.tracking.get_run(&"0".repeat(32)).unwrap_err();
    assert_eq!(error.code, ErrorCode::ResourceDoesNotExist);
    println!("ok: logged run {id} to {address} and read it back");
    Ok(())
}
END
# The Rust examples of the README become examples in the documentation of this project.
# They only have to compile, because one may need a server.
echo '#![doc = include_str!("readme.md")]' > "$outside/src/lib.rs"
awk '/^```rust/ { print "```no_run"; example = 1; next }
    example { print }
    /^```$/ { example = 0 }' "$packages/ruflow-client-$version/README.md" > "$outside/src/readme.md"
grep -q no_run "$outside/src/readme.md" || fail 'expected an example in Rust in the README of ruflow-client'

cd "$outside"
cargo build 2>&1 | tee "$work/build.log"
ok 'it builds'
expected=$(for crate in ruflow-client ruflow-core ruflow-store; do
    echo "$crate v$version ($packages/$crate-$version)"
done)
found=$(cargo tree --prefix none | sed 's/ (\*)$//' | grep '^ruflow' | sort -u)
[ "$found" = "$expected" ] ||
    fail "expected the three packages and no other crate of ru-flow, found: $found"
ok 'it uses the three packages and no other crate of ru-flow'
cargo test --doc
ok 'the example in the README compiles'

echo '--- A database file'
timeout 60 cargo run --quiet -- "sqlite:///$work/file/mlflow.db"
[ -s "$work/file/mlflow.db" ] || fail "expected a database file, found: $(ls -R "$work/file")"

echo '--- A server'
(cd "$repository" && cargo build --locked -p ruflow --target-dir target)
mkdir "$work/server"
(cd "$work/server" && exec "$repository/target/debug/ruflow" server --port 0) > "$work/server.log" 2>&1 &
server=$!
address=
for _ in {1..100}; do
    address=$(grep -o -m 1 'http://127\.0\.0\.1:[0-9]*' "$work/server.log") && break
    kill -0 "$server" 2>/dev/null || fail 'expected a server, it stopped'
    sleep 0.2
done
[ -n "$address" ] || fail 'expected the server to start within 20 seconds'
timeout 60 cargo run --quiet -- "$address"
[ -s "$work/server/mlflow.db" ] || fail "expected the run in the server's folder, found: $(ls -m "$work/server")"
stop_server || true

echo '--- Descriptions'
if grep 'missing documentation' "$work/build.log"; then
    fail 'expected a description of every public item of ruflow-client'
fi
# No warning above could also mean that the crate never looks, so add something to find.
echo 'pub fn without_a_description() {}' >> "$packages/ruflow-client-$version/src/lib.rs"
cargo build -p ruflow-client 2>&1 | tee "$work/build.log"
grep -q 'missing documentation' "$work/build.log" ||
    fail 'expected ruflow-client to warn about a public item without a description'
ok 'every public item of ruflow-client has a description'

echo 'ok: everything works'
