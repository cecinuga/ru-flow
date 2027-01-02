//! Starting `ruflow` without arguments: help in a terminal, the desktop app from Finder.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const RUFLOW: &str = env!("CARGO_BIN_EXE_ruflow");

/// A new, empty folder.
fn folder(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn command(program: &Path, working_folder: &Path, home: &Path) -> Command {
    let mut c = Command::new(program);
    c.current_dir(working_folder)
        .env("HOME", home)
        .env_remove("MLFLOW_TRACKING_URI")
        .env_remove("MLFLOW_DEFAULT_ARTIFACT_ROOT")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

/// Runs a command that has to end by itself. The app wouldn't, so there is a limit.
fn run(mut command: Command) -> Output {
    let mut child = command.spawn().unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(60) {
            child.kill().unwrap();
            let out = child.wait_with_output().unwrap();
            panic!("{command:?} still ran after a minute: {out:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

fn assert_prints_help(program: &Path, working_folder: &Path, home: &Path) {
    let case = format!("{} in {}", program.display(), working_folder.display());
    let out = run(command(program, working_folder, home));
    let text = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{case}: {text}");
    assert!(text.contains("Usage: ruflow"), "{case}: {text}");
    assert!(text.contains("server"), "{case}: {text}");
    assert!(!home.join("mlflow.db").exists(), "{case} made a database");
}

// Guard: also passes before the fix.
// Windows opens the app if the process has a console of its own. Here it shares the console of
// this test, like in a terminal. The other case needs a new window, so it isn't tested.
#[test]
fn prints_the_help_in_a_normal_folder() {
    let dir = folder("normal-folder");
    assert_prints_help(Path::new(RUFLOW), &dir, &dir);
}

/// Finder starts an app without arguments and with `/` as working folder.
#[cfg(target_os = "macos")]
mod finder {
    use super::*;

    /// Copies the program to `path` inside a new folder, next to an empty home folder.
    fn install(test: &str, path: &str) -> (PathBuf, PathBuf) {
        // Resolved, because the temporary folder may be behind a link.
        let dir = folder(test).canonicalize().unwrap();
        let program = dir.join(path);
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::copy(RUFLOW, &program).unwrap();
        let home = dir.join("home");
        std::fs::create_dir(&home).unwrap();
        (program, home)
    }

    /// Whether the database in `home` exists and keeps artifacts in `home/mlruns`. New rows are
    /// in the -wal file at first. SQLite stores text as it is, so there is no need to open it
    /// (which would create it).
    #[cfg(feature = "ui")]
    fn data_is_in(home: &Path) -> bool {
        let artifacts = format!("{}/mlruns/0", home.display());
        ["mlflow.db", "mlflow.db-wal"].iter().any(|file| {
            let bytes = std::fs::read(home.join(file)).unwrap_or_default();
            bytes
                .windows(artifacts.len())
                .any(|part| part == artifacts.as_bytes())
        })
    }

    // The app makes its database before its window, and only the app does so without arguments.
    // So this works with and without a screen, where the app stops with an error afterwards.
    #[cfg(feature = "ui")]
    #[test]
    fn opens_the_app_with_its_data_in_the_home_folder() {
        // Users rename apps, so the name has to be free.
        let (program, home) = install("finder", "My tracker.app/Contents/MacOS/ruflow");
        let mut app = command(&program, Path::new("/"), &home).spawn().unwrap();
        let start = Instant::now();
        let mut running = true;
        while running && !data_is_in(&home) && start.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(20));
            running = app.try_wait().unwrap().is_none();
        }
        let _ = app.kill();
        let out = app.wait_with_output().unwrap();
        assert!(
            data_is_in(&home),
            "expected mlflow.db with artifacts in {}/mlruns, found {:?}, still running: {running}, {out:?}",
            home.display(),
            std::fs::read_dir(&home).unwrap().collect::<Vec<_>>(),
        );
    }

    // Guard: also passes before the fix.
    #[test]
    fn prints_the_help_in_a_terminal() {
        let (program, home) = install("terminal", "ru-flow.app/Contents/MacOS/ruflow");
        let projects = home.join("projects");
        std::fs::create_dir(&projects).unwrap();
        assert_prints_help(&program, &projects, &home);
        // A new terminal window starts in the home folder.
        assert_prints_help(&program, &home, &home);
    }

    // Guard: also passes before the fix.
    #[test]
    fn prints_the_help_outside_of_an_app() {
        for path in [
            "ruflow",
            "Contents/MacOS/ruflow",
            "tracker/Contents/MacOS/ruflow",
            "tracker.app/ruflow",
        ] {
            let (program, home) = install("outside", path);
            assert_prints_help(&program, Path::new("/"), &home);
        }
    }

    // Guard: also passes before the fix.
    #[test]
    fn respects_arguments() {
        let (program, home) = install("arguments", "ru-flow.app/Contents/MacOS/ruflow");
        let root = Path::new("/");

        let mut version = command(&program, root, &home);
        version.arg("--version");
        let out = run(version);
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert_eq!(text.trim(), concat!("ruflow ", env!("CARGO_PKG_VERSION")));

        // Also the working folder stays: this looks for /mlflow.db, where macOS lets nobody write.
        let mut search = command(&program, root, &home);
        search.args(["experiments", "search"]);
        let out = run(search);
        assert!(!home.join("mlflow.db").exists(), "{out:?}");
    }
}
