//! The app's look: the Mac app's colours, radii and sizes (`UI/Theme.swift`)
//! as an egui style, and the few widgets egui does not have.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily, FontId, Pos2, Rect,
    Response, Sense, Shape, Stroke, TextStyle, Theme, Ui, Vec2, WidgetInfo, vec2,
};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub struct Palette {
    pub canopy: Color32,
    pub canopy_soft: Color32,
    pub hold: Color32,
    pub cutaway: Color32,
    pub landed: Color32,
    pub ink: Color32,
    pub ink2: Color32,
    pub ink3: Color32,
    pub hairline: Color32,
    pub surface: Color32,
    pub sunken: Color32,
}

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// Text greys are a step stronger than the Mac app's in light mode, so small
/// text keeps a contrast of 4.5 to 1 on the sunken surface.
const LIGHT: Palette = Palette {
    canopy: rgb(0xFF6233),
    canopy_soft: rgb(0xFFE9E2),
    hold: rgb(0xB87700),
    cutaway: rgb(0xC92A4C),
    landed: rgb(0x147A50),
    ink: rgb(0x15171C),
    ink2: rgb(0x555B67),
    ink3: rgb(0x686E7A),
    hairline: rgb(0xDFE1E5),
    surface: rgb(0xFFFFFF),
    sunken: rgb(0xF2F3F5),
};

const DARK: Palette = Palette {
    canopy: rgb(0xFF7246),
    canopy_soft: rgb(0x43291F),
    hold: rgb(0xFFBB2E),
    cutaway: rgb(0xFF7A94),
    landed: rgb(0x38C98B),
    ink: rgb(0xF3F4F7),
    ink2: rgb(0xB0B5C0),
    ink3: rgb(0x959BA8),
    hairline: rgb(0x363942),
    surface: rgb(0x1D1F26),
    sunken: rgb(0x282B34),
};

pub fn palette(ui: &Ui) -> Palette {
    if ui.visuals().dark_mode { DARK } else { LIGHT }
}

pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let dir = std::env::var_os("WINDIR").map(std::path::PathBuf::from);
    let mut add = |name: &str, file: &str| -> bool {
        let Some(bytes) = dir
            .as_ref()
            .and_then(|d| std::fs::read(d.join("Fonts").join(file)).ok())
        else {
            return false;
        };
        fonts
            .font_data
            .insert(name.into(), Arc::new(FontData::from_owned(bytes)));
        true
    };
    let (regular, bold) = (add("segoe", "segoeui.ttf"), add("segoe-semibold", "seguisb.ttf"));
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    let mut strong = fallback.clone();
    if regular {
        fonts
            .families
            .get_mut(&FontFamily::Proportional)
            .expect("always there")
            .insert(0, "segoe".into());
        strong.insert(0, "segoe".into());
    }
    if bold {
        strong.insert(0, "segoe-semibold".into());
    }
    fonts.families.insert(semibold(), strong);
    ctx.set_fonts(fonts);

    for (theme, p) in [(Theme::Light, LIGHT), (Theme::Dark, DARK)] {
        let mut v = match theme {
            Theme::Light => egui::Visuals::light(),
            Theme::Dark => egui::Visuals::dark(),
        };
        v.panel_fill = p.surface;
        v.window_fill = p.surface;
        v.extreme_bg_color = p.sunken;
        v.override_text_color = Some(p.ink);
        v.hyperlink_color = if theme == Theme::Light { rgb(0xC2410C) } else { p.canopy };
        v.selection.bg_fill = p.canopy.gamma_multiply(0.35);
        v.selection.stroke = Stroke::new(1.5, p.canopy);
        let r = CornerRadius::same(8);
        for w in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = r;
            w.expansion = 0.0;
            w.bg_stroke = Stroke::new(1.0, p.hairline);
        }
        v.widgets.inactive.weak_bg_fill = p.sunken;
        v.widgets.inactive.bg_fill = p.sunken;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.ink3);
        v.widgets.active.bg_stroke = Stroke::new(1.5, p.canopy);
        ctx.set_visuals_of(theme, v);
    }
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::new(24.0, semibold())),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, FontId::proportional(14.0)),
            (TextStyle::Small, FontId::proportional(12.5)),
            (TextStyle::Monospace, FontId::monospace(12.0)),
        ]
        .into();
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.button_padding = vec2(12.0, 7.0);
        s.spacing.interact_size.y = 32.0;
    });
}

pub fn strong(text: impl Into<String>, size: f32) -> egui::RichText {
    egui::RichText::new(text).font(FontId::new(size, semibold()))
}

pub fn small(ui: &Ui, text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text)
        .text_style(TextStyle::Small)
        .color(palette(ui).ink2)
}

