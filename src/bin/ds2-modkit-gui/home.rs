//! Command-menu home screen and the left navigation rail.
//!
//! Visual language comes from the Stitch "Darksiders 2 Modkit — Command
//! Menu" design: obsidian surfaces, amber primary actions, cyan live data.

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Rect, Sense, Stroke, StrokeKind, Vec2,
};

use crate::app::{App, Tab};
use crate::job::Action;

const BG: Color32 = Color32::from_rgb(13, 15, 20);
pub(crate) const RAIL: Color32 = Color32::from_rgb(17, 20, 28);
const SURFACE: Color32 = Color32::from_rgb(21, 25, 34);
const SURFACE_ALT: Color32 = Color32::from_rgb(26, 31, 42);
const SURFACE_HOVER: Color32 = Color32::from_rgb(29, 36, 48);
const BORDER: Color32 = Color32::from_rgb(43, 48, 60);
const TEXT: Color32 = Color32::from_rgb(236, 230, 216);
const MUTED: Color32 = Color32::from_rgb(163, 157, 146);
const AMBER: Color32 = Color32::from_rgb(255, 154, 60);
const AMBER_HOT: Color32 = Color32::from_rgb(255, 183, 71);
const CYAN: Color32 = Color32::from_rgb(115, 215, 232);
const INK: Color32 = Color32::from_rgb(30, 20, 10);

#[derive(Clone, Copy)]
enum Icon {
    Home,
    Map,
    Textures,
    Resources,
    Save,
    Assets,
    Mods,
    Status,
    Import,
    Jump,
    Reload,
}

#[derive(Clone, Copy)]
struct Tool {
    tab: Tab,
    key: egui::Key,
    number: &'static str,
    title: &'static str,
    description: &'static str,
    icon: Icon,
}

fn tools() -> [Tool; 6] {
    [
        Tool {
            tab: Tab::Map,
            key: egui::Key::Num1,
            number: "1",
            title: "Map Editor",
            description: "Drag objects to new locations.",
            icon: Icon::Map,
        },
        Tool {
            tab: Tab::Textures,
            key: egui::Key::Num2,
            number: "2",
            title: "Textures",
            description: "Preview, export, or replace DDS textures.",
            icon: Icon::Textures,
        },
        Tool {
            tab: Tab::Resources,
            key: egui::Key::Num3,
            number: "3",
            title: "Resources",
            description: "Browse named OBPK members and extract safely.",
            icon: Icon::Resources,
        },
        Tool {
            tab: Tab::Save,
            key: egui::Key::Num4,
            number: "4",
            title: "Save Editor",
            description: "Edit items, stats, and inventories.",
            icon: Icon::Save,
        },
        Tool {
            tab: Tab::Mods,
            key: egui::Key::Num5,
            number: "5",
            title: "Mods",
            description: "Apply mod manifests and asset packs.",
            icon: Icon::Mods,
        },
        Tool {
            tab: Tab::Status,
            key: egui::Key::Num6,
            number: "6",
            title: "Status",
            description: "Check world state and restore backups.",
            icon: Icon::Status,
        },
    ]
}

/// Apply the Stitch palette to the native controls as well as the menu.
pub(crate) fn install_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = SURFACE;
    visuals.faint_bg_color = SURFACE_ALT;
    visuals.extreme_bg_color = Color32::from_rgb(9, 12, 17);
    visuals.selection.bg_fill = Color32::from_rgb(84, 57, 32);
    visuals.selection.stroke = Stroke::new(1.0, AMBER);
    visuals.hyperlink_color = CYAN;
    visuals.warn_fg_color = Color32::from_rgb(255, 180, 171);
    visuals.error_fg_color = Color32::from_rgb(255, 150, 140);
    visuals.widgets.noninteractive.bg_fill = SURFACE;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.inactive.bg_fill = SURFACE_ALT;
    visuals.widgets.inactive.weak_bg_fill = SURFACE_ALT;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.hovered.bg_fill = SURFACE_HOVER;
    visuals.widgets.hovered.weak_bg_fill = SURFACE_HOVER;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, AMBER_HOT);
    visuals.widgets.active.bg_fill = Color32::from_rgb(68, 49, 30);
    visuals.widgets.active.weak_bg_fill = Color32::from_rgb(68, 49, 30);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, AMBER_HOT);
    ctx.set_visuals(visuals);
}

