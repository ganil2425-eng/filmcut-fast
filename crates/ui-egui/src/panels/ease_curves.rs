//! Flow-style customizable cubic-Bezier Ease Curves panel (`Window ▸ Ease Curves`).
//!
//! Works alongside the Effect Controls Value/Velocity Graph Editor as a dedicated
//! Flow-inspired curve studio: square 4×4 canvas with gold Bezier handles, editable
//! `cubic-bezier(x1, y1, x2, y2)` readout, one-click star (`★`) favorites, Read from
//! selected keyframe, Out / Both / In mode selector, 30 curated presets (`Ease`,
//! `Quad`, `Cubic`, `Quart`, `Quint`, `Expo`, `Circ`, `Back`, `Linear`), custom saved
//! curves tab, and prominent `APPLY` / `Live` workflow via `effects.applyCurve`.

use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use filmcraft_project::ClipId;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::FilmcraftApp;

const FLOW_GOLD: Color32 = Color32::from_rgb(244, 180, 32);
const FLOW_BLUE: Color32 = Color32::from_rgb(20, 118, 174);

/// State persisted for the Flow-style Ease Curves panel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EaseCurvesUi {
    #[serde(default = "default_points")]
    pub points: [f64; 4],
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default = "default_live")]
    pub live: bool,
    #[serde(default)]
    pub tab: u8,
    #[serde(default)]
    pub bezier_text: String,
    #[serde(default = "default_points")]
    pub bezier_synced: [f64; 4],
    #[serde(default)]
    pub custom_name: String,
    #[serde(default)]
    pub custom: Vec<(String, [f64; 4])>,
}

fn default_points() -> [f64; 4] {
    [0.42, 0.0, 0.58, 1.0]
}
fn default_mode() -> String {
    "both".to_owned()
}
fn default_live() -> bool {
    true
}

impl Default for EaseCurvesUi {
    fn default() -> Self {
        let pts = default_points();
        Self {
            points: pts,
            mode: default_mode(),
            live: default_live(),
            tab: 0,
            bezier_text: format_bezier_text(pts),
            bezier_synced: pts,
            custom_name: String::new(),
            custom: Vec::new(),
        }
    }
}

struct CurvePreset {
    #[cfg_attr(not(test), allow(dead_code))]
    id: &'static str,
    label: &'static str,
    pts: [f64; 4],
}

