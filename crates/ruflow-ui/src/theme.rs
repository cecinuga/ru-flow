// Contains material from MLflow 3.18.2, Copyright 2018 Databricks, Inc., licensed under Apache-2.0.
// Changed for ru-flow: see NOTICE at the root of the repository.

//! Colors, fonts and spacing modelled on MLflow's design system (Databricks "Du Bois").

use egui::{
    Color32, Context, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Theme, Visuals,
};

const fn hex(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// MLflow's `RUNS_COLOR_PALETTE` (common/color-palette.ts), same order.
pub const RUN_COLORS: [Color32; 29] = [
    hex(0xa6630c),
    hex(0xc83243),
    hex(0xb45091),
    hex(0x8a63bf),
    hex(0x434a93),
    hex(0x137dae),
    hex(0x04867d),
    hex(0x308613),
    hex(0xfacb66),
    hex(0x1f272d),
    hex(0x445461),
    hex(0x5f7281),
    hex(0x8396a5),
    hex(0x93320b),
    hex(0xbe501e),
    hex(0xde7921),
    hex(0xf2be88),
    hex(0x115026),
    hex(0x277c43),
    hex(0x3ba65e),
    hex(0x8ddda8),
    hex(0x9e102c),
    hex(0xc82d4c),
    hex(0xe65b77),
    hex(0xf792a6),
    hex(0x0e538b),
    hex(0x2272b4),
    hex(0x4299e0),
    hex(0x8acaff),
];

/// Same stable hash as MLflow's `getStableColorForRun`, so a run has the same color in both UIs.
pub fn run_color(run_id: &str) -> Color32 {
    let (mut a, mut b) = (0u32, 0u32);
    for ch in run_id.encode_utf16() {
        a = (a + ch as u32) % 255;
        b = (b + a) % 255;
    }
    RUN_COLORS[((a | (b << 8)) as usize) % RUN_COLORS.len()]
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub page_bg: Color32,
    pub card_bg: Color32,
    pub border: Color32,
    pub divider: Color32,
    pub text: Color32,
    pub text_secondary: Color32,
    pub primary: Color32,
    pub primary_hover: Color32,
    pub link: Color32,
    pub nav_selected_bg: Color32,
    pub nav_selected_text: Color32,
    pub chip_bg: Color32,
    pub header_bg: Color32,
    pub hover_row: Color32,
    pub success: Color32,
    pub danger: Color32,
    pub warning: Color32,
    pub warning_bg: Color32,
}

pub const LIGHT: Palette = Palette {
    page_bg: hex(0xF6F7F9),
    card_bg: hex(0xFFFFFF),
    border: hex(0xD1D9E1),
    divider: hex(0xE8ECF0),
    text: hex(0x11171C),
    text_secondary: hex(0x5F7281),
    primary: hex(0x2272B4),
    primary_hover: hex(0x0E538B),
    link: hex(0x2272B4),
    nav_selected_bg: hex(0xD7E3EE),
    nav_selected_text: hex(0x0E538B),
    chip_bg: hex(0xEDF0F2),
    header_bg: hex(0xF6F7F9),
    hover_row: hex(0xF2F6FA),
    success: hex(0x277C43),
    danger: hex(0xC82D4C),
    warning: hex(0xBE501E),
    warning_bg: hex(0xFFF9EB),
};

pub const DARK: Palette = Palette {
    page_bg: hex(0x11171C),
    card_bg: hex(0x1F272D),
    border: hex(0x37444F),
    divider: hex(0x2C363E),
    text: hex(0xE8ECF0),
    text_secondary: hex(0x92A4B3),
    primary: hex(0x4299E0),
    primary_hover: hex(0x8ACAFF),
    link: hex(0x8ACAFF),
    nav_selected_bg: hex(0x1F3A55),
    nav_selected_text: hex(0x8ACAFF),
    chip_bg: hex(0x2C363E),
    header_bg: hex(0x1A2127),
    hover_row: hex(0x26313A),
    success: hex(0x3BA65E),
    danger: hex(0xE65B77),
    warning: hex(0xDE7921),
    warning_bg: hex(0x33261A),
};

pub fn palette(ctx: &Context) -> Palette {
    if ctx.global_style().visuals.dark_mode {
        DARK
    } else {
        LIGHT
    }
}

pub fn apply(ctx: &Context, dark: bool) {
    let p = if dark { DARK } else { LIGHT };
    let mut v = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.panel_fill = p.page_bg;
    v.window_fill = p.card_bg;
    v.extreme_bg_color = p.card_bg; // text edits
    v.faint_bg_color = p.header_bg;
    v.override_text_color = Some(p.text);
    v.hyperlink_color = p.link;
    v.selection.bg_fill = p.primary.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, p.primary);
    v.window_corner_radius = CornerRadius::same(8);
    v.menu_corner_radius = CornerRadius::same(6);
    v.window_stroke = Stroke::new(1.0, p.border);
    let r = CornerRadius::same(4);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = r;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.divider);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.inactive.bg_fill = p.card_bg;
    v.widgets.inactive.weak_bg_fill = p.card_bg;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.hovered.bg_fill = p.hover_row;
    v.widgets.hovered.weak_bg_fill = p.hover_row;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.primary);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.active.bg_fill = p.nav_selected_bg;
    v.widgets.active.weak_bg_fill = p.nav_selected_bg;
    v.widgets.active.bg_stroke = Stroke::new(1.0, p.primary_hover);
    v.widgets.open.weak_bg_fill = p.nav_selected_bg;
    // Pin egui's theme to ours. With the default "follow the system" preference,
    // egui keeps one style per OS theme and swaps them when the OS theme changes,
    // which would replace our palette with egui's stock one mid-session.
    let theme = if dark { Theme::Dark } else { Theme::Light };
    ctx.set_theme(theme);
    ctx.set_visuals_of(theme, v);
    // Ask the window frame to match: the title bar (Windows, macOS, and the
    // client-side Adwaita bar on GNOME/Wayland) follows the app's theme.
    ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(if dark {
        egui::SystemTheme::Dark
    } else {
        egui::SystemTheme::Light
    }));
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (
                TextStyle::Small,
                FontId::new(11.0, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(13.5, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(13.5, FontFamily::Proportional),
            ),
            (
                TextStyle::Heading,
                FontId::new(21.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(12.5, FontFamily::Monospace),
            ),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.interact_size.y = 28.0;
        s.spacing.menu_margin = Margin::same(6);
        s.interaction.tooltip_delay = 0.3;
    });
}

/// Install the default fonts plus three tiny icon subsets (~23 KB total) instead of the
/// full emoji fonts (~740 KB): only glyphs the UI actually draws are embedded.
pub fn install_fonts(ctx: &Context) {
    let mut fonts = egui::FontDefinitions::default();
    for (name, bytes) in [
        (
            "ruflow-icons-hack",
            &include_bytes!("fonts/icons-hack.ttf")[..],
        ),
        (
            "ruflow-icons-emoji",
            &include_bytes!("fonts/icons-emoji.ttf")[..],
        ),
        (
            "ruflow-icons-noto",
            &include_bytes!("fonts/icons-notoemoji.ttf")[..],
        ),
    ] {
        fonts.font_data.insert(
            name.to_owned(),
            std::sync::Arc::new(egui::FontData::from_static(bytes)),
        );
        for fam in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(fam).or_default().push(name.to_owned());
        }
    }
    ctx.set_fonts(fonts);
}