fn paint_icon(painter: &egui::Painter, icon: Icon, rect: Rect, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.30;
    let p = |x: f32, y: f32| c + Vec2::new(x * r, y * r);
    let stroke = Stroke::new(1.6, color);
    match icon {
        Icon::Home => {
            painter.line(vec![p(-1.0, -0.05), p(0.0, -1.0), p(1.0, -0.05)], stroke);
            painter.line(
                vec![
                    p(-0.72, -0.12),
                    p(-0.72, 0.85),
                    p(0.72, 0.85),
                    p(0.72, -0.12),
                ],
                stroke,
            );
            painter.line(
                vec![p(-0.25, 0.85), p(-0.25, 0.25), p(0.25, 0.25), p(0.25, 0.85)],
                stroke,
            );
        }
        Icon::Map => {
            painter.line(
                vec![
                    p(-1.0, -0.7),
                    p(-0.34, -1.0),
                    p(0.34, -0.65),
                    p(1.0, -1.0),
                    p(1.0, 0.65),
                    p(0.34, 1.0),
                    p(-0.34, 0.65),
                    p(-1.0, 1.0),
                    p(-1.0, -0.7),
                ],
                stroke,
            );
            painter.line(vec![p(-0.34, -1.0), p(-0.34, 0.65)], stroke);
            painter.line(vec![p(0.34, -0.65), p(0.34, 1.0)], stroke);
        }
        Icon::Textures => {
            for offset in [-0.55, 0.0, 0.55] {
                painter.line(
                    vec![p(-0.95 + offset, 0.85), p(0.15 + offset, -0.85)],
                    stroke,
                );
            }
        }
        Icon::Resources => {
            painter.line(
                vec![
                    p(-1.0, -0.55),
                    p(-0.3, -0.55),
                    p(-0.08, -0.85),
                    p(0.42, -0.85),
                    p(0.62, -0.55),
                    p(1.0, -0.55),
                    p(1.0, 0.8),
                    p(-1.0, 0.8),
                    p(-1.0, -0.55),
                ],
                stroke,
            );
        }
        Icon::Save => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::splat(r * 2.0)),
                2.0,
                stroke,
                StrokeKind::Middle,
            );
            painter.rect_stroke(
                Rect::from_min_max(p(-0.55, -1.0), p(0.55, -0.35)),
                1.0,
                stroke,
                StrokeKind::Middle,
            );
            painter.rect_stroke(
                Rect::from_min_max(p(-0.6, 0.15), p(0.6, 1.0)),
                1.0,
                stroke,
                StrokeKind::Middle,
            );
            painter.line(vec![p(0.0, 0.35), p(0.0, 0.8)], stroke);
        }
        Icon::Assets | Icon::Mods => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::new(r * 2.0, r * 1.7)),
                2.0,
                stroke,
                StrokeKind::Middle,
            );
            painter.line(vec![p(-1.0, -0.25), p(1.0, -0.25)], stroke);
            if matches!(icon, Icon::Mods) {
                painter.line(vec![p(0.0, -0.25), p(0.0, 0.85)], stroke);
            } else {
                painter.line(vec![p(-0.25, -0.85), p(0.25, -0.85)], stroke);
            }
        }
        Icon::Status => {
            painter.line(vec![p(-1.0, 0.9), p(1.0, 0.9)], stroke);
            for (x, top) in [(-0.62, 0.25), (0.0, -0.15), (0.62, -0.8)] {
                painter.line(vec![p(x, 0.75), p(x, top)], stroke);
            }
        }
        Icon::Import => {
            painter.line(
                vec![p(-0.9, 0.5), p(-0.9, 0.9), p(0.9, 0.9), p(0.9, 0.5)],
                stroke,
            );
            painter.line(vec![p(0.0, 0.45), p(0.0, -0.9)], stroke);
            painter.line(vec![p(-0.5, -0.4), p(0.0, -0.9), p(0.5, -0.4)], stroke);
        }
        Icon::Jump => {
            painter.circle_stroke(c, r * 0.9, stroke);
            painter.line(vec![p(-0.55, 0.0), p(0.55, 0.0)], stroke);
            painter.line(vec![p(0.15, -0.4), p(0.55, 0.0), p(0.15, 0.4)], stroke);
        }
        Icon::Reload => {
            painter.circle_stroke(c, r * 0.8, stroke);
            painter.line(vec![p(0.45, -0.8), p(0.78, -0.25), p(0.12, -0.18)], stroke);
        }
    }
}

