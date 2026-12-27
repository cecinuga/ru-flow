//! Linux: gives the window the ru-flow icon when ru-flow isn't installed.
//!
//! A Linux window doesn't show an icon of its own. It has an *app id*, and the desktop
//! looks for a file named `<app id>.desktop`, which says which icon to use. On Wayland
//! winit has no other way to set one, and GNOME also ignores the icon that a window sends
//! on X11. Our packages install `ruflow.desktop`. A program that comes straight from
//! `cargo build` has no such file, so the dock showed a gear.
//!
//! In that case the app writes an entry for itself in the user's data folder. The entry is
//! hidden from the applications menu, and has a name of its own: a `ruflow.desktop` in the
//! home folder would win over the one that a package installs later.

use std::path::{Path, PathBuf};

const INSTALLED: &str = "ruflow";
const PORTABLE: &str = "ruflow-portable";

/// The app id for the window. Writes the desktop entry if none is installed.
pub fn app_id() -> &'static str {
    // The snap can't see the menu entry that snapd made for it outside the sandbox.
    if std::env::var_os("SNAP_NAME").is_some_and(|n| n == INSTALLED) {
        return INSTALLED;
    }
    let absolute = |p: PathBuf| p.is_absolute().then_some(p); // the XDG rules skip others
    let Some(data_home) = std::env::var_os("XDG_DATA_HOME")
        .and_then(|d| absolute(d.into()))
        .or_else(|| Some(absolute(std::env::var_os("HOME")?.into())?.join(".local/share")))
    else {
        return INSTALLED;
    };
    let data_dirs = std::env::var_os("XDG_DATA_DIRS")
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let data_dirs: Vec<_> = std::env::split_paths(&data_dirs).collect();

    let id = std::env::current_exe().and_then(|exe| app_id_in(&data_home, &data_dirs, &exe));
    id.unwrap_or_else(|e| {
        log::warn!("could not write a desktop entry, so the icon may be missing: {e}");
        INSTALLED
    })
}

fn app_id_in(data_home: &Path, data_dirs: &[PathBuf], exe: &Path) -> std::io::Result<&'static str> {
    let entry_in = |dir: &Path, id: &str| dir.join(format!("applications/{id}.desktop"));
    let ours = entry_in(data_home, PORTABLE);
    let icon = data_home.join("ruflow/icon.png");

    let mut dirs = std::iter::once(data_home).chain(data_dirs.iter().map(PathBuf::as_path));
    if dirs.any(|dir| entry_in(dir, INSTALLED).is_file()) {
        // Installed after we wrote ours: that one isn't needed anymore.
        let _ = std::fs::remove_file(ours);
        let _ = std::fs::remove_file(icon);
        return Ok(INSTALLED);
    }

    write_if_changed(&icon, crate::ICON_PNG)?;
    write_if_changed(&ours, entry(exe, &icon).as_bytes())?;
    Ok(PORTABLE)
}

/// The desktop reloads its list of apps on every write, so only write when needed.
fn write_if_changed(path: &Path, content: &[u8]) -> std::io::Result<()> {
    if std::fs::read(path).is_ok_and(|old| old == content) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, content)
}

fn entry(exe: &Path, icon: &Path) -> String {
    // Desktops skip an entry whose program doesn't exist, so the real path matters. It
    // needs two rounds of escaping: as a quoted argument, then as a value in the file.
    let mut arg = String::new();
    for c in exe.to_string_lossy().chars() {
        match c {
            '"' | '`' | '$' | '\\' => arg.extend(['\\', c]),
            '%' => arg.push_str("%%"),
            _ => arg.push(c),
        }
    }
    let value = |s: &str| s.replace('\\', "\\\\").replace('\n', "\\n");
    format!(
        "[Desktop Entry]\n\
         # Written by ru-flow, because it runs without being installed. It only gives the\n\
         # window its icon, and you can delete it.\n\
         Type=Application\n\
         Name=ru-flow\n\
         Exec=\"{}\" ui\n\
         Icon={}\n\
         Terminal=false\n\
         NoDisplay=true\n\
         StartupWMClass={PORTABLE}\n",
        value(&arg),
        value(&icon.to_string_lossy()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An empty folder with a `home` and a `system` data folder, removed afterwards.
    struct Dirs(PathBuf);

    impl Dirs {
        fn new(test: &str) -> Dirs {
            let dir = std::env::temp_dir().join(format!("ruflow-{test}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("system/applications")).unwrap();
            Dirs(dir)
        }

        fn home(&self) -> PathBuf {
            self.0.join("home")
        }

        fn app_id(&self) -> &'static str {
            app_id_in(
                &self.home(),
                &[self.0.join("system")],
                Path::new("/opt/ruflow"),
            )
            .unwrap()
        }

        fn install(&self) {
            std::fs::write(self.0.join("system/applications/ruflow.desktop"), "").unwrap();
        }
    }

    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn an_installed_package_is_left_alone() {
        let dirs = Dirs::new("installed");
        dirs.install();
        assert_eq!(dirs.app_id(), "ruflow");
        assert!(!dirs.home().exists());
    }

    #[test]
    fn without_a_package_the_window_gets_an_entry_with_the_logo() {
        let dirs = Dirs::new("portable");
        assert_eq!(dirs.app_id(), "ruflow-portable");

        // The name of the file has to be the app id: that's how the desktop finds it.
        let file = dirs.home().join("applications/ruflow-portable.desktop");
        let text = std::fs::read_to_string(file).unwrap();
        let icon = text.lines().find_map(|l| l.strip_prefix("Icon=")).unwrap();
        assert_eq!(std::fs::read(icon).unwrap(), crate::ICON_PNG);
        assert!(text.contains("\nExec=\"/opt/ruflow\" ui\n"));
        assert!(text.contains("\nNoDisplay=true\n"));
    }

    #[test]
    fn a_package_installed_later_takes_over() {
        let dirs = Dirs::new("later");
        dirs.app_id();
        dirs.install();
        assert_eq!(dirs.app_id(), "ruflow");
        assert!(!dirs
            .home()
            .join("applications/ruflow-portable.desktop")
            .exists());
        assert!(!dirs.home().join("ruflow/icon.png").exists());
    }

    #[test]
    fn special_characters_in_the_path_are_escaped() {
        let text = entry(Path::new(r#"/a b/100%/$x"\y"#), Path::new("/i.png"));
        assert!(
            text.contains(r#"Exec="/a b/100%%/\\$x\\"\\\\y" ui"#),
            "{text}"
        );
    }
}
