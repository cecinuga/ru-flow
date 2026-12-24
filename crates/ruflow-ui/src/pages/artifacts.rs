//! Artifact browser: lazy file tree + preview (text, JSON, YAML, images).

use crate::app::{App, Loadable};
use crate::widgets::{self as w, pal};
use egui::{RichText, Ui};
use ruflow_core::entities::FileInfo;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_PREVIEW: usize = 8 * 1024 * 1024;

#[derive(Clone)]
pub enum Source {
    /// Run artifacts (resolved through the run, works with servers that don't proxy).
    Run(String),
    /// A raw artifact root URI (e.g. a logged model's location).
    Root(String),
}

pub enum Preview {
    Text(String),
    Image(Arc<[u8]>),
    Binary(usize),
}

#[derive(Default)]
pub struct Browser {
    pub source: Option<SourceKey>,
    pub tree: HashMap<String, Loadable<Vec<FileInfo>>>,
    pub open: HashSet<String>,
    pub selected: Option<String>,
    pub preview: Loadable<Preview>,
    pub bytes: Option<Arc<[u8]>>,
    /// URI of the image currently held in egui's image cache (freed on switch).
    pub shown_image: Option<String>,
}

/// Identity of the browsed source, used to reset state when it changes.
#[derive(Clone, PartialEq, Eq)]
pub struct SourceKey(String);

pub type Access = fn(&mut App) -> &mut Browser;

fn key_of(s: &Source) -> SourceKey {
    match s {
        Source::Run(r) => SourceKey(format!("run:{r}")),
        Source::Root(u) => SourceKey(format!("root:{u}")),
    }
}

fn list(
    c: &ruflow_client::MlflowClient,
    src: &Source,
    path: Option<&str>,
) -> ruflow_core::Result<Vec<FileInfo>> {
    match src {
        Source::Run(r) => c.list_artifacts(r, path),
        Source::Root(u) => c.artifacts.list(u, path),
    }
}

fn read(c: &ruflow_client::MlflowClient, src: &Source, path: &str) -> ruflow_core::Result<Vec<u8>> {
    match src {
        Source::Run(r) => c.download_artifact(r, path),
        Source::Root(u) => c.artifacts.read(u, path),
    }
}

pub fn reset_if_changed(b: &mut Browser, src: &Source, ctx: &egui::Context) {
    let k = key_of(src);
    if b.source.as_ref() != Some(&k) {
        if let Some(old) = b.shown_image.take() {
            ctx.forget_image(&old);
        }
        *b = Browser {
            source: Some(k),
            ..Default::default()
        };
    }
}

fn load_dir(app: &mut App, access: Access, src: &Source, dir: &str) {
    access(app).tree.insert(dir.to_string(), Loadable::Loading);
    let (s, d) = (src.clone(), dir.to_string());
    let d2 = d.clone();
    app.load(
        move |c| {
            let mut v = list(c, &s, (!d.is_empty()).then_some(d.as_str()))?;
            v.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.path.cmp(&b.path)));
            Ok(v)
        },
        move |app, r| {
            access(app).tree.insert(d2, r);
        },
    );
}

pub fn select(app: &mut App, access: Access, src: &Source, path: &str, size: Option<i64>) {
    let b = access(app);
    b.selected = Some(path.to_string());
    b.bytes = None;
    if size.unwrap_or(0) as usize > MAX_PREVIEW {
        b.preview = Loadable::Ready(Preview::Binary(size.unwrap_or(0) as usize));
        return;
    }
    b.preview = Loadable::Loading;
    let (s, p) = (src.clone(), path.to_string());
    let p2 = p.clone();
    app.load(
        move |c| read(c, &s, &p),
        move |app, r: Loadable<Vec<u8>>| {
            let b = access(app);
            if b.selected.as_deref() != Some(p2.as_str()) {
                return;
            }
            b.preview = match r {
                Loadable::Ready(bytes) => {
                    let lower = p2.to_lowercase();
                    let arc: Arc<[u8]> = bytes.into();
                    b.bytes = Some(arc.clone());
                    if [".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp"]
                        .iter()
                        .any(|e| lower.ends_with(e))
                    {
                        Loadable::Ready(Preview::Image(arc))
                    } else {
                        match std::str::from_utf8(&arc) {
                            Ok(t) if lower.ends_with(".json") => {
                                Loadable::Ready(Preview::Text(w::pretty_json(t)))
                            }
                            Ok(t) => Loadable::Ready(Preview::Text(t.to_string())),
                            Err(_) => Loadable::Ready(Preview::Binary(arc.len())),
                        }
                    }
                }
                Loadable::Failed(e) => Loadable::Failed(e),
                _ => Loadable::Loading,
            };
        },
    );
}