fn backup_count(app: &App) -> usize {
    std::fs::read_dir(&app.media)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(".bak"))
                .count()
        })
        .unwrap_or(0)
}

fn nav_item(app: &mut App, ui: &mut egui::Ui, tab: Tab, label: &str, icon: Icon) {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 38.0), Sense::click());
    let active = app.tab == tab;
    let hovered = response.hovered();
    let painter = ui.painter_at(rect);
    if active || hovered {
        painter.rect_filled(rect, 7.0, if active { SURFACE } else { SURFACE_ALT });
    }
    if active {
        painter.rect_filled(
            Rect::from_min_size(rect.min + Vec2::new(0.0, 7.0), Vec2::new(3.0, 24.0)),
            2.0,
            AMBER,
        );
    }
    let icon_color = if active { AMBER } else { MUTED };
    paint_icon(
        &painter,
        icon,
        Rect::from_center_size(rect.left_center() + Vec2::new(25.0, 0.0), Vec2::splat(18.0)),
        icon_color,
    );
    painter.text(
        rect.left_center() + Vec2::new(46.0, 0.0),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(14.5),
        if active || hovered { TEXT } else { MUTED },
    );
    if response.clicked() {
        app.tab = tab;
    }
    response.on_hover_cursor(CursorIcon::PointingHand);
}

/// Icon-only rail used by the Map editor so the viewport keeps the width.
pub(crate) fn compact_nav_rail(app: &mut App, ui: &mut egui::Ui) {
    ui.add_space(8.0);
    let (logo, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 38.0), Sense::hover());
    let p = ui.painter_at(logo);
    p.rect_filled(logo, 8.0, SURFACE_ALT);
    p.rect_stroke(logo, 8.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(
        logo.center(),
        Align2::CENTER_CENTER,
        "D2",
        FontId::monospace(15.0),
        AMBER,
    );
    ui.add_space(14.0);
    let items = [
        (Tab::Home, "Home", Icon::Home),
        (Tab::Map, "Map Editor", Icon::Map),
        (Tab::Textures, "Textures", Icon::Textures),
        (Tab::Resources, "Resources", Icon::Resources),
        (Tab::Save, "Save Editor", Icon::Save),
        (Tab::Assets, "Assets", Icon::Assets),
        (Tab::Mods, "Mods", Icon::Mods),
        (Tab::Status, "Status", Icon::Status),
    ];
    for (tab, label, icon) in items {
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::click());
        let active = app.tab == tab;
        let p = ui.painter_at(rect);
        if active || response.hovered() {
            p.rect_filled(rect, 7.0, if active { SURFACE } else { SURFACE_ALT });
        }
        if active {
            p.rect_filled(
                Rect::from_min_size(rect.min + Vec2::new(0.0, 7.0), Vec2::new(3.0, 26.0)),
                2.0,
                AMBER,
            );
        }
        paint_icon(
            &p,
            icon,
            Rect::from_center_size(rect.center(), Vec2::splat(19.0)),
            if active || response.hovered() {
                AMBER
            } else {
                MUTED
            },
        );
        if response.clicked() {
            app.tab = tab;
        }
        response
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(label);
    }
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
        ui.add_space(12.0);
        let (dot, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::hover());
        let backups = backup_count(app);
        let color = if backups > 0 { CYAN } else { MUTED };
        ui.painter_at(dot).circle_filled(dot.center(), 5.0, color);
        // Paint the count inside the circle area so the compact rail stays narrow.
        if backups > 0 {
            ui.painter_at(dot)
                .circle_stroke(dot.center(), 9.0, Stroke::new(1.0, color));
        }
    });
}

