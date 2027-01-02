# Releasing ru-flow

How a commit becomes something that people can download, and why each step is there.
Like the [architecture guide](ARCHITECTURE.md): the idea first, then the practice.

1. [Make a release](#1-make-a-release)
2. [What the pipelines do](#2-what-the-pipelines-do)
3. [Why the packages are built this way](#3-why-the-packages-are-built-this-way)
4. [Publish the crates on crates.io](#4-publish-the-crates-on-cratesio)
5. [Publish the snap](#5-publish-the-snap)

---

## 1. Make a release

1. In `Cargo.toml`, set `version` (in one place under `[workspace.package]`, and in the five
   `ruflow-*` lines under `[workspace.dependencies]`). Run `cargo check` to update `Cargo.lock`.
2. In `CHANGELOG.md`, add a section `## <version>`. It becomes the text of the release.
3. Merge that into `main` through a pull request.
4. Tag the merged commit and push the tag:

   ```bash
   git switch main && git pull
   git tag -a v0.2 -m "ru-flow 0.2"
   git push origin v0.2
   ```

About 20 minutes later the release is public, with its files. `v0.2` is short for `v0.2.0`.
If the tag and `Cargo.toml` disagree, the pipeline stops before building anything.

If a build fails, nothing is published. Fix it on `main`, then move the tag:
`git tag -d v0.2 && git push origin :v0.2`, and tag again. Only do that while the release
doesn't exist yet. Once people may have downloaded a version, make a new one instead.

## 2. What the pipelines do

**Theory.** *Continuous integration* (CI) asks "is this change OK?" on every pull request.
*Continuous delivery* (CD) asks "can I hand this to people?", and does it. They are separate
files because they need different rights: CI runs on code that nobody has reviewed yet, so
it may only read. Only one job in the whole setup can write to the repository: `publish`.

**Practice.**

| File | Runs on | Does |
|---|---|---|
| `.github/workflows/ci.yml` | every pull request, every push to `main` | formatting, lints and tests, on Linux, Windows and macOS. On Linux, also databases on a network drive, and the packages for crates.io |
| `.github/workflows/release.yml` | every `v*` tag | CI again, builds the packages, tries them, publishes |
| the same, without publishing | pull requests that touch the packaging | finds a broken package before the tag |

A release is a chain, and each link has to hold before the next one starts:

```text
version ─┬─▶ linux ─┬─▶ try-linux (Ubuntu 22.04, 24.04, 26.04, Debian 12, 13) ─┐
licenses ┤          └─▶ snap (builds it and tries it) ─────────────────────────┤
         ├─▶ windows ─▶ try-windows ───────────────────────────────────────────┤
         └─▶ macos ─▶ try-macos (15, 15 on Intel, 26) ─────────────────────────┼─▶ publish ─┬─▶ snap-store
ci ────────────────────────────────────────────────────────────────────────────┘            └─▶ crates
```

The `try-*` jobs matter most. "It compiles" and "it installs on a clean machine and opens"
are different claims, and only the second one is what a user gets. So they install the real
package on a system that has never seen Rust, start the server, log a run, open the desktop
app on a virtual screen, let it visit every page, and count the screenshots.

You can run the Linux one yourself:

```bash
docker run --rm -v "$PWD:/src" -w /src debian:12 packaging/linux/try.sh dist/ruflow_0.1.0_amd64.deb
```

Two habits worth copying to other projects:

* **Actions are pinned to a commit** (`uses: actions/checkout@3d3c42e…`), not to a tag. A tag
  can be moved to different code by whoever controls that repository; a commit hash can't.
* **Release builds use no cache.** A cache is written by earlier runs, so using one would mean
  trusting those runs with the binary that people download.

## 3. Why the packages are built this way

**One `.deb` for five systems.** A Linux program asks for symbols of the C library (glibc)
by version. glibc keeps old versions of its symbols forever, but can't have the ones that were
added later. So a binary works on the glibc it was built with *and newer*, never older.
Building on the oldest system we support (Ubuntu 22.04, glibc 2.35) covers all the others.
To see it: `objdump -T target/release/ruflow | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1`.

**Libraries that no tool can see.** `$auto` in `[package.metadata.deb]` runs `dpkg-shlibdeps`,
which lists the libraries that the binary is *linked* to. But the window and OpenGL libraries are
opened at runtime with `dlopen`, because the program can't know in advance whether it will meet
X11 or Wayland. They are only strings in the binary, so they're listed by hand in
`crates/ruflow-cli/Cargo.toml`.

**Windows gets one self-contained `.exe`.** `-C target-feature=+crt-static` puts Microsoft's C
runtime inside the program. Without it, a PC without the "Visual C++ Redistributable" answers
"VCRUNTIME140.dll was not found".

**A console program with a window.** On Windows, a program declares in its header whether it's
a console or a GUI program. `ruflow` is both. It's marked as console, so that `ruflow server`
prints to the terminal, and it closes its own console window when it opens the app from the
Start menu (`crates/ruflow-cli/src/console.rs`).

**One Mac app for two processors.** Macs have either Apple silicon (`arm64`) or an Intel
processor (`x86_64`), and many people don't know which one is theirs. So the pipeline builds the
program twice, and `lipo` glues both into one *universal binary*. macOS runs the half that fits.
The price is a file of twice the size. To see it: `lipo -archs ru-flow.app/Contents/MacOS/ruflow`.

A Mac program also carries the oldest macOS it may start on. The compiler takes it from
`MACOSX_DEPLOYMENT_TARGET`, and Finder reads it in `Info.plist`, so both say 11.0. That is what
the app is *built* for. It's only *tested* on macOS 15 and 26, in `try-macos`.

**An app is a folder.** `ru-flow.app` holds the program, its icon, the licenses and
`Info.plist`, which tells macOS the name and the version. Finder starts the program without
arguments and in the folder `/`. ru-flow recognizes that, opens the desktop app, and keeps the
data in the home folder (`from_finder` in `crates/ruflow-cli/src/main.rs`).

**A signature that names nobody.** A Mac signature answers two questions: "is this program still
as it was built?" and "who made it?". Apple silicon refuses to start a program without an answer
to the first one. So `package.sh` adds an *ad-hoc* signature, which has checksums but no name.
It comes last, because any change to the app afterwards breaks it. The second answer needs a
certificate from Apple, which costs money every year. Without it, macOS blocks the app until the
user allows it once in the settings. The README says how.

**Unsigned, for now.** Windows warns about programs without a code-signing certificate, which
costs money or an application to a program for open source. `SHA256SUMS` proves that a
download is the file that the pipeline made, but doesn't remove the warning.

**Licenses travel with the binary.** MLflow's license (Apache-2.0, section 4) and those of
almost every library ask that their text goes along with every copy, compiled ones included. So
each package has `LICENSE`, `NOTICE` and `THIRD-PARTY-LICENSES.txt`. The last one is made by
`cargo-about` from the libraries in `Cargo.lock`. A new library under a license that isn't in
`about.toml` stops the release, so nobody ships one by accident.

## 4. Publish the crates on crates.io

**Theory.** GitHub releases are for people who want the program. crates.io is for Rust
developers: `cargo add ruflow-client` puts the client in their own project. The client uses
`ruflow-store` and `ruflow-core`, so those two are published as well. The other three crates are
only useful inside ru-flow. They say `publish = false`, so cargo refuses to upload them. Four
rules shape everything:

* **It's permanent.** You can't delete or overwrite a version. `cargo yank` only stops new
  projects from choosing it. Names are first come, first served.
* **A crate must stand on its own.** Cargo uploads one folder per crate, so nothing may point
  outside of it, and every `path = "..."` dependency also needs a `version`. That's why each crate
  has links to `LICENSE` and `NOTICE`: cargo replaces them with the real files. CI checks the
  result with `packaging/crates/try.sh`.
* **Dependencies go first.** crates.io refuses a crate whose dependencies it doesn't know yet.
  The order is `ruflow-core`, `ruflow-store`, `ruflow-client`. `cargo publish --workspace` works
  it out.
* **The version is a promise.** `cargo update` takes a project from 0.2.0 to 0.2.1 without asking,
  but not to 0.3.0. So a change that can break somebody's code, such as a new method in a store
  trait or a new field in a type of `ruflow-core`, needs 0.3.0.

**Practice, the first time.** The pipeline may only update crates that exist, so the
first version goes up by hand, after its GitHub release. Until then, the pipeline uploads nothing
and leaves a warning. Use Linux or macOS, because of the links.

1. Log in on [crates.io](https://crates.io) with GitHub, and confirm your email address under
   [Account Settings](https://crates.io/settings/profile).
2. Create a token under [API Tokens](https://crates.io/settings/tokens). Choose the scope
   `publish-new` and the shortest expiration. Treat it like a password.
3. Start from the released commit, and rehearse. The last command builds the three crates from
   exactly the files that would be uploaded, but uploads nothing:

   ```bash
   git fetch --tags
   git switch --detach v0.2
   packaging/crates/try.sh
   cargo publish --workspace --locked --dry-run
   ```
4. Publish. `cargo login` asks for the token, and `cargo logout` removes it from your computer:

   ```bash
   cargo login
   cargo publish --workspace --locked
   cargo logout
   ```

   If it stops halfway, upload the rest by name: `cargo publish --locked -p ruflow-store -p ruflow-client`.
5. Delete the token on crates.io. You won't need it again.
6. Check it like a user would, in an empty folder:

   ```bash
   cargo init --name try-ruflow
   cargo add ruflow-client
   cargo build
   ```

**From then on, without a token.** crates.io can trust the pipeline itself
([Trusted Publishing](https://crates.io/docs/trusted-publishing)). GitHub signs a statement such as
"this is `release.yml` in `cecinuga/ru-flow`", and crates.io answers with a token that lives for 30
minutes and is stored nowhere. Switch it on once for each crate:

1. Open *Settings* of the crate, and click *Add* next to *Trusted Publishing*:
   [ruflow-core](https://crates.io/crates/ruflow-core/settings/new-trusted-publisher),
   [ruflow-store](https://crates.io/crates/ruflow-store/settings/new-trusted-publisher),
   [ruflow-client](https://crates.io/crates/ruflow-client/settings/new-trusted-publisher).
2. Fill in the form, and click *Add*:

   | Field | Value |
   |---|---|
   | Publisher | GitHub |
   | Repository owner | `cecinuga` |
   | Repository name | `ru-flow` |
   | Workflow filename | `release.yml` |
   | Environment name | leave it empty |
3. Back in the settings, you can tick *Require trusted publishing for all new versions*. Then
   nobody can publish with a stolen token.

From the next release, the job "Upload the crates to crates.io" does the rest. It skips every
crate that already has this version, so you can re-run it after a problem. If crates.io refuses
the upload, check the form above, for all three crates.

## 5. Publish the snap

**Theory.** A `.deb` uses the libraries of the system it's installed on. A snap brings its own
and runs in a *sandbox*: it only sees what its recipe asks for (the `plugs` in
`snap/snapcraft.yaml`) and what the store or the user allows. For ru-flow, that means it can
open databases in the visible part of the home folder, and nowhere else unless the user runs
`sudo snap connect ruflow:removable-media`. In return, one snap runs on many Linux systems,
and it updates by itself.

The recipe compiles nothing. It unpacks the `.deb` from the release, so people get the same
program either way, and the version can't differ. The release pipeline builds the snap and
opens the app inside the sandbox before anything is published.

**Practice, the first time.** Create an account on [login.ubuntu.com](https://login.ubuntu.com),
then log in on the [store's dashboard](https://dashboard.snapcraft.io/) once to accept the
developer terms. Without that, `snapcraft` answers "Developer has not signed agreement". Then:

```bash
sudo snap install snapcraft --classic
snapcraft login
snapcraft register ruflow
```

`snapcraft` builds inside a clean container, which LXD runs. Set that up once too. Log out
and in again afterwards, so that your user really is in the `lxd` group:

```bash
sudo snap install lxd
sudo lxd init --auto
sudo usermod -aG lxd "$USER"
```

**The first version, by hand.** Put the released `.deb` in `dist/`, and nothing else. Then build
and upload. The store only takes the `.snap`, not the `.deb`:

```bash
mkdir -p dist
curl -fL --output-dir dist -O https://github.com/cecinuga/ru-flow/releases/download/v0.1/ruflow_0.1.0_amd64.deb
snapcraft pack
snapcraft upload --release=stable ruflow_0.1.0_amd64.snap
```

The store checks the upload by itself. If it passes, `sudo snap install ruflow` works for
everyone, and existing users get new versions within a day. To try a version on yourself
first, upload it with `--release=edge` and install it with `sudo snap install ruflow --edge`.

**Every later version, automatically.** After publishing a release, the pipeline uploads the
snap that it tested. For that, GitHub needs to act in your name, but it shouldn't have your
password. So you give it a *token* that can only upload and release this one snap:

```bash
snapcraft export-login --snaps=ruflow \
  --acls=package_access,package_push,package_update,package_release snap-token.txt
cat snap-token.txt
```

Copy the output into a [new repository secret](https://github.com/cecinuga/ru-flow/settings/secrets/actions/new)
named `SNAPCRAFT_STORE_CREDENTIALS`, then delete the file with `rm -f snap-token.txt`. Never
commit it: whoever has it can publish a snap to your users.

The token works for one year. After that, the job "Upload the snap to the store" fails, while
the GitHub release is still published. Make a new token, update the secret, and re-run only
that job. Without the secret, the job uploads nothing and leaves a warning.
