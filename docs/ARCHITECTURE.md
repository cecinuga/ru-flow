# How ru-flow works (and how MLflow works underneath)

This guide is written to be learned from, not just skimmed. Each part goes
**theory first** (what the problem is and which idea solves it), then
**practice** (where that idea lives in the code, and what you can poke at).
It starts with MLflow itself, because you can't rewrite a thing well until you
have a mental model of it.

1. [MLflow's mental model](#1-mlflows-mental-model)
2. [Where MLflow's weight comes from](#2-where-mlflows-weight-comes-from)
3. [ru-flow's shape: one seam, six crates](#3-ru-flows-shape-one-seam-six-crates)
4. [Storage: SQLite, the schema as a contract](#4-storage-sqlite-the-schema-as-a-contract)
5. [The server: a small async front on a synchronous core](#5-the-server-a-small-async-front-on-a-synchronous-core)
6. [The desktop UI: immediate mode, reactive repaint](#6-the-desktop-ui-immediate-mode-reactive-repaint)
7. [Measuring it honestly](#7-measuring-it-honestly)
8. [Proving compatibility](#8-proving-compatibility)
9. [Hands-on exercises](#9-hands-on-exercises)
10. [Trade-offs and what's next](#10-trade-offs-and-whats-next)

---

## 1. MLflow's mental model

I studied MLflow **3.18.2** by reading the source (`mlflow/store`,
`mlflow/server/handlers.py`, `mlflow/server/js`) and by running it in a sandbox
behind a logging proxy that recorded every request and response the Python
client and the web UI made. Here's the model that came out of it.

### The nouns

```text
Experiment ──< Run ──< Metric (key, value, step, timestamp)  ── many per key: a history
   │            │ ├──< Param  (key, value)                    ── write-once
   │            │ ├──< Tag    (key, value)                    ── mutable; "mlflow.*" tags are system tags
   │            │ ├──< Input  ──> Dataset (digest, schema, source)
   │            │ └──< Output ──> LoggedModel
   │            └── artifact_uri  (a *place*, not data in the DB)
   ├──< LoggedModel (MLflow 3: a model is a first-class object, id "m-<hex>")
   └──< Trace ──< Span          (GenAI tracing; OpenTelemetry-shaped)

RegisteredModel ──< ModelVersion (source = runs:/... or models:/m-...) ── aliases, stages, tags
Prompt = a RegisteredModel tagged mlflow.prompt.is_prompt=true; its versions hold the template
```

Three things surprised me and shaped everything else:

* **Metrics are append-only histories, but the UI mostly wants the last value.**
  MLflow keeps a second table, `latest_metrics`, updated on every write. It's a
  hand-maintained *materialized view*: you pay a little on write so that the
  runs table (which shows "last loss" for hundreds of runs) never scans the
  history. The "latest" one is the max by `(step, timestamp, value)`, and NaN is
  stored as a flag (`is_nan`) because SQL can't compare NaN.
* **Artifacts never go in the database.** A run has an `artifact_uri` (a local
  path, `s3://...`, or `mlflow-artifacts:/...`). The DB only stores *where*. The
  special `mlflow-artifacts:` scheme means "ask the tracking server, it proxies
  to its own storage". That's why artifact handling is a separate subsystem.
* **Almost nothing is hard-deleted.** Experiments and runs get
  `lifecycle_stage = 'deleted'` and can be restored; `mlflow gc` is the only
  thing that really deletes. Model versions are soft-deleted too
  (`current_stage = 'Deleted_Internal'`).

### The verbs: one interface, two implementations

This is the single most important design idea in MLflow, and ru-flow copies it:

```text
mlflow.log_metric() ─▶ MlflowClient ─▶ AbstractStore ─┬─▶ SqlAlchemyStore  (local DB: "sqlite:///mlflow.db")
                                                      └─▶ RestStore        (remote: "http://server:5000")
                                                                │
                              mlflow server: handlers.py ◀──────┘   (parse JSON → call SqlAlchemyStore → JSON)
```

The client doesn't care whether it talks to a DB file or a server: both are
"a store". And the server is just a thin translator from HTTP to the *same*
store interface. Once you see that, the REST API stops looking like 70 random
endpoints and starts looking like "the store interface, serialized".

### The wire format

Each endpoint is defined as a protobuf message (`service.proto`), but on the
wire it is **JSON**: `handlers.py` parses the JSON body into the protobuf
message, validates it, calls the store, then turns the response message back
into JSON with `message_to_json`. Some quirks that matter for compatibility:

* field names are the proto names (`experiment_id`, not `experimentId`);
* int64 values are emitted as JSON *numbers* (stock protobuf would emit strings;
  MLflow patches that);
* empty fields are omitted, not sent as `null`;
* errors are `{"error_code": "RESOURCE_DOES_NOT_EXIST", "message": "..."}` with
  a matching HTTP status.

### The search language

`search_runs(filter_string="metrics.loss < 0.5 and params.model = 'tree'")` is a
tiny SQL-like language. MLflow parses it with `sqlparse`, validates it per
entity (which keys and comparators are legal for runs vs. models vs.
experiments), and turns each clause into a SQLAlchemy join. Page tokens are
base64-encoded JSON offsets.

---

## 2. Where MLflow's weight comes from

Before optimizing, you need a *cost model*: where do the megabytes and CPU
seconds actually go? Measuring `mlflow server` 3.18.2 with default settings:

* **16 processes.** A uvicorn web server, plus a background *job runner* that
  starts 8 `huey` consumer processes (they execute GenAI jobs like scorers and
  periodic tasks), plus their children.
* **~230 MB per Python process.** `import mlflow.server.handlers` alone loads
  ~2,300 modules in ~1.3 s (SQLAlchemy, alembic, pydantic, protobuf, FastAPI,
  Flask, pandas pieces...). Every process pays that again, because CPython
  can't share heap objects across processes, and reference counting writes to
  every object it touches, which defeats copy-on-write after `fork`.
* **Layering on every request.** HTTP → uvicorn (ASGI) → FastAPI → WSGI
  middleware → Flask → JSON → protobuf message → SQLAlchemy ORM objects → SQL,
  and the same chain backwards. Each layer allocates Python objects (~50-100
  bytes each, plus a dict per ORM instance).
* **The UI is a web app.** A 28 MB JavaScript bundle running in a browser:
  several processes (browser, renderer, GPU, network), a JS heap, React
  re-rendering a virtual DOM, and periodic polling while the tab is open.

None of this is "bad code". It's the normal price of Python plus a browser. The
point of ru-flow is that for *this* workload (a CRUD service over SQLite plus a
data-heavy UI) you can avoid paying it.

---

## 3. ru-flow's shape: one seam, six crates

```text
                 ┌──────────────────────── ruflow-core ─────────────────────────┐
                 │ entities · errors · validation · search DSL · store traits    │
                 │   trait TrackingStore   trait RegistryStore   trait ArtifactRepo│
                 └──────────▲───────────────────────▲─────────────────────────────┘
                            │ implements             │ implements
               ┌────────────┴─────────┐   ┌──────────┴───────────┐
               │ ruflow-store          │   │ ruflow-client         │
               │ SqliteStore (rusqlite)│   │ RestStore (ureq)      │
               │ LocalArtifactRepo, gc │   │ MlflowClient, ActiveRun│
               └────────────▲─────────┘   └──────────▲───────────┘
                            │ Arc<dyn TrackingStore>  │
               ┌────────────┴─────────┐   ┌──────────┴───────────┐
               │ ruflow-server (axum)  │   │ ruflow-ui (egui)      │
               │ HTTP ⇄ store calls    │   │ works on *either* impl │
               └────────────▲─────────┘   └──────────▲───────────┘
                            └──────── ruflow-cli ─────┘   one binary: `ruflow`
```

**Theory.** This is MLflow's "one interface, two implementations" idea, made
explicit with Rust traits. A trait is a contract; `Arc<dyn TrackingStore>` is "some
store, I don't care which". The payoff is big:

* the **server** is just `HTTP → trait call → JSON`;
* the **UI** takes an `MlflowClient` and never knows if it is reading a local
  `mlflow.db` directly (zero network, zero server) or a remote server;
* **tests** run the same flows against both implementations.

**Practice.** `crates/ruflow-core/src/store.rs` is the contract (~70 methods,
mirroring MLflow's `AbstractStore` + `AbstractRegistryStore`).
`MlflowClient::new` in `crates/ruflow-client/src/lib.rs` resolves the URI exactly
like MLflow (argument → `MLFLOW_TRACKING_URI` → `sqlite:///mlflow.db`) and picks
the implementation. A relative database path becomes absolute there, so the code that
the app offers to copy works from any folder.

---

## 4. Storage: SQLite, the schema as a contract

### Same schema, byte for byte

**Theory.** The cheapest migration is the one you don't need. ru-flow embeds
the DDL of MLflow's SQLite schema (`crates/ruflow-store/src/sql/`) and
stamps the same alembic revision. The database file *is* the
interface, so Python MLflow and ru-flow can take turns on the same
`mlflow.db`. That decision forces honesty: every quirk (NaN flags,
`latest_metrics`, how trace names are stored, `Deleted_Internal`) has to be
reproduced exactly, or the other side reads garbage.

### Two schemas, and the ones ru-flow doesn't know

**Theory.** A contract has versions. MLflow changes its schema in some releases, and
the alembic revision in the table `alembic_version` says which one a file has:

| MLflow | Revision | Difference |
|---|---|---|
| 3.18.2 | `f4a9b2c7d1e6` | |
| 3.19.0 | `a8f7c2d654e9` | column `endpoints.exclude_content`, table `scorer_tags` |

ru-flow uses only one of the two additions, the tags of scorers. On a 3.18.2 file, scorers work
without them, and setting one is refused with the reason. All other queries are the same for both,
and a file keeps the schema it came with. Only a *new* database needs a choice
(`--mlflow-schema`, `RUFLOW_MLFLOW_SCHEMA`). The default is 3.19.0. The older one matters to
people who also open the file with MLflow itself: MLflow 3.18.2 refuses a 3.19.0 database,
MLflow 3.19.0 upgrades a 3.18.2 one in place without asking, and 3.19.0 needs
Python 3.11, so not everybody can update.

With any other revision, or none, ru-flow can't know what a write would break. An insert
that leaves out a new column may fail, or worse, succeed. Refusing to open the file would
hide data that is probably readable, so the database opens **read-only**. Each layer then does
what its user needs:

* the store refuses every write with `PERMISSION_DENIED` (HTTP 403) and leaves the file as it
  is, down to the journal mode;
* `notices()` says in plain words what was found and what to do. It goes to the log once, and the
  app shows it at the top of every page;
* `ruflow server` doesn't start: a tracking server that can't write is an error that is
  better found now than when the first training run ends.

**Practice.** `MlflowSchema`, `StoreOptions` and `Notice` are in
`crates/ruflow-store/src/options.rs`. `SqliteStore::open_with` in `src/sqlite/mod.rs` reads the
revision *before* it sets the journal mode, because that setting is stored in the file. All
writes go through one function, `SqliteStore::write`, so the check is in one place;
`PRAGMA query_only` backs it up.

### SQLite concurrency, in one paragraph

SQLite allows many readers and one writer. In the default rollback-journal mode
a writer blocks readers. ru-flow turns on **WAL** (write-ahead log): writes
append to `mlflow.db-wal`, readers keep reading the old snapshot, and a
checkpoint folds the log back into the main file later. Readers never block the
writer and vice versa. `synchronous = NORMAL` in WAL mode only fsyncs at
checkpoints. You can lose the last transactions on power loss, but the database
can't be corrupted. That's the right trade for experiment tracking.

**Practice.** `crates/ruflow-store/src/sqlite/mod.rs`: the pragmas
(`foreign_keys`, `busy_timeout`, `case_sensitive_like` exactly like MLflow, plus
WAL), and a small connection pool (a `Mutex<Vec<Connection>>` stack: take one,
give it back on drop). Every mutation runs in one transaction, so `log_batch`
with 1,000 metrics is one fsync, not 1,000.

### A database on a network drive: send the questions, not the file

**Theory.** WAL has a price: every program that has the database open shares a
piece of memory with the others (`mlflow.db-shm`), to agree on what is in the
log. Programs on one computer can do that. Two computers can't, so
[WAL doesn't work over a network drive](https://www.sqlite.org/wal.html). The
classic rollback-journal mode needs no shared memory, only file locks. But some
network drives get locks wrong: two computers both believe that they are the only
writer, and the file is damaged. So SQLite advises to
[keep the file on the computer that runs the database code](https://sqlite.org/useovernet.html).
For MLflow that's easy, because it already has a protocol for it: one computer
runs the server next to the file, and everybody else speaks HTTP.

**Practice.** For a team, run `ruflow server` on the computer that has the file
(section 10 has the commands). If you open a file on a network drive anyway,
ru-flow does what it can. `crates/ruflow-store/src/drive.rs` asks the operating
system once what kind of drive it is. If it's a network drive, or if ru-flow can't
tell (FUSE can be sshfs or a local disk), `crates/ruflow-store/src/sqlite/journal.rs`
uses the classic mode with `synchronous = FULL`, and a warning says what to do.
The file itself remembers WAL mode, for every program that opens it later, so
ru-flow also switches such a file back. That needs the file for a moment without
other programs. If one keeps it open, ru-flow stops with an error instead of using
WAL silently.

### The search DSL: lexer → parser → validator → SQL

**Theory.** It's a classic compiler pipeline, in miniature:

1. **Lexer**: characters → tokens (`metrics.loss`, `<`, `0.5`, `AND`, quoted
   identifiers like `` tags.`my tag` ``).
2. **Parser** (recursive descent): tokens → a list of `Clause { entity, key,
   op, value }`. MLflow's grammar is just `clause (AND clause)*`, so it's small.
3. **Validator**, per entity: is `LIKE` allowed on metrics? (no) Is the value a
   number? Same rules and same error messages as MLflow, because clients show
   them to users.
4. **Code generation**: each clause becomes a parameterized SQL fragment
   (a `JOIN`/`EXISTS` on the right table). Values are always bound parameters,
   never string-concatenated. That makes SQL injection impossible by
   construction.

**Practice.** `crates/ruflow-core/src/search.rs` (lexer, parser, validators,
tests with MLflow's own examples) and `crates/ruflow-store/src/sqlite/search_sql.rs`
(the SQL compiler).

### Garbage collection by walking the foreign-key graph

**Theory.** Hard-deleting a run means deleting rows in a dozen tables that
reference it (metrics, params, tags, inputs, traces, spans, assessments...).
MLflow keeps a hand-written list. ru-flow asks SQLite for the schema's
foreign keys (`pragma_foreign_key_list`) and walks the graph recursively, so
`gc` stays correct even if a table is added. It's a depth-first traversal of
the "who points at me" graph, skipping `ON DELETE SET NULL` edges.

**Practice.** `crates/ruflow-store/src/sqlite/gc.rs`, used by `ruflow gc
--older-than 30d`.

---

## 5. The server: a small async front on a synchronous core

**Theory: async vs. threads.** An async runtime (tokio) shines when you have
many connections that mostly *wait* (on the network). A thread per connection
would burn ~2-8 MB of stack each; async tasks cost a few hundred bytes. But
SQLite calls are synchronous and CPU/disk-bound. If you run them directly on an
async worker thread, that thread can't serve anything else until the query
finishes. The standard answer: async for I/O, and push blocking work to a
**bounded blocking pool** (`spawn_blocking`).

```text
socket ─▶ tokio (2 async workers) ─▶ axum router ─▶ dispatch ─▶ spawn_blocking ─▶ handler(&AppState, &Req)
                                                                                    └─▶ dyn TrackingStore
```

So the whole server is: 2 async threads for networking, up to 8 blocking threads
for queries, created lazily. At idle that's 8 MB of memory and literally zero
CPU: nothing polls and nothing wakes up.

**Practice.**

* `crates/ruflow-server/src/api.rs`: a **data-driven route table**. Each MLflow
  endpoint is one line `(Method, "/runs/log-batch", log_batch)`, mounted under
  `/api/2.0/mlflow` and `/ajax-api/2.0/mlflow` (and the v3 trace routes). The
  71 handlers are plain functions `fn(&AppState, &Req) -> Result<Value>`. They are
  easy to read and easy to test.
* `crates/ruflow-server/src/scorers.rs`: the eight calls for scorers (judges), under
  `/api/3.0/mlflow/scorers`. MLflow checks the types of their parameters more strictly, so they
  read a request in their own way. What a scorer may contain is checked in
  `crates/ruflow-core/src/scorers.rs`. Its JSON is stored as text, and only the model is ever
  changed in it: an endpoint of MLflow's AI Gateway is stored by id and shown by name.
* `crates/ruflow-server/src/req.rs`: one request type that reads GET query
  strings (including repeated keys like `experiment_ids=1&experiment_ids=2`) and
  JSON bodies the same way, like MLflow's `_get_request_message`.
* Artifact proxy: streamed uploads and downloads (`/api/2.0/mlflow-artifacts/...`)
  so a 2 GB checkpoint never sits in memory.
* `crates/ruflow-server/src/otlp.rs`: OpenTelemetry spans arrive as protobuf on
  `/v1/traces`. Instead of a codegen step, the handful of OTLP messages we need
  are hand-written `prost` structs, then converted into MLflow's span JSON.
* `crates/ruflow-server/src/webhooks.rs`: registry events are POSTed with
  MLflow's HMAC-SHA256 signature (`v1,` + base64(HMAC(secret, "id.timestamp.payload"))),
  so receivers written for MLflow verify ru-flow's calls unchanged.

---

## 6. The desktop UI: immediate mode, reactive repaint

### Retained vs. immediate mode

**Theory.** Most GUI toolkits (and the browser DOM) are *retained mode*: you
build a tree of widget objects, keep it alive, and mutate it when data
changes. React adds a *virtual* tree on top and diffs it to find out what to
mutate. Flexible, but it's a lot of objects and a lot of bookkeeping.

*Immediate mode* (egui) flips it around: there is no widget tree. Every frame,
your code just runs top to bottom (`if ui.button("Delete").clicked() { ... }`)
and the library turns that into triangles. The UI is a **pure function of your
state**, recomputed when needed. For data apps like this one, that's a
great fit:

* there's no "UI state out of sync with data" class of bug: there's only data;
* memory is your data plus a vertex buffer, not data plus a DOM plus a JS heap;
* a table of 10,000 runs only lays out the ~30 visible rows (`egui_extras::TableBuilder`
  virtualizes rows).

### "Reactive repaint" is why idle CPU is zero

**Theory.** Immediate mode sounds wasteful ("redraw everything every frame?"),
and a naive loop at 60 fps would be. The trick is to *not run frames* unless
something changed. eframe sleeps on the OS event queue. A frame runs only on
input (mouse, keys, resize) or when code explicitly calls `request_repaint()`.
A frame for this UI takes well under a millisecond of CPU, so even while
you're scrolling the cost is tiny, and when you aren't touching it the process
is asleep. Measured: **0.00 s of CPU over 20 s idle.**

### Never block the UI thread

**Theory.** Any network or disk call on the UI thread freezes the window. The
classic solution is *message passing*: a worker does the slow thing and sends
the result back to the UI thread, which owns all state. ru-flow sends back a
**closure** (`Box<dyn FnOnce(&mut App)>`). The worker computes, packs "here's
how to apply my result" into a closure, and the UI thread runs it at the start
of the next frame. No locks around app state, no shared mutability, and the
borrow checker proves it.

A subtle race: you click run A, then quickly run B. A's response arrives
*after* B's and overwrites the page with stale data. Fix: a **navigation
generation token**. Every navigation bumps a counter; each job captures the
counter when it starts; results whose token is older than the current one are
dropped.

**Practice.** `crates/ruflow-ui/src/worker.rs` (the pool, 2 MB thread stacks,
wakes the UI with `request_repaint` when a job finishes), `src/app.rs`
(`Loadable<T>` = Idle / Loading / Ready / Failed, `load()`, the nav token,
routing with a back stack), `src/pages/*.rs` (one file per MLflow page).

### Same data budget as MLflow's UI

* Metric charts ask the server for **at most 320 points per metric** through
  `get-history-bulk-interval`, the same sampled endpoint and the same limit MLflow's
  React charts use. A run with a million steps still draws 320 points.
* Runs load in pages of 100 ("Load more"), like MLflow.
* Run colors use MLflow's palette **and** its hash function
  (`getStableColorForRun`), so a run has the same color in both UIs.

### Small things that add up

* **Icon fonts subset to ~23 KB.** egui rasterizes glyphs into a texture atlas.
  Shipping full emoji fonts would add ~740 KB to the binary and more to the atlas.
  ru-flow ships only the ~40 glyphs it draws, cut out with `fontTools`.
* **No multisampling, depth or stencil buffers** in the GL context: a 2D UI
  doesn't need them, and each would multiply framebuffer memory.
* Artifact previews are fetched on demand and capped at 8 MB. Only the image
  you're looking at stays in egui's texture cache: switching file or run
  calls `forget_image` on the previous one, so browsing 100 plots doesn't keep
  100 textures alive.

---

## 7. Measuring it honestly

**Theory: RSS lies, PSS doesn't.** RSS (resident set size) counts every page a
process has mapped in RAM, *including shared ones*. Sum RSS over 16 Python
processes that share `libpython` and you count it 16 times. PSS (proportional
set size) divides each shared page by the number of processes sharing it, so
summing PSS over a process tree gives the real footprint. My first
measurement of MLflow summed RSS and reported 3.3 GB; PSS says 2.4 GB. All
numbers in the README are PSS, read from `/proc/<pid>/smaps_rollup`.

**CPU** is `utime + stime` from `/proc/<pid>/stat`, summed over the tree,
before and after the workload.

**Fairness.** MLflow is measured three ways: defaults; with
`MLFLOW_SERVER_ENABLE_JOB_EXECUTION=false` (the job runner powers GenAI features
ru-flow doesn't have, so it's fair to turn it off); and additionally with
`--workers 1`. Even the leanest MLflow config is ~45x the memory and ~14x the
CPU for the same requests. The workload is driven by the *Python* client for
both servers, so client-side cost is identical.

**Caveats.** The UI was measured under Xvfb with Mesa's software renderer
(llvmpipe), which by itself accounts for ~63 MB of the 110 MB (`libLLVM` +
`libgallium` pages). On a machine with a GPU driver the number differs, in
either direction depending on the driver. The browser comparison is a headless
Chromium tab, which is *lighter* than a real desktop Chrome window.

---

## 8. Proving compatibility

Claiming "same API" is cheap. Here's how it was checked:

1. **Record the real thing.** A logging reverse proxy sat between the Python
   client / web UI and a real `mlflow server` 3.18.2 and wrote every request and
   response to a JSONL file. That's the ground truth for request shapes,
   response shapes, status codes and error messages.
2. **Replay against ru-flow and diff the shapes.** The same client script ran
   against ru-flow. A shape differ compared responses endpoint by endpoint
   (keys, types, nesting). The only differences left are intentional (aliases
   filled in model-version search results).
3. **Swap the databases.** Python MLflow read a database written by ru-flow
   (experiments, runs, metric histories, datasets, logged models, traces,
   registry), and `ruflow` read a database written by Python MLflow. For the
   schema of 3.19.0, new databases of both schemas were compared with the ones MLflow makes
   (tables, columns, indexes, foreign keys), and the Python clients of both versions
   logged to `ruflow server`.
4. **Rust client against Python server.** `MlflowClient` and the `ruflow` CLI
   talked to a real Python `mlflow server`, including artifacts.
5. **UI tour.** `RUFLOW_TOUR=<dir> ruflow ui` walks 15 screens and saves a
   screenshot of each (`crates/ruflow-ui/src/tour.rs`). That's how the
   screenshots in the README were made, and it's a cheap visual regression check.

---

## 9. Hands-on exercises

**1. Watch the database while Python logs to ru-flow.**

```bash
ruflow server --port 5000 &
python -c "
import mlflow; mlflow.set_tracking_uri('http://127.0.0.1:5000')
with mlflow.start_run():
    for s in range(5): mlflow.log_metric('loss', 1/(s+1), step=s)
"
sqlite3 mlflow.db "select key, value, step from metrics; select key, value, step from latest_metrics;"
```

You'll see 5 history rows but 1 `latest_metrics` row: that's the materialized
view from section 1.

**2. Open a Python MLflow database in the desktop app.** Point `ruflow ui
--tracking-uri sqlite:////abs/path/mlflow.db` at any existing database of MLflow
3.18.2 or 3.19.0. Nothing gets converted. Then change the revision in a *copy*
(`update alembic_version set version_num = 'x'`) and look at what the app says.

**3. Add an endpoint end to end.** Pick something tiny, like "count runs in an
experiment". Then:
(a) add `fn count_runs(&self, exp: &str) -> Result<i64>` to `TrackingStore` in
`ruflow-core/src/store.rs`;
(b) implement it in `ruflow-store/src/sqlite/tracking.rs` (`SELECT count(*) ...`);
(c) implement it in `ruflow-client/src/rest.rs` by calling your new endpoint;
(d) add a handler + one line in the route table in `ruflow-server/src/api.rs`.
The compiler tells you every place you forgot. That's the trait seam working
for you.

**4. Add a UI page.** Add a `Route` variant in `ruflow-ui/src/app.rs`, a
`Loadable<YourData>` field on `App`, call `app.load(...)` in `enter()` with a
closure that hits the store on a worker thread, and draw it in
`pages/your_page.rs`. Look at `pages/experiments.rs` as the smallest complete
example.

**5. Profile it yourself.**

```bash
ruflow ui &   # wait until it's drawn
awk '/^Pss:/{print $2/1024 " MB"}' /proc/$!/smaps_rollup
grep -E 'utime|stime' /proc/$!/stat   # or: ps -o time= -p $!
```

Then leave it alone for a minute and check that CPU time hasn't moved.

---

## 10. Trade-offs and what's next

* **SQLite only.** It's MLflow's default, and it covers a team: run `ruflow server`
  on the computer that has the file, and let the others connect to it.

  ```bash
  ruflow server --host 0.0.0.0 --port 5000                   # next to mlflow.db
  ruflow ui --tracking-uri http://that-computer:5000         # everybody else
  ```

  Don't share the file itself on a network drive. WAL needs shared memory, which
  two computers don't have, and the classic mode needs file locks, which some
  network drives get wrong (section 4). ru-flow has no login, so keep the port
  inside a network that you trust. PostgreSQL/MySQL would mean a second SQL dialect
  for the search compiler. The trait seam makes it an additive change.
* **Offset page tokens** (like MLflow): simple and compatible, but O(n) to skip
  deep pages. Keyset pagination would be faster for huge experiments, at the cost
  of compatibility with tokens MLflow issued.
* **Local and proxied artifacts only.** S3/GCS/Azure are each an
  `ArtifactRepo` implementation away. The trait is in `ruflow-core/src/store.rs`.
* **Not ported:** model flavors / autolog / evaluate (they live in Python and
  keep working against ru-flow), the GenAI evaluation stack except for storing
  judges (automatic evaluation, evaluation datasets, assessment writes, issue
  detection, review queues), the AI Gateway, auth, workspaces, Projects, `db upgrade`, and a few UI views (contour
  plot, run grouping, saved chart configs). See the README for the full list.