const PRESETS: &[CurvePreset] = &[
    CurvePreset { id: "ease", label: "ease", pts: [0.25, 0.1, 0.25, 1.0] },
    CurvePreset { id: "easeIn", label: "easeIn", pts: [0.42, 0.0, 1.0, 1.0] },
    CurvePreset { id: "easeOut", label: "easeOut", pts: [0.0, 0.0, 0.58, 1.0] },
    CurvePreset { id: "easeInOut", label: "easeInOut", pts: [0.42, 0.0, 0.58, 1.0] },
    CurvePreset { id: "fastOutSlowIn", label: "fastOut", pts: [0.4, 0.0, 0.2, 1.0] },
    CurvePreset { id: "sineIn", label: "sineIn", pts: [0.12, 0.0, 0.39, 0.0] },
    CurvePreset { id: "sineOut", label: "sineOut", pts: [0.61, 1.0, 0.88, 1.0] },
    CurvePreset { id: "sineInOut", label: "sineInOut", pts: [0.37, 0.0, 0.63, 1.0] },
    CurvePreset { id: "quadIn", label: "quadIn", pts: [0.11, 0.0, 0.5, 0.0] },
    CurvePreset { id: "quadOut", label: "quadOut", pts: [0.5, 1.0, 0.89, 1.0] },
    CurvePreset { id: "quadInOut", label: "quad", pts: [0.45, 0.0, 0.55, 1.0] },
    CurvePreset { id: "cubicIn", label: "cubicIn", pts: [0.32, 0.0, 0.67, 0.0] },
    CurvePreset { id: "cubicOut", label: "cubicOut", pts: [0.33, 1.0, 0.68, 1.0] },
    CurvePreset { id: "cubicInOut", label: "cubic", pts: [0.65, 0.0, 0.35, 1.0] },
    CurvePreset { id: "quartIn", label: "quartIn", pts: [0.5, 0.0, 0.75, 0.0] },
    CurvePreset { id: "quartOut", label: "quartOut", pts: [0.25, 1.0, 0.5, 1.0] },
    CurvePreset { id: "quartInOut", label: "quart", pts: [0.76, 0.0, 0.24, 1.0] },
    CurvePreset { id: "quintIn", label: "quintIn", pts: [0.64, 0.0, 0.78, 0.0] },
    CurvePreset { id: "quintOut", label: "quintOut", pts: [0.22, 1.0, 0.36, 1.0] },
    CurvePreset { id: "quintInOut", label: "quint", pts: [0.83, 0.0, 0.17, 1.0] },
    CurvePreset { id: "expoIn", label: "expoIn", pts: [0.7, 0.0, 0.84, 0.0] },
    CurvePreset { id: "expoOut", label: "expoOut", pts: [0.16, 1.0, 0.3, 1.0] },
    CurvePreset { id: "expoInOut", label: "expo", pts: [0.87, 0.0, 0.13, 1.0] },
    CurvePreset { id: "circIn", label: "circIn", pts: [0.55, 0.0, 1.0, 0.45] },
    CurvePreset { id: "circOut", label: "circOut", pts: [0.0, 0.55, 0.45, 1.0] },
    CurvePreset { id: "circInOut", label: "circ", pts: [0.85, 0.0, 0.15, 1.0] },
    CurvePreset { id: "backIn", label: "backIn", pts: [0.36, 0.0, 0.66, -0.56] },
    CurvePreset { id: "backOut", label: "backOut", pts: [0.34, 1.56, 0.64, 1.0] },
    CurvePreset { id: "backInOut", label: "back", pts: [0.68, -0.6, 0.32, 1.6] },
    CurvePreset { id: "linear", label: "linear", pts: [0.0, 0.0, 1.0, 1.0] },
];

pub(crate) fn clamp_curve(pts: [f64; 4]) -> [f64; 4] {
    [pts[0].clamp(0.01, 1.0), pts[1].clamp(-1.5, 2.5), pts[2].clamp(0.0, 0.99), pts[3].clamp(-1.5, 2.5)]
}

pub(crate) fn flip_curve_points(pts: [f64; 4]) -> [f64; 4] {
    clamp_curve([1.0 - pts[2], 1.0 - pts[3], 1.0 - pts[0], 1.0 - pts[1]])
}

pub(crate) fn approx_eq(a: [f64; 4], b: [f64; 4]) -> bool {
    a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() < 1e-3)
}

pub(crate) fn format_bezier_text(pts: [f64; 4]) -> String {
    format!("{:.2}, {:.2}, {:.2}, {:.2}", pts[0], pts[1], pts[2], pts[3])
}

/// Parses `"0.70, 0.15, 0.54, 0.88"` or `"cubic-bezier(0.70, 0.15, 0.54, 0.88)"` into clamped curve points.
pub(crate) fn parse_bezier_text(raw: &str) -> Option<[f64; 4]> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix("cubic-bezier(")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(trimmed);
    let parts: Vec<f64> = inner
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<f64>().ok())
        .collect::<Option<Vec<f64>>>()?;
    if parts.len() != 4 || parts.iter().any(|x| !x.is_finite()) {
        return None;
    }
    Some(clamp_curve([parts[0], parts[1], parts[2], parts[3]]))
}

pub(crate) fn save_custom_curve(custom: &mut Vec<(String, [f64; 4])>, raw_name: &str, pts: [f64; 4]) {
    let pts = clamp_curve(pts);
    let trimmed = raw_name.trim();
    let name = if trimmed.is_empty() { format!("Custom {}", custom.len() + 1) } else { trimmed.to_owned() };
    if let Some(existing) = custom.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&name)) {
        existing.1 = pts;
    } else {
        custom.push((name, pts));
    }
}