/// Left rail used by every tab. The command menu and the workspace share it.
pub(crate) fn nav_rail(app: &mut App, ui: &mut egui::Ui) {
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        let (logo, _) = ui.allocate_exact_size(Vec2::new(38.0, 38.0), Sense::hover());
        let p = ui.painter_at(logo);
        p.rect_filled(logo, 8.0, SURFACE_ALT);
        p.rect_stroke(logo, 8.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
        p.text(
            logo.center(),
            Align2::CENTER_CENTER,
            "D2",
            FontId::monospace(15.0),
            AMBER,
        );
        ui.vertical(|ui| {
            ui.add_space(1.0);
            ui.label(
                egui::RichText::new("Darksiders 2")
                    .color(TEXT)
                    .size(16.0)
                    .strong(),
            );
            ui.label(
                egui::RichText::new("MODKIT")
                    .color(MUTED)
                    .monospace()
                    .size(11.0),
            );
        });
    });
    ui.add_space(6.0);
    let (badge, _) = ui.allocate_exact_size(Vec2::new(88.0, 20.0), Sense::hover());
    let bp = ui.painter_at(badge);
    bp.rect_filled(badge, 3.0, SURFACE_ALT);
    bp.rect_stroke(badge, 3.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    bp.text(
        badge.center(),
        Align2::CENTER_CENTER,
        "LOCAL MEDIA",
        FontId::monospace(10.5),
        CYAN,
    );
    ui.add_space(18.0);
    nav_item(app, ui, Tab::Home, "Home", Icon::Home);
    nav_item(app, ui, Tab::Map, "Map Editor", Icon::Map);
    nav_item(app, ui, Tab::Textures, "Textures", Icon::Textures);
    nav_item(app, ui, Tab::Resources, "Resources", Icon::Resources);
    nav_item(app, ui, Tab::Save, "Save Editor", Icon::Save);
    nav_item(app, ui, Tab::Assets, "Assets", Icon::Assets);
    nav_item(app, ui, Tab::Mods, "Mods", Icon::Mods);
    nav_item(app, ui, Tab::Status, "Status", Icon::Status);

    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
        ui.add_space(10.0);
        let backups = backup_count(app);
        let (pill, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
        let p = ui.painter_at(pill);
        p.rect_filled(pill, 7.0, SURFACE);
        p.rect_stroke(pill, 7.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
        p.circle_filled(
            pill.left_center() + Vec2::new(17.0, 0.0),
            4.0,
            if backups > 0 { CYAN } else { MUTED },
        );
        let label = if backups > 0 {
            format!("Backups: {backups} ready")
        } else {
            "Backups: on save".to_string()
        };
        p.text(
            pill.left_center() + Vec2::new(29.0, 0.0),
            Align2::LEFT_CENTER,
            label,
            FontId::monospace(11.0),
            if backups > 0 { CYAN } else { MUTED },
        );
    });
}

fn chip(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), FontId::monospace(12.0), color);
    let size = Vec2::new(galley.size().x.ceil() + 34.0, 30.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 15.0, Color32::from_rgb(19, 31, 38));
    p.rect_stroke(
        rect,
        15.0,
        Stroke::new(1.0, Color32::from_rgb(42, 74, 83)),
        StrokeKind::Inside,
    );
    p.circle_filled(rect.left_center() + Vec2::new(15.0, 0.0), 4.0, color);
    p.galley(
        rect.left_center() + Vec2::new(25.0, -galley.size().y * 0.5),
        galley,
        color,
    );
    response
}

