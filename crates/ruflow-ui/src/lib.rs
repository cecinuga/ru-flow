//! ruflow-ui: MLflow's web UI rebuilt as a native desktop app with egui.
//!
//! Design notes (the "why"):
//! * **Immediate mode** (egui): the UI is a pure function of state, redrawn on demand.
//!   No DOM, no virtual DOM, no JS heap: a few MB of RAM for the whole app.
//! * **Reactive repaint**: eframe only draws a frame when input arrives or a background
//!   job finishes, so an idle window uses ~0% CPU.
//! * **Same data layer as everything else**: the UI talks to the `TrackingStore` /
//!   `RegistryStore` traits, so it works on a local `mlflow.db` *or* a remote server.

mod app;
#[cfg(target_os = "linux")]
mod desktop_entry;
mod markdown;
mod pages;
mod prefs;
mod theme;
mod tour;
mod widgets;
mod worker;

use ruflow_client::MlflowClient;

const ICON_PNG: &[u8] = include_bytes!("images/window-icon.png");

/// Open the app and block until it is closed. `on_open` runs once the window exists.
pub fn run(
    client: MlflowClient,
    served: Option<std::net::SocketAddr>,
    on_open: impl FnOnce() + 'static,
) -> Result<(), Box<dyn std::error::Error>> {
    let title = format!("ruflow — {}", client.tracking_uri);
    // Without this the window shows eframe's own icon. (Wayland ignores it and takes the
    // icon from the desktop file that matches the app id.)
    let icon = eframe::icon_data::from_png_bytes(ICON_PNG)?;
    #[cfg(target_os = "linux")]
    let app_id = desktop_entry::app_id();
    #[cfg(not(target_os = "linux"))]
    let app_id = "ruflow";
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([900.0, 560.0])
            .with_app_id(app_id)
            .with_icon(icon),
        renderer: eframe::Renderer::Glow,
        multisampling: 0,
        depth_buffer: 0,
        stencil_buffer: 0,
        ..Default::default()
    };
    eframe::run_native(
        "ruflow",
        options,
        Box::new(move |cc| {
            #[cfg(windows)]
            set_taskbar_icon(cc);
            on_open();
            Ok(Box::new(app::App::new(cc, client, served)))
        }),
    )?;
    Ok(())
}

/// eframe sets the taskbar icon too, but only once the window is active. A window that
/// opens in the background would have a blank one until then.
#[cfg(windows)]
fn set_taskbar_icon(cc: &eframe::CreationContext<'_>) {
    use winit::platform::windows::{IconExtWindows, WindowExtWindows};
    // 1 is the number that `winresource` gives the icon inside ruflow.exe.
    if let (Some(window), Ok(icon)) = (
        cc.winit_window(),
        winit::window::Icon::from_resource(1, None),
    ) {
        window.set_taskbar_icon(Some(icon));
    }
}

pub use eframe::egui;