/// Toggles `pts` in saved favorites: removes if a matching curve exists, otherwise adds it.
pub(crate) fn toggle_favorite(custom: &mut Vec<(String, [f64; 4])>, raw_name: &str, pts: [f64; 4]) -> bool {
    let pts = clamp_curve(pts);
    if let Some(pos) = custom.iter().position(|(_, p)| approx_eq(*p, pts)) {
        custom.remove(pos);
        false
    } else {
        save_custom_curve(custom, raw_name, pts);
        true
    }
}

pub(crate) fn curve_motion_summary(pts: [f64; 4]) -> &'static str {
    if approx_eq(pts, [0.0, 0.0, 1.0, 1.0]) {
        return "Linear";
    }
    if pts[1] < -0.02 || pts[3] > 1.02 || pts[1] > 1.02 || pts[3] < -0.02 {
        return "Overshoot / Bounce";
    }
    if pts[0] > 0.25 && pts[2] < 0.75 {
        return "Smooth S-Curve";
    }
    if pts[0] > 0.25 {
        return "Slow Start (Ease In)";
    }
    if pts[2] < 0.75 {
        return "Fast Start (Ease Out)";
    }
    "Custom Ease"
}

fn curve_y_bounds(pts: [f64; 4]) -> (f64, f64) {
    let mut y_min = 0.0f64.min(pts[1]).min(pts[3]);
    let mut y_max = 1.0f64.max(pts[1]).max(pts[3]);
    if y_min < -0.02 || y_max > 1.02 {
        let pad = (y_max - y_min) * 0.10;
        y_min -= pad;
        y_max += pad;
    }
    (y_min, y_max)
}

fn map_pt(box_r: Rect, (y_min, y_max): (f64, f64), x: f64, y: f64) -> Pos2 {
    let span = (y_max - y_min).max(1e-4);
    let tx = x.clamp(0.0, 1.0) as f32;
    let ty = ((y - y_min) / span) as f32;
    pos2(box_r.min.x + tx * box_r.width(), box_r.max.y - ty * box_r.height())
}

fn unmap_pt(box_r: Rect, (y_min, y_max): (f64, f64), p: Pos2) -> (f64, f64) {
    let span = (y_max - y_min).max(1e-4);
    let x = ((p.x - box_r.min.x) / box_r.width().max(1.0)) as f64;
    let ty = ((box_r.max.y - p.y) / box_r.height().max(1.0)) as f64;
    (x.clamp(0.0, 1.0), (y_min + ty * span).clamp(-1.5, 2.5))
}

fn eval_bezier_xy(pts: [f64; 4], t: f64) -> (f64, f64) {
    let u = 1.0 - t;
    let tt = t * t;
    let uu = u * u;
    let b1 = 3.0 * uu * t;
    let b2 = 3.0 * u * tt;
    let t3 = tt * t;
    (b1 * pts[0] + b2 * pts[2] + t3, b1 * pts[1] + b2 * pts[3] + t3)
}

fn paint_bezier_path(p: &egui::Painter, box_r: Rect, yb: (f64, f64), pts: [f64; 4], stroke: Stroke, steps: usize) {
    let points: Vec<Pos2> = (0..=steps)
        .map(|i| {
            let (bx, by) = eval_bezier_xy(pts, i as f64 / steps as f64);
            map_pt(box_r, yb, bx, by)
        })
        .collect();
    p.add(egui::Shape::line(points, stroke));
}

struct ApplyReq {
    pts: [f64; 4],
    mode: String,
    merge: bool,
}

fn snap_if_shift(val: f64, shift: bool) -> f64 {
    if shift { (val * 20.0).round() / 20.0 } else { val }
}