pub fn link(ui: &Ui, text: &str) -> egui::RichText {
    small(ui, text).color(ui.visuals().hyperlink_color).underline()
}

/// The one main action of a view. Dark text on the orange: white on it is
/// below the contrast small text needs.
pub fn primary(ui: &mut Ui, text: &str) -> Response {
    let c = palette(ui).canopy;
    let label = strong(text, 14.0).color(rgb(0x1B0E08));
    ui.add(egui::Button::new(label).fill(c).stroke(Stroke::NONE))
        .on_hover_cursor(CursorIcon::PointingHand)
}

/// A row of exclusive choices. Returns the one just picked.
pub fn segments<T: Copy + PartialEq>(ui: &mut Ui, current: T, options: &[(T, &str)]) -> Option<T> {
    let p = palette(ui);
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 36.0), Sense::hover());
    ui.painter().rect_filled(rect, 9.0, p.sunken);
    let each = width / options.len() as f32;
    let mut picked = None;
    for (i, (value, label)) in options.iter().enumerate() {
        let cell = Rect::from_min_size(rect.min + vec2(each * i as f32, 0.0), vec2(each, rect.height())).shrink(3.0);
        let r = ui.interact(cell, ui.scope_id().with(("segment", *label)), Sense::click());
        let on = *value == current;
        r.widget_info(|| WidgetInfo::selected(egui::Role::RadioButton, true, on, *label));
        if on {
            ui.painter().rect_filled(cell, 7.0, p.surface);
            ui.painter()
                .rect_stroke(cell, 7.0, Stroke::new(1.0, p.hairline), egui::StrokeKind::Inside);
        }
        if r.has_focus() {
            ui.painter()
                .rect_stroke(cell, 7.0, Stroke::new(2.0, p.canopy), egui::StrokeKind::Inside);
        }
        let font = if on {
            FontId::new(13.5, semibold())
        } else {
            FontId::proportional(13.5)
        };
        let ink = if on || r.hovered() { p.ink } else { p.ink2 };
        ui.painter()
            .text(cell.center(), Align2::CENTER_CENTER, *label, font, ink);
        if r.on_hover_cursor(CursorIcon::PointingHand).clicked() && !on {
            picked = Some(*value);
        }
    }
    picked
}

/// The companion's drop, tip at the top left (`BuddyViews`), `size` px wide.
pub fn drop_shape(at: Pos2, size: f32, fill: Color32, outline: Option<Stroke>) -> Shape {
    let c = at + vec2(size * 0.6, size * 0.6);
    let r = size * 0.38;
    let mut points = vec![at];
    // The two tangents from the tip meet the body at these angles.
    let (from, to) = (-0.32 * std::f32::consts::PI, 0.82 * std::f32::consts::PI);
    for i in 0..=28 {
        let a = from + (to - from) * i as f32 / 28.0;
        points.push(c + r * vec2(a.cos(), a.sin()));
    }
    Shape::convex_polygon(points, fill, outline.unwrap_or(Stroke::NONE))
}

pub fn logo(ui: &mut Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let c = palette(ui).canopy;
    ui.painter().add(drop_shape(rect.min, size, c, None));
}

/// A card on the sunken surface, the full width.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(palette(ui).sunken)
        .corner_radius(10.0)
        .inner_margin(14.0)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// The tray and window icon, drawn at `n` px: RGBA, straight alpha.
pub fn icon_rgba(n: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((n * n * 4) as usize);
    let s = n as f32;
    let (cx, cy, r) = (s * 0.6, s * 0.6, s * 0.37);
    let tip = (s * 0.05, s * 0.05);
    let inside = |x: f32, y: f32| {
        let (dx, dy) = (x - cx, y - cy);
        if dx * dx + dy * dy <= r * r {
            return true;
        }
        // The cone from the tip to the circle: within the tangent angle of
        // the axis, and before the centre.
        let (ax, ay) = (cx - tip.0, cy - tip.1);
        let (px, py) = (x - tip.0, y - tip.1);
        let d = (ax * ax + ay * ay).sqrt();
        let along = (px * ax + py * ay) / d;
        let across = (px * ay - py * ax).abs() / d;
        let tan = r / (d * d - r * r).sqrt();
        along > 0.0 && along < d - r * r / d && across <= along * tan
    };
    for y in 0..n {
        for x in 0..n {
            let mut hits = 0;
            for i in 0..16 {
                let (sx, sy) = ((i % 4) as f32, (i / 4) as f32);
                hits += inside(x as f32 + (sx + 0.5) / 4.0, y as f32 + (sy + 0.5) / 4.0) as u32;
            }
            out.extend([0xFF, 0x62, 0x33, (hits * 255 / 16) as u8]);
        }
    }
    out
}