/// The user's Downloads folder, or their home folder if there is none.
fn download_dir() -> PathBuf {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    // In a snap, HOME is a folder of the snap itself, for one version of it.
    let home = env("SNAP_REAL_HOME")
        .or_else(|| env("HOME"))
        .or_else(|| env("USERPROFILE"))
        .unwrap_or_else(|| ".".into());
    let config = env("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    let user_dirs = std::fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default();
    xdg_download_dir(&user_dirs, &home)
        .into_iter()
        .chain([home.join("Downloads")])
        .find(|d| d.is_dir())
        .unwrap_or(home)
}

/// Linux desktops translate folder names ("Scaricati") and list them in `user-dirs.dirs`,
/// as `XDG_DOWNLOAD_DIR="$HOME/Scaricati"` or with an absolute path.
fn xdg_download_dir(user_dirs: &str, home: &Path) -> Option<PathBuf> {
    let value = user_dirs
        .lines()
        .find_map(|l| l.trim().strip_prefix("XDG_DOWNLOAD_DIR="))?
        .trim_matches('"');
    Some(match value.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => home.join(value),
    })
}

pub fn ui(app: &mut App, ui: &mut Ui, access: Access, src: Source, uri_label: &str) {
    reset_if_changed(access(app), &src, ui.ctx());
    if !access(app).tree.contains_key("") {
        load_dir(app, access, &src, "");
    }
    let p = pal(ui);
    let h = ui.available_height();
    let mut clicked_dir: Option<String> = None;
    let mut clicked_file: Option<(String, Option<i64>)> = None;
    egui::Panel::left("art-tree")
        .default_size(290.0)
        .min_size(220.0)
        .resizable(true)
        .frame(egui::Frame::new().inner_margin(egui::Margin {
            left: 0,
            right: 8,
            top: 0,
            bottom: 0,
        }))
        .show(ui, |ui| {
            egui::ScrollArea::both()
                .id_salt("art-tree-scroll")
                .max_height(h)
                .show(ui, |ui| {
                    fn walk(
                        ui: &mut Ui,
                        b: &Browser,
                        dir: &str,
                        depth: usize,
                        cd: &mut Option<String>,
                        cf: &mut Option<(String, Option<i64>)>,
                    ) {
                        match b.tree.get(dir) {
                            Some(Loadable::Ready(files)) => {
                                if files.is_empty() && depth == 0 {
                                    w::secondary(ui, "No artifacts recorded");
                                }
                                for f in files {
                                    let name = f.path.rsplit('/').next().unwrap_or(&f.path);
                                    ui.horizontal(|ui| {
                                        ui.add_space(depth as f32 * 14.0);
                                        if f.is_dir {
                                            let open = b.open.contains(&f.path);
                                            let label = format!(
                                                "{} 🗀 {name}",
                                                if open { "▾" } else { "▸" }
                                            );
                                            if ui.selectable_label(false, label).clicked() {
                                                *cd = Some(f.path.clone());
                                            }
                                        } else {
                                            let sel =
                                                b.selected.as_deref() == Some(f.path.as_str());
                                            if ui
                                                .selectable_label(sel, format!("   🗋 {name}"))
                                                .clicked()
                                            {
                                                *cf = Some((f.path.clone(), f.file_size));
                                            }
                                        }
                                    });
                                    if f.is_dir && b.open.contains(&f.path) {
                                        walk(ui, b, &f.path, depth + 1, cd, cf);
                                    }
                                }
                            }
                            Some(Loadable::Failed(e)) => w::error_row(ui, e),
                            _ => {
                                ui.spinner();
                            }
                        }
                    }
                    walk(ui, access(app), "", 0, &mut clicked_dir, &mut clicked_file);
                });
        });
    egui::CentralPanel::default()
        .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 0)))
        .show(ui, |ui| {
            let (selected, bytes) = {
                let b = access(app);
                (b.selected.clone(), b.bytes.clone())
            };
            let Some(sel) = selected else {
                w::empty_state(
                    ui,
                    "Select a file to preview",
                    &format!("Artifacts are stored at {uri_label}"),
                );
                return;
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(&sel).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(bytes) = bytes.clone() {
                        if ui
                            .button("⬇ Download")
                            .on_hover_text("Save to your Downloads folder")
                            .clicked()
                        {
                            let name = sel.rsplit('/').next().unwrap_or("artifact").to_string();
                            let dest = download_dir().join(&name);
                            match std::fs::write(&dest, &bytes[..]) {
                                Ok(()) => app.toast(format!("Saved {}", dest.display())),
                                Err(e) => app.toast_err(format!("Could not save: {e}")),
                            }
                        }
                    }
                    let full = format!("{}/{}", uri_label.trim_end_matches('/'), sel);
                    w::copy_button(ui, &full);
                });
            });
            ui.separator();
            let b = access(app);
            let Some(pv) = b.preview.show(ui, "file") else {
                return;
            };
            match pv {
                Preview::Text(t) => {
                    let t = t.clone();
                    w::code_block(ui, &t, ui.available_height() - 20.0);
                }
                Preview::Image(bytes) => {
                    let bytes = bytes.clone();
                    // The URI is egui's cache key: make it unique per source so two
                    // runs' "plot.png" never collide, and drop the previous image.
                    let src_key = b.source.as_ref().map(|k| k.0.as_str()).unwrap_or("");
                    let uri = format!("bytes://{src_key}/{sel}");
                    if b.shown_image.as_deref() != Some(uri.as_str()) {
                        if let Some(old) = b.shown_image.replace(uri.clone()) {
                            ui.ctx().forget_image(&old);
                        }
                    }
                    egui::ScrollArea::both().show(ui, |ui| {
                        ui.add(
                            egui::Image::from_bytes(uri, egui::load::Bytes::Shared(bytes))
                                .max_width(ui.available_width())
                                .fit_to_original_size(1.0),
                        );
                    });
                }
                Preview::Binary(n) => {
                    ui.label(
                        RichText::new(format!("Binary file ({n} bytes): preview not available."))
                            .color(p.text_secondary),
                    );
                }
            }
        });
    if let Some(d) = clicked_dir {
        let b = access(app);
        if !b.open.remove(&d) {
            b.open.insert(d.clone());
            if !b.tree.contains_key(&d) {
                load_dir(app, access, &src, &d);
            }
        }
    }
    if let Some((f, size)) = clicked_file {
        select(app, access, &src, &f, size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_translated_downloads_folder() {
        let home = Path::new("/home/ada");
        let dir = |s: &str| xdg_download_dir(s, home);
        assert_eq!(
            dir("# comment\nXDG_DESKTOP_DIR=\"$HOME/Scrivania\"\nXDG_DOWNLOAD_DIR=\"$HOME/Scaricati\"\n"),
            Some("/home/ada/Scaricati".into())
        );
        assert_eq!(
            dir("XDG_DOWNLOAD_DIR=\"/data/dl\""),
            Some("/data/dl".into())
        );
        assert_eq!(dir("#XDG_DOWNLOAD_DIR=\"$HOME/x\""), None);
    }
}