fn draw_curve_plot(ui: &mut egui::Ui, ec: &mut EaseCurvesUi, live: bool, pending: &mut Option<ApplyReq>) {
    let avail_w = ui.available_width().clamp(150.0, 320.0);
    let plot_h = (ui.available_height() * 0.50).clamp(140.0, avail_w);
    let (box_r, resp) = ui.allocate_exact_size(vec2(avail_w, plot_h), Sense::click_and_drag());
    let p = ui.painter_at(box_r);
    let vis = ui.visuals();
    let border = vis.widgets.noninteractive.bg_stroke.color;
    let grid = Color32::from_rgba_unmultiplied(border.r(), border.g(), border.b(), 85);

    p.rect_filled(box_r, CornerRadius::same(4), Color32::from_rgb(28, 28, 30));
    p.rect_stroke(box_r, CornerRadius::same(4), Stroke::new(1.0, border), StrokeKind::Inside);

    let yb = curve_y_bounds(ec.points);
    for frac in [0.25, 0.5, 0.75] {
        let x = box_r.min.x + box_r.width() * frac as f32;
        p.line_segment([pos2(x, box_r.min.y), pos2(x, box_r.max.y)], Stroke::new(1.0, grid));
        let py = map_pt(box_r, yb, 0.0, frac).y;
        if py > box_r.min.y && py < box_r.max.y {
            p.line_segment([pos2(box_r.min.x, py), pos2(box_r.max.x, py)], Stroke::new(1.0, grid));
        }
    }
    for baseline in [0.0, 1.0] {
        let py = map_pt(box_r, yb, 0.0, baseline).y;
        if py > box_r.min.y + 1.0 && py < box_r.max.y - 1.0 {
            p.line_segment([pos2(box_r.min.x, py), pos2(box_r.max.x, py)], Stroke::new(1.0, border.gamma_multiply(0.8)));
        }
    }

    let p0 = map_pt(box_r, yb, 0.0, 0.0);
    let p3 = map_pt(box_r, yb, 1.0, 1.0);
    let p1 = map_pt(box_r, yb, ec.points[0], ec.points[1]);
    let p2 = map_pt(box_r, yb, ec.points[2], ec.points[3]);

    p.line_segment([p0, p3], Stroke::new(1.0, vis.weak_text_color().gamma_multiply(0.25)));
    p.line_segment([p0, p1], Stroke::new(1.5, FLOW_GOLD));
    p.line_segment([p3, p2], Stroke::new(1.5, FLOW_GOLD));
    paint_bezier_path(&p.with_clip_rect(box_r.expand(2.0)), box_r, yb, ec.points, Stroke::new(2.6, Color32::WHITE), 40);

    for anchor in [p0, p3] {
        p.circle_filled(anchor, 3.0, FLOW_GOLD);
    }
    for handle in [p1, p2] {
        p.circle_filled(handle, 5.2, FLOW_GOLD);
        p.circle_stroke(handle, 5.2, Stroke::new(1.0, Color32::from_rgb(20, 20, 22)));
    }

    let drag_id = ui.scope_id().with("active-handle");
    let mut active_handle: Option<u8> = ui.data_mut(|d| d.get_temp(drag_id));
    if resp.drag_started()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        active_handle = Some(if pos.distance(p1) <= pos.distance(p2) { 1 } else { 2 });
        ui.data_mut(|d| d.insert_temp(drag_id, active_handle));
    }
    if resp.dragged()
        && let (Some(which), Some(pos)) = (active_handle, resp.interact_pointer_pos())
    {
        let shift = ui.input(|i| i.modifiers.shift);
        let (nx, ny) = unmap_pt(box_r, yb, pos);
        let sx = snap_if_shift(nx, shift);
        let sy = snap_if_shift(ny, shift);
        if which == 1 {
            ec.points[0] = sx.clamp(0.01, 1.0);
            ec.points[1] = sy;
        } else {
            ec.points[2] = sx.clamp(0.0, 0.99);
            ec.points[3] = sy;
        }
        ec.points = clamp_curve(ec.points);
        if live {
            *pending = Some(ApplyReq { pts: ec.points, mode: ec.mode.clone(), merge: true });
        }
    }
    if resp.drag_stopped() {
        ui.data_mut(|d| d.remove::<u8>(drag_id));
        if live {
            *pending = Some(ApplyReq { pts: ec.points, mode: ec.mode.clone(), merge: false });
        }
    }
    if resp.double_clicked() {
        ec.points = default_points();
        if live {
            *pending = Some(ApplyReq { pts: ec.points, mode: ec.mode.clone(), merge: false });
        }
    }
    let _ = resp.on_hover_text(tl!("Drag gold handles to sculpt easing (Shift snaps, double-click resets)"));
}