fn accent_button(ui: &mut egui::Ui, text: &str, icon: Option<Icon>) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), FontId::proportional(14.5), INK);
    let size = Vec2::new(
        galley.size().x.ceil() + if icon.is_some() { 56.0 } else { 30.0 },
        36.0,
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter_at(rect);
    let fill = if response.hovered() { AMBER_HOT } else { AMBER };
    p.rect_filled(rect, 7.0, fill);
    let mut x = rect.left_center() + Vec2::new(14.0, -galley.size().y * 0.5);
    if let Some(icon) = icon {
        paint_icon(
            &p,
            icon,
            Rect::from_center_size(rect.left_center() + Vec2::new(17.0, 0.0), Vec2::splat(16.0)),
            INK,
        );
        x.x += 17.0;
    }
    p.galley(x, galley, INK);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

fn ghost_button(ui: &mut egui::Ui, text: &str, icon: Icon) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), FontId::proportional(13.5), TEXT);
    let size = Vec2::new(galley.size().x.ceil() + 48.0, 34.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter_at(rect);
    p.rect_filled(
        rect,
        6.0,
        if response.hovered() {
            SURFACE_HOVER
        } else {
            SURFACE_ALT
        },
    );
    p.rect_stroke(
        rect,
        6.0,
        Stroke::new(1.0, if response.hovered() { AMBER } else { BORDER }),
        StrokeKind::Inside,
    );
    paint_icon(
        &p,
        icon,
        Rect::from_center_size(rect.left_center() + Vec2::new(18.0, 0.0), Vec2::splat(15.0)),
        if response.hovered() { AMBER } else { CYAN },
    );
    p.galley(
        rect.left_center() + Vec2::new(32.0, -galley.size().y * 0.5),
        galley,
        TEXT,
    );
    response.on_hover_cursor(CursorIcon::PointingHand)
}

fn card(ui: &mut egui::Ui, app: &mut App, tool: Tool, width: f32, height: f32) {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let hot = response.hovered();
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 12.0, if hot { SURFACE_HOVER } else { SURFACE });
    p.rect_stroke(
        rect,
        12.0,
        Stroke::new(1.0, if hot { AMBER } else { BORDER }),
        StrokeKind::Inside,
    );
    let icon_rect = Rect::from_min_size(rect.min + Vec2::new(22.0, 20.0), Vec2::new(36.0, 36.0));
    p.rect_filled(icon_rect, 8.0, SURFACE_ALT);
    p.rect_stroke(icon_rect, 8.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    paint_icon(&p, tool.icon, icon_rect, AMBER);

    let key_rect = Rect::from_min_size(
        rect.right_top() + Vec2::new(-46.0, 20.0),
        Vec2::new(24.0, 24.0),
    );
    p.rect_filled(key_rect, 5.0, SURFACE_ALT);
    p.rect_stroke(key_rect, 5.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(
        key_rect.center(),
        Align2::CENTER_CENTER,
        tool.number,
        FontId::monospace(11.5),
        if hot { AMBER } else { MUTED },
    );

    p.text(
        rect.left_bottom() + Vec2::new(24.0, -66.0),
        Align2::LEFT_TOP,
        tool.title,
        FontId::proportional(19.0),
        TEXT,
    );
    let desc = p.layout(
        tool.description.to_string(),
        FontId::proportional(13.5),
        MUTED,
        width - 48.0,
    );
    p.galley(rect.left_bottom() + Vec2::new(24.0, -37.0), desc, MUTED);
    if response.clicked() {
        app.tab = tool.tab;
    }
    response.on_hover_cursor(CursorIcon::PointingHand);
}

fn continue_card(app: &mut App, ui: &mut egui::Ui, width: f32) {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 94.0), Sense::click());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 11.0, Color32::from_rgb(23, 24, 26));
    p.rect_stroke(rect, 11.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    // Quiet contour lines behind the world metadata.
    for i in 0..6 {
        let mut pts = Vec::new();
        for step in 0..30 {
            let t = step as f32 / 29.0;
            let x = rect.left() + width * (0.38 + 0.36 * t);
            let phase = i as f32 * 0.52;
            let y = rect.center().y + (phase + t * 7.0).sin() * 16.0 + (i as f32 - 2.5) * 8.0;
            pts.push(egui::pos2(x, y));
        }
        p.add(egui::Shape::line(
            pts,
            Stroke::new(1.0, Color32::from_rgb(31, 57, 65)),
        ));
    }
    let ring = Rect::from_center_size(
        rect.left_center() + Vec2::new(44.0, 0.0),
        Vec2::new(38.0, 38.0),
    );
    p.circle_stroke(
        ring.center(),
        18.0,
        Stroke::new(1.0, Color32::from_rgb(100, 70, 39)),
    );
    paint_icon(&p, Icon::Map, ring.shrink(8.0), AMBER);
    p.text(
        rect.left_top() + Vec2::new(78.0, 17.0),
        Align2::LEFT_TOP,
        "CONTINUE WHERE YOU LEFT OFF",
        FontId::monospace(11.0),
        MUTED,
    );

    let world = app
        .map_world
        .and_then(|i| app.map_world_names.get(i))
        .cloned();
    let (title, meta) = match world {
        Some(name) => (name, format!("{} placed objects", app.map_objects.len())),
        None => (
            "No world loaded yet".to_string(),
            format!("{} worlds are ready to explore", app.map_world_names.len()),
        ),
    };
    p.text(
        rect.left_top() + Vec2::new(78.0, 36.0),
        Align2::LEFT_TOP,
        title,
        FontId::proportional(25.0),
        TEXT,
    );
    let badge = Rect::from_min_size(
        rect.left_top() + Vec2::new(78.0, 66.0),
        Vec2::new(230.0, 19.0),
    );
    p.rect_filled(badge, 4.0, SURFACE_ALT);
    p.text(
        badge.center(),
        Align2::CENTER_CENTER,
        meta,
        FontId::monospace(11.0),
        CYAN,
    );

    let button = Rect::from_min_size(
        rect.right_top() + Vec2::new(-160.0, 28.0),
        Vec2::new(135.0, 36.0),
    );
    let hov = response.hover_pos().is_some_and(|pos| button.contains(pos));
    p.rect_filled(button, 6.0, if hov { SURFACE_HOVER } else { SURFACE_ALT });
    p.rect_stroke(
        button,
        6.0,
        Stroke::new(1.0, if hov { AMBER } else { BORDER }),
        StrokeKind::Inside,
    );
    p.text(
        button.center(),
        Align2::CENTER_CENTER,
        "Open world  ->",
        FontId::proportional(14.0),
        TEXT,
    );
    if response.clicked() {
        app.tab = Tab::Map;
    }
    response.on_hover_cursor(CursorIcon::PointingHand);
}

/// The Home tab: header, world resume card, tool cards and quick actions.
pub(crate) fn draw(app: &mut App, ui: &mut egui::Ui) -> Option<Action> {
    let mut action = Action::None;
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(26, 18))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("home_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
            let width = ui.available_width();
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new("Choose your next edit.").color(TEXT).size(30.0).strong());
                    ui.label(egui::RichText::new("Move objects, swap textures, and shape Darksiders II - with safe backups.").color(MUTED).size(14.0));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if accent_button(ui, "Open Map Editor", Some(Icon::Map)).clicked() {
                        app.tab = Tab::Map;
                    }
                    chip(ui, &format!("{} worlds loaded", app.map_world_names.len()), CYAN);
                });
            });
            ui.add_space(14.0);
            continue_card(app, ui, width);
            ui.add_space(24.0);
            ui.label(egui::RichText::new("TOOL MENU").color(MUTED).monospace().size(11.0));
            ui.add_space(8.0);

            let gap = 14.0;
            let cols = if width >= 930.0 { 3 } else if width >= 620.0 { 2 } else { 1 };
            let card_width = ((width - gap * (cols - 1) as f32) / cols as f32).floor().max(220.0);
            let cards = tools();
            for row in cards.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for tool in row {
                        card(ui, app, *tool, card_width, 154.0);
                    }
                });
                ui.add_space(gap);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("QUICK ACTIONS").color(MUTED).monospace().size(11.0));
                ui.add_space(10.0);
                if ghost_button(ui, "Import texture", Icon::Import).clicked() {
                    app.tab = Tab::Textures;
                }
                if ghost_button(ui, "Jump to world", Icon::Jump).clicked() {
                    app.tab = Tab::Map;
                }
                if ghost_button(ui, "Reload media", Icon::Reload).clicked() {
                    action = Action::RefreshAll;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new("Press 1 - 6 to jump to a tool").color(MUTED).monospace().size(11.0));
                });
            });
                });
        });

    if !ui.ctx().egui_wants_keyboard_input() {
        for tool in tools() {
            if ui.input(|i| i.key_pressed(tool.key)) {
                app.tab = tool.tab;
            }
        }
    }
    Some(action).filter(|a| !matches!(a, Action::None))
}