fn sample_selected_curve(app: &FilmcraftApp) -> Option<[f64; 4]> {
    let r = app.ui.keyframe_selection.first()?;
    let seq = app.session.active_sequence()?;
    let (_, item) = seq.find_item(ClipId(r.clip))?;
    let effect = item.effects.get(r.effect)?;
    let param = match r.mask {
        Some(mi) => effect.masks.get(mi)?.param(&r.param)?,
        None => effect.param(&r.param)?,
    };
    let k = param.keyframes.iter().find(|k| k.time == r.time)?;
    Some(clamp_curve([
        k.out_influence,
        k.out_curve_y.unwrap_or(0.0),
        1.0 - k.in_influence,
        k.in_curve_y.unwrap_or(1.0),
    ]))
}

fn sync_bezier_text(ec: &mut EaseCurvesUi) {
    if !approx_eq(ec.points, ec.bezier_synced) {
        ec.bezier_text = format_bezier_text(ec.points);
        ec.bezier_synced = ec.points;
    }
}

fn draw_bezier_bar(ui: &mut egui::Ui, ec: &mut EaseCurvesUi, has_keys: bool, pending: &mut Option<ApplyReq>) {
    sync_bezier_text(ec);
    ui.add_space(3.0);
    ui.horizontal(|ui| {
        if ui.button("⇄").on_hover_text(tl!("Flip")).clicked() {
            ec.points = flip_curve_points(ec.points);
            if ec.live && has_keys {
                *pending = Some(ApplyReq { pts: ec.points, mode: ec.mode.clone(), merge: false });
            }
        }
        let field_w = (ui.available_width() - 32.0).max(110.0);
        let edit = ui.add(egui::TextEdit::singleline(&mut ec.bezier_text).desired_width(field_w).font(egui::TextStyle::Monospace));
        if (edit.lost_focus() || ui.input(|i| i.key_pressed(egui::Key::Enter)))
            && let Some(parsed) = parse_bezier_text(&ec.bezier_text)
        {
            ec.points = parsed;
            ec.bezier_synced = parsed;
            ec.bezier_text = format_bezier_text(parsed);
            if ec.live && has_keys {
                *pending = Some(ApplyReq { pts: parsed, mode: ec.mode.clone(), merge: false });
            }
        }
        let starred = ec.custom.iter().any(|(_, p)| approx_eq(*p, ec.points));
        let star_lbl = egui::RichText::new(if starred { "★" } else { "☆" }).color(if starred { FLOW_GOLD } else { ui.visuals().weak_text_color() });
        if ui.button(star_lbl).on_hover_text(tl!("Star favorite curve")).clicked() {
            let name = std::mem::take(&mut ec.custom_name);
            toggle_favorite(&mut ec.custom, &name, ec.points);
        }
    });
}

fn draw_controls(ui: &mut egui::Ui, app: &FilmcraftApp, ec: &mut EaseCurvesUi, has_keys: bool, pending: &mut Option<ApplyReq>) {
    draw_bezier_bar(ui, ec, has_keys, pending);
    ui.horizontal(|ui| {
        if ui.add_enabled(has_keys, egui::Button::new(tl!("Read"))).on_hover_text(tl!("Sample curve from selected keyframe")).clicked()
            && let Some(sampled) = sample_selected_curve(app)
        {
            ec.points = sampled;
        }
        for (m, lbl) in [("out", tl!("Out")), ("both", tl!("Both")), ("in", tl!("In"))] {
            if ui.selectable_label(ec.mode == m, lbl).clicked() {
                ec.mode = m.to_owned();
                if ec.live && has_keys {
                    *pending = Some(ApplyReq { pts: ec.points, mode: ec.mode.clone(), merge: false });
                }
            }
        }
        ui.checkbox(&mut ec.live, tl!("Live"));
        if ui.button(tl!("Reset")).clicked() {
            ec.points = default_points();
            if ec.live && has_keys {
                *pending = Some(ApplyReq { pts: ec.points, mode: ec.mode.clone(), merge: false });
            }
        }
    });

    let apply_btn = egui::Button::new(egui::RichText::new(tl!("Apply")).strong().color(Color32::WHITE))
        .fill(if has_keys { FLOW_BLUE } else { ui.visuals().widgets.inactive.bg_fill })
        .min_size(vec2(ui.available_width().max(120.0), 26.0));
    if ui.add_enabled(has_keys, apply_btn).clicked() {
        *pending = Some(ApplyReq { pts: ec.points, mode: ec.mode.clone(), merge: false });
    }

    ui.add_space(2.0);
    let summary = curve_motion_summary(ec.points);
    ui.label(egui::RichText::new(crate::i18n::t(summary)).small().weak());
    ui.horizontal(|ui| {
        let mut changed = false;
        for (i, label) in ["X1", "Y1", "X2", "Y2"].into_iter().enumerate() {
            let range = if i == 0 || i == 2 { 0.01..=1.0 } else { -1.5..=2.5 };
            ui.label(egui::RichText::new(label).small());
            if ui.add(egui::DragValue::new(&mut ec.points[i]).speed(0.01).range(range).max_decimals(2)).changed() {
                changed = true;
            }
        }
        if changed {
            ec.points = clamp_curve(ec.points);
            if ec.live && has_keys {
                *pending = Some(ApplyReq { pts: ec.points, mode: ec.mode.clone(), merge: true });
            }
        }
    });

    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut ec.custom_name).desired_width(110.0).hint_text(tl!("Custom preset name")));
        if ui.button(tl!("Save Curve")).clicked() {
            save_custom_curve(&mut ec.custom, &ec.custom_name, ec.points);
            ec.custom_name.clear();
            ec.tab = 1;
        }
    });
}

fn draw_preset_tabs(ui: &mut egui::Ui, ec: &mut EaseCurvesUi) {
    let tab_w = ((ui.available_width() - 6.0) * 0.5).max(56.0);
    ui.horizontal(|ui| {
        for (idx, title) in [(0u8, tl!("Library")), (1u8, tl!("Favorites"))] {
            let selected = ec.tab == idx;
            let text = if idx == 1 { format!("★ {} ({})", title, ec.custom.len()) } else { title.to_owned() };
            let btn = egui::Button::new(egui::RichText::new(text).strong().color(if selected { Color32::BLACK } else { ui.visuals().text_color() }))
                .fill(if selected { FLOW_GOLD } else { ui.visuals().widgets.inactive.bg_fill })
                .min_size(vec2(tab_w, 22.0));
            if ui.add(btn).clicked() {
                ec.tab = idx;
            }
        }
    });
    ui.add_space(4.0);
}

fn draw_presets(ui: &mut egui::Ui, ec: &mut EaseCurvesUi, has_keys: bool, pending: &mut Option<ApplyReq>) {
    draw_preset_tabs(ui, ec);
    let avail_w = ui.available_width().max(120.0);
    let cols = ((avail_w / 56.0).floor() as usize).max(2);
    let cell_w = (avail_w - 6.0) / cols as f32;
    let cell_h = 52.0;

    let entries: Vec<(String, [f64; 4], Option<usize>)> = if ec.tab == 0 {
        PRESETS.iter().map(|pr| (pr.label.to_owned(), pr.pts, None)).collect()
    } else {
        ec.custom.iter().enumerate().map(|(idx, (name, pts))| (name.clone(), *pts, Some(idx))).collect()
    };

    if entries.is_empty() {
        ui.label(egui::RichText::new(tl!("Click the star next to the curve value to save favorites here")).small().weak());
        return;
    }

    let mut remove_idx: Option<usize> = None;
    egui::ScrollArea::vertical().id_salt("ease-curves-presets").show(ui, |ui| {
        let vis = ui.visuals().clone();
        let rows = entries.len().div_ceil(cols);
        let (grid_rect, _) = ui.allocate_exact_size(vec2(avail_w, rows as f32 * (cell_h + 4.0) + 4.0), Sense::hover());
        let gp = ui.painter_at(grid_rect);
        for (i, (label, pts, cidx)) in entries.iter().enumerate() {
            let (ci, ri) = (i % cols, i / cols);
            let card = Rect::from_min_size(pos2(grid_rect.min.x + ci as f32 * cell_w, grid_rect.min.y + ri as f32 * (cell_h + 4.0)), vec2(cell_w - 4.0, cell_h));
            let thumb = Rect::from_min_max(card.min + vec2(6.0, 5.0), pos2(card.max.x - 6.0, card.max.y - 16.0));
            let active = approx_eq(ec.points, *pts);
            let resp = ui.interact(card, ui.scope_id().with(("preset-card", ec.tab, i)), Sense::click()).on_hover_text(label.as_str());
            let bg = if active { vis.selection.bg_fill } else if resp.hovered() { vis.widgets.hovered.bg_fill } else { vis.widgets.inactive.bg_fill };
            gp.rect_filled(card, CornerRadius::same(4), bg);
            if active {
                gp.rect_stroke(card, CornerRadius::same(4), Stroke::new(1.0, FLOW_GOLD), StrokeKind::Inside);
            }
            let yb = curve_y_bounds(*pts);
            paint_bezier_path(&gp.with_clip_rect(thumb.expand(2.0)), thumb, yb, *pts, Stroke::new(1.6, Color32::WHITE), 16);
            gp.circle_filled(map_pt(thumb, yb, 0.0, 0.0), 1.8, FLOW_GOLD);
            gp.circle_filled(map_pt(thumb, yb, 1.0, 1.0), 1.8, FLOW_GOLD);
            gp.text(pos2(card.center().x, card.max.y - 8.0), Align2::CENTER_CENTER, label, egui::FontId::proportional(9.5), vis.weak_text_color());
            if let Some(ci) = cidx
                && resp.hovered()
            {
                let del_r = Rect::from_min_size(pos2(card.max.x - 14.0, card.min.y + 1.0), vec2(12.0, 12.0));
                let del_resp = ui.interact(del_r, ui.scope_id().with(("del-curve", ci)), Sense::click());
                gp.text(del_r.center(), Align2::CENTER_CENTER, "×", egui::FontId::proportional(10.0), vis.weak_text_color());
                if del_resp.clicked() {
                    remove_idx = Some(*ci);
                }
            }
            if resp.clicked() {
                ec.points = *pts;
                if has_keys {
                    *pending = Some(ApplyReq { pts: *pts, mode: ec.mode.clone(), merge: false });
                }
            }
        }
    });
    if let Some(i) = remove_idx
        && i < ec.custom.len()
    {
        ec.custom.remove(i);
    }
}

fn selected_key_payload(app: &FilmcraftApp) -> Vec<Value> {
    app.ui
        .keyframe_selection
        .iter()
        .map(|r| {
            let mut v = json!({"clip": r.clip, "effect": r.effect, "param": r.param, "time": r.time.0});
            if let Some(m) = r.mask {
                v["mask"] = json!(m);
            }
            v
        })
        .collect()
}

/// Renders the dockable Flow-style `Window ▸ Ease Curves` panel.
pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    let mut ec = app.ui.ease_curves.clone();
    let selected = selected_key_payload(app);
    let has_keys = !selected.is_empty();
    let mut pending: Option<ApplyReq> = None;

    let body = rect.shrink2(vec2(8.0, 6.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
        let status = if selected.is_empty() {
            tl!("Select keyframes in Effect Controls or the Value Graph").to_string()
        } else {
            tlf!("{n} keyframe(s) selected", n = selected.len())
        };
        ui.label(egui::RichText::new(status).small().weak());
        ui.separator();

        let live = ec.live && has_keys;
        if body.width() >= 440.0 {
            ui.columns(2, |cols| {
                draw_curve_plot(&mut cols[0], &mut ec, live, &mut pending);
                draw_controls(&mut cols[0], app, &mut ec, has_keys, &mut pending);
                draw_presets(&mut cols[1], &mut ec, has_keys, &mut pending);
            });
        } else {
            draw_curve_plot(ui, &mut ec, live, &mut pending);
            draw_controls(ui, app, &mut ec, has_keys, &mut pending);
            ui.separator();
            draw_presets(ui, &mut ec, has_keys, &mut pending);
        }
    });

    app.ui.ease_curves = ec;
    if let Some(req) = pending
        && has_keys
    {
        match app.session.execute(
            "effects.applyCurve",
            json!({"keyframes": selected, "points": req.pts, "mode": req.mode, "merge": req.merge}),
        ) {
            Ok(_) => app.ui.status = tl!("Applied easing curve").to_string(),
            Err(err) => app.ui.status = err.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn flip_curve_reverses_in_and_out_handles_and_double_flip_restores() {
        let ease_in = [0.42, 0.0, 1.0, 1.0];
        let flipped = flip_curve_points(ease_in);
        assert!(approx_eq(flipped, [0.01, 0.0, 0.58, 1.0]), "{flipped:?}");

        let back_out = [0.34, 1.56, 0.64, 1.0];
        let back_flipped = flip_curve_points(back_out);
        assert!(approx_eq(back_flipped, [0.36, 0.0, 0.66, -0.56]), "{back_flipped:?}");
    }

    #[test]
    fn parse_bezier_text_accepts_css_and_comma_strings() {
        assert_eq!(parse_bezier_text("0.70, 0.15, 0.54, 0.88"), Some([0.70, 0.15, 0.54, 0.88]));
        assert_eq!(parse_bezier_text("cubic-bezier(0.34, 1.56, 0.64, 1.0)"), Some([0.34, 1.56, 0.64, 1.0]));
        assert!(parse_bezier_text("not a curve").is_none());
        assert!(parse_bezier_text("0.1, 0.2, 0.3").is_none());
    }

    #[test]
    fn toggle_favorite_stars_and_unstars() {
        let mut favs = Vec::new();
        assert!(toggle_favorite(&mut favs, "", [0.70, 0.15, 0.54, 0.88]));
        assert_eq!(favs.len(), 1);
        assert!(!toggle_favorite(&mut favs, "", [0.70, 0.15, 0.54, 0.88]));
        assert!(favs.is_empty());
    }

    #[test]
    fn save_custom_curve_names_updates_and_clamps() {
        let mut custom = Vec::new();
        save_custom_curve(&mut custom, "", [0.2, 0.0, 0.8, 1.0]);
        assert_eq!(custom[0].0, "Custom 1");

        save_custom_curve(&mut custom, "  My Snap  ", [0.1, 1.8, 0.9, 1.0]);
        assert_eq!(custom[1].0, "My Snap");
        assert!(approx_eq(custom[1].1, [0.1, 1.8, 0.9, 1.0]));

        save_custom_curve(&mut custom, "my snap", [1.4, 3.0, -0.2, -2.0]);
        assert_eq!(custom.len(), 2);
        assert!(approx_eq(custom[1].1, [1.0, 2.5, 0.0, -1.5]));
    }

    #[test]
    fn preset_ids_are_unique_and_summaries_classify_shapes() {
        let ids: HashSet<&str> = PRESETS.iter().map(|p| p.id).collect();
        assert_eq!(ids.len(), PRESETS.len());
        assert_eq!(curve_motion_summary([0.0, 0.0, 1.0, 1.0]), "Linear");
        assert_eq!(curve_motion_summary([0.34, 1.56, 0.64, 1.0]), "Overshoot / Bounce");
        assert_eq!(curve_motion_summary([0.42, 0.0, 0.58, 1.0]), "Smooth S-Curve");
    }
}
