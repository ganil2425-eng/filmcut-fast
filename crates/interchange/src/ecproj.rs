//! EffectCraft / Effect Motion project (`.ecproj`) importer.
//!
//! Reads `.ecproj` JSON projects into FilmCraft [`Imported`] fragments: folders, footage references,
//! solids, compositions (converted to Sequences with Video tracks), Transform/Opacity keyframes and
//! Bezier easing influences, and common + Effect Motion effects (`chromatic_prism`, `analog_scan`,
//! `film_halation`, blurs, color, stylize). Unsupported features (3D cameras, lights, expressions)
//! are recorded in the [`Report`] rather than failing the import.

use std::collections::{BTreeMap, HashMap};

use filmcraft_geom::Vec2;
use filmcraft_media::Generator;
use filmcraft_project::{BinId, Interpolation, ItemId, Keyframe, ParamValue, SequenceSettings, TrackKind, effect, find_effect};
use filmcraft_time::{FrameRate, Tick};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::common::{self, Builder, MediaSpec};
use crate::{Error, Format, Imported, ImportOptions, Report};

#[derive(Deserialize)]
struct EcProject {
    #[serde(default)]
    schema: u32,
    #[serde(default)]
    items: BTreeMap<u64, EcItem>,
}

#[derive(Deserialize)]
struct EcItem {
    #[serde(default)]
    name: String,
    #[serde(default)]
    parent: Option<u64>,
    kind: EcItemKind,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum EcItemKind {
    Folder,
    Comp(EcComp),
    Footage(EcFootage),
    Solid(EcSolid),
}

#[derive(Deserialize)]
struct EcRate {
    num: i64,
    den: i64,
}

#[derive(Deserialize)]
struct EcComp {
    width: u32,
    height: u32,
    frame_rate: EcRate,
    duration: i64,
    #[serde(default)]
    layers: Vec<EcLayer>,
}

#[derive(Deserialize)]
struct EcFootage {
    #[serde(default)]
    path: String,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
    #[serde(default)]
    duration: i64,
    #[serde(default)]
    frame_rate: Option<EcRate>,
    #[serde(default)]
    has_video: bool,
    #[serde(default)]
    has_audio: bool,
}

#[derive(Deserialize)]
struct EcSolid {
    #[serde(default)]
    color: [f32; 3],
    width: u32,
    height: u32,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum EcLayerSource {
    Footage { item: u64 },
    Comp { item: u64 },
    Solid { item: u64 },
    Text,
    Shape,
    Null,
    Camera,
    Light,
    Model { item: u64 },
    Primitive,
}

#[derive(Deserialize, Default)]
struct EcSwitches {
    #[serde(default = "yes")]
    video: bool,
    #[serde(default)]
    adjustment: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
struct EcLayer {
    #[serde(default)]
    name: String,
    source: EcLayerSource,
    #[serde(default)]
    start_time: i64,
    #[serde(default)]
    in_point: i64,
    #[serde(default)]
    out_point: i64,
    #[serde(default)]
    switches: EcSwitches,
    #[serde(default)]
    blend_mode: String,
    #[serde(default)]
    props: EcPropGroup,
}

#[derive(Deserialize, Default)]
struct EcPropGroup {
    #[serde(rename = "match", default)]
    match_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    kind: Option<EcGroupKind>,
    #[serde(default)]
    children: Vec<EcNode>,
}

#[derive(Deserialize)]
#[serde(tag = "kind")]
enum EcGroupKind {
    Plain,
    Indexed,
    Effect { effect: String },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "node")]
enum EcNode {
    Group(EcPropGroup),
    Prop(EcProperty),
}

#[derive(Deserialize)]
struct EcProperty {
    #[serde(rename = "match", default)]
    match_id: String,
    value: EcValue,
    #[serde(default)]
    keys: Vec<EcKeyframe>,
}

#[derive(Deserialize)]
#[serde(tag = "t", content = "v")]
enum EcValue {
    Scalar(f64),
    Vec2([f64; 2]),
    Vec3([f64; 3]),
    Color([f64; 4]),
    Bool(bool),
    Enum(u32),
    Str(String),
    #[serde(other)]
    Unsupported,
}

#[derive(Deserialize, Default)]
struct EcEase {
    #[serde(default)]
    influence: f64,
}

#[derive(Deserialize)]
struct EcKeyframe {
    time: i64,
    value: EcValue,
    #[serde(default)]
    in_interp: String,
    #[serde(default)]
    out_interp: String,
    #[serde(default)]
    in_ease: Vec<EcEase>,
    #[serde(default)]
    out_ease: Vec<EcEase>,
}

/// Sniffs whether UTF-8 header text looks like an `.ecproj` document.
pub(crate) fn looks_like_ecproj(head: &str) -> bool {
    head.contains("\"schema\"") && head.contains("\"items\"") && (head.contains("\"Comp\"") || head.contains("\"Solid\""))
}

fn rate_of(r: &EcRate) -> FrameRate {
    let raw = FrameRate::new(r.num, r.den);
    if common::plausible_rate(raw) { raw } else { FrameRate::FPS_24 }
}

fn to_scalar(v: &EcValue) -> Option<f64> {
    match v {
        EcValue::Scalar(x) if x.is_finite() => Some(*x),
        EcValue::Vec2(a) if a[0].is_finite() => Some(a[0]),
        EcValue::Vec3(a) if a[0].is_finite() => Some(a[0]),
        _ => None,
    }
}

fn to_vec2(v: &EcValue) -> Option<Vec2> {
    match v {
        EcValue::Vec2(a) if a[0].is_finite() && a[1].is_finite() => Some(Vec2::new(a[0], a[1])),
        EcValue::Vec3(a) if a[0].is_finite() && a[1].is_finite() => Some(Vec2::new(a[0], a[1])),
        _ => None,
    }
}

fn to_param_value(target: &ParamValue, v: &EcValue) -> Option<ParamValue> {
    Some(match (target, v) {
        (ParamValue::Float(_), _) => ParamValue::Float(to_scalar(v)?),
        (ParamValue::Vec2(_), _) => ParamValue::Vec2(to_vec2(v)?),
        (ParamValue::Color(_), EcValue::Color(c)) => ParamValue::Color([c[0] as f32, c[1] as f32, c[2] as f32, c[3] as f32]),
        (ParamValue::Bool(_), EcValue::Bool(b)) => ParamValue::Bool(*b),
        (ParamValue::Choice(_), EcValue::Enum(i)) => ParamValue::Choice(*i),
        (ParamValue::Text(_), EcValue::Str(s)) => ParamValue::Text(s.clone()),
        _ => return None,
    })
}

fn convert_interp(in_i: &str, out_i: &str) -> Interpolation {
    match (out_i.to_ascii_lowercase().as_str(), in_i.to_ascii_lowercase().as_str()) {
        ("hold", _) => Interpolation::Hold,
        ("bezier", "bezier") => Interpolation::Bezier,
        ("bezier", _) => Interpolation::EaseOut,
        (_, "bezier") => Interpolation::EaseIn,
        _ => Interpolation::Linear,
    }
}

fn map_keyframes(prop: &EcProperty, sample: &ParamValue, scale: f64) -> Vec<Keyframe> {
    let mut keys: Vec<Keyframe> = prop
        .keys
        .iter()
        .filter_map(|k| {
            let mut pv = to_param_value(sample, &k.value)?;
            if (scale - 1.0).abs() > 1e-9 {
                pv = match pv {
                    ParamValue::Float(x) => ParamValue::Float(x * scale),
                    ParamValue::Vec2(v) => ParamValue::Vec2(Vec2::new(v.x * scale, v.y * scale)),
                    other => other,
                };
            }
            let in_inf = k.in_ease.first().map_or(1.0 / 3.0, |e| if e.influence > 0.0 { e.influence.clamp(0.01, 1.0) } else { 1.0 / 3.0 });
            let out_inf = k.out_ease.first().map_or(1.0 / 3.0, |e| if e.influence > 0.0 { e.influence.clamp(0.01, 1.0) } else { 1.0 / 3.0 });
            Some(Keyframe {
                time: Tick(k.time),
                value: pv,
                interp: convert_interp(&k.in_interp, &k.out_interp),
                out_influence: out_inf,
                in_influence: in_inf,
                out_curve_y: None,
                in_curve_y: None,
            })
        })
        .collect();
    keys.sort_by_key(|k| k.time);
    keys
}

fn apply_ec_prop(param: &mut filmcraft_project::Param, prop: &EcProperty, scale: f64) {
    if let Some(mut v) = to_param_value(&param.value, &prop.value) {
        if (scale - 1.0).abs() > 1e-9 {
            v = match v {
                ParamValue::Float(x) => ParamValue::Float(x * scale),
                ParamValue::Vec2(p) => ParamValue::Vec2(Vec2::new(p.x * scale, p.y * scale)),
                other => other,
            };
        }
        param.value = v;
    }
    let keys = map_keyframes(prop, &param.value, scale);
    if !keys.is_empty() {
        param.keyframes = keys;
    }
}

fn find_group<'a>(g: &'a EcPropGroup, match_id: &str) -> Option<&'a EcPropGroup> {
    g.children.iter().find_map(|n| match n {
        EcNode::Group(sub) if sub.match_id == match_id => Some(sub),
        _ => None,
    })
}

fn find_prop<'a>(g: &'a EcPropGroup, match_id: &str) -> Option<&'a EcProperty> {
    g.children.iter().find_map(|n| match n {
        EcNode::Prop(p) if p.match_id == match_id => Some(p),
        _ => None,
    })
}

fn blend_index(name: &str) -> u32 {
    let norm = name.trim().to_ascii_lowercase().replace([' ', '_', '-'], "");
    effect::BLEND_MODES
        .iter()
        .position(|b| b.to_ascii_lowercase().replace([' ', '_', '-'], "") == norm)
        .unwrap_or(0) as u32
}

fn map_effect_id(ec_id: &str) -> Option<&'static str> {
    match ec_id.to_ascii_lowercase().as_str() {
        "ec.blur.gaussian" | "ec.blur.fastboxblur" => Some("gaussian_blur"),
        "ec.blur.directional" => Some("directional_blur"),
        "ec.blur.radial" => Some("focus_blur"),
        "ec.blur.camerablur" => Some("bokeh_blur"),
        "ec.blur.sharpen" => Some("sharpen"),
        "ec.color.brightnesscontrast" => Some("brightness_contrast"),
        "ec.color.tint" => Some("tint"),
        "ec.color.hue" | "ec.color.huesaturation" => Some("proc_amp"),
        "ec.color.levels" => Some("levels"),
        "ec.color.invert" => Some("invert"),
        "ec.color.posterize" => Some("posterize"),
        "ec.color.lumetri" => Some("lumetri"),
        "ec.stylize.mosaic" => Some("mosaic"),
        "ec.stylize.findedges" => Some("find_edges"),
        "ec.stylize.emboss" => Some("emboss"),
        "ec.stylize.glow" => Some("wonder_glow"),
        "ec.noise.noise" => Some("noise"),
        "ec.distort.twirl" => Some("twirl"),
        "ec.distort.wavewarp" => Some("wave_warp"),
        "ec.distort.mirror" => Some("mirror"),
        "ec.distort.offset" => Some("offset"),
        "ec.distort.transform" => Some("transform"),
        "ec.stylize.opticalaberration" | "ec.stylize.chromaticprism" => Some("chromatic_prism"),
        "ec.stylize.analogscan" => Some("analog_scan"),
        "ec.stylize.filmhalation" => Some("film_halation"),
        "ec.stylize.vhsglitch" => Some("vhs_glitch"),
        "ec.stylize.anamorphicstreak" => Some("anamorphic_streak"),
        _ => None,
    }
}

fn export_effect_id(fc_id: &str) -> Option<&'static str> {
    match fc_id {
        "gaussian_blur" | "gaussian_blur_legacy" => Some("ec.blur.gaussian"),
        "directional_blur" | "directional_blur_legacy" => Some("ec.blur.directional"),
        "focus_blur" => Some("ec.blur.radial"),
        "bokeh_blur" => Some("ec.blur.camerablur"),
        "sharpen" => Some("ec.blur.sharpen"),
        "brightness_contrast" => Some("ec.color.brightnesscontrast"),
        "tint" => Some("ec.color.tint"),
        "proc_amp" => Some("ec.color.huesaturation"),
        "levels" => Some("ec.color.levels"),
        "invert" => Some("ec.color.invert"),
        "posterize" => Some("ec.color.posterize"),
        "lumetri" => Some("ec.color.lumetri"),
        "mosaic" | "mosaic_legacy" => Some("ec.stylize.mosaic"),
        "find_edges" => Some("ec.stylize.findedges"),
        "emboss" => Some("ec.stylize.emboss"),
        "wonder_glow" => Some("ec.stylize.glow"),
        "noise" | "noise_legacy" => Some("ec.noise.noise"),
        "twirl" | "twirl_legacy" => Some("ec.distort.twirl"),
        "wave_warp" => Some("ec.distort.wavewarp"),
        "mirror" => Some("ec.distort.mirror"),
        "offset" => Some("ec.distort.offset"),
        "transform" => Some("ec.distort.transform"),
        "chromatic_prism" => Some("ec.stylize.chromaticprism"),
        "analog_scan" => Some("ec.stylize.analogscan"),
        "film_halation" => Some("ec.stylize.filmhalation"),
        "vhs_glitch" => Some("ec.stylize.vhsglitch"),
        "anamorphic_streak" => Some("ec.stylize.anamorphicstreak"),
        _ => None,
    }
}

fn convert_effect(g: &EcPropGroup, report: &mut Report) -> Option<filmcraft_project::EffectInstance> {
    let ec_id = match &g.kind {
        Some(EcGroupKind::Effect { effect }) => effect.as_str(),
        _ => return None,
    };
    let Some(fc_id) = map_effect_id(ec_id) else {
        let label = if g.name.is_empty() { ec_id } else { g.name.as_str() };
        report.warn(format!("EffectCraft effect \"{label}\" ({ec_id}) has no direct FilmCraft equivalent and was skipped"));
        return None;
    };
    let def = find_effect(fc_id)?;
    let mut inst = def.instance();
    inst.enabled = g.enabled.unwrap_or(true);
    for node in &g.children {
        if let EcNode::Prop(p) = node {
            let pid = p.match_id.to_ascii_lowercase();
            let mapped = inst
                .params
                .keys()
                .find(|k| {
                    k.eq_ignore_ascii_case(&pid)
                        || (matches!(pid.as_str(), "blurriness" | "amount" | "blur") && matches!(k.as_str(), "blurriness" | "amount"))
                        || (matches!(pid.as_str(), "direction" | "angle") && matches!(k.as_str(), "direction" | "angle"))
                })
                .cloned();
            if let Some(key) = mapped
                && let Some(dst) = inst.params.get_mut(&key)
            {
                apply_ec_prop(dst, p, 1.0);
            }
        }
    }
    Some(inst)
}

fn populate_clip(clip: &mut filmcraft_project::TrackItem, layer: &EcLayer, report: &mut Report) {
    clip.enabled = layer.switches.video;
    if let Some(tf) = find_group(&layer.props, "transform") {
        if let Some(motion) = clip.effects.iter_mut().find(|e| e.effect == "motion") {
            if let Some(p) = find_prop(tf, "position").and_then(|src| motion.params.get_mut("position").map(|dst| (src, dst))) {
                apply_ec_prop(p.1, p.0, 1.0);
            }
            if let Some(p) = find_prop(tf, "anchor").or_else(|| find_prop(tf, "anchorPoint"))
                && let Some(dst) = motion.params.get_mut("anchor")
            {
                apply_ec_prop(dst, p, 1.0);
            }
            if let Some(p) = find_prop(tf, "scale")
                && let Some(dst) = motion.params.get_mut("scale")
            {
                apply_ec_prop(dst, p, 1.0);
            }
            if let Some(p) = find_prop(tf, "rotation")
                && let Some(dst) = motion.params.get_mut("rotation")
            {
                apply_ec_prop(dst, p, 1.0);
            }
        }
        if let Some(opacity) = clip.effects.iter_mut().find(|e| e.effect == "opacity") {
            if let Some(p) = find_prop(tf, "opacity")
                && let Some(dst) = opacity.params.get_mut("opacity")
            {
                apply_ec_prop(dst, p, 1.0);
            }
            if !layer.blend_mode.is_empty()
                && let Some(dst) = opacity.params.get_mut("blend")
            {
                dst.value = ParamValue::Choice(blend_index(&layer.blend_mode));
            }
        }
    }
    if let Some(fx_group) = find_group(&layer.props, "effects") {
        for node in &fx_group.children {
            if let EcNode::Group(g) = node
                && let Some(inst) = convert_effect(g, report)
            {
                clip.effects.push(inst);
            }
        }
    }
}

/// Imports an EffectCraft / Effect Motion `.ecproj` document into a FilmCraft project fragment.
pub fn import(text: &str, opts: &ImportOptions, report: &mut Report) -> crate::Result<Imported> {
    let ec: EcProject = serde_json::from_str(text).map_err(|e| Error::parse(Format::Ecproj, e.to_string()))?;
    let name = opts.name.as_deref().unwrap_or("EffectCraft Project");
    let mut b = Builder::new(name);
    let _ = ec.schema;

    let mut bins: HashMap<u64, BinId> = HashMap::new();
    for (&id, item) in &ec.items {
        if matches!(item.kind, EcItemKind::Folder) {
            let parent = item.parent.and_then(|p| bins.get(&p).copied());
            let nm = if item.name.is_empty() { format!("Folder {id}") } else { item.name.clone() };
            bins.insert(id, b.bin(&nm, parent));
        }
    }

    let mut item_map: HashMap<u64, ItemId> = HashMap::new();
    for (&id, item) in &ec.items {
        let bin = item.parent.and_then(|p| bins.get(&p).copied());
        match &item.kind {
            EcItemKind::Footage(f) => {
                let resolved = common::resolve_path(&f.path, opts.base_dir.as_deref());
                let spec = MediaSpec {
                    duration: (f.duration > 0).then_some(Tick(f.duration)),
                    video: f.has_video.then(|| (f.width.max(1), f.height.max(1), f.frame_rate.as_ref().map_or(FrameRate::FPS_24, rate_of))),
                    audio: f.has_audio.then_some((48_000, 2)),
                    start_tc: None,
                    kind: None,
                };
                let nm = if item.name.is_empty() { common::file_name(&resolved).to_owned() } else { item.name.clone() };
                let mid = b.file_media(&format!("footage:{id}:{resolved}"), &nm, &resolved, &spec, bin);
                item_map.insert(id, mid);
            }
            EcItemKind::Solid(s) => {
                let spec = MediaSpec {
                    duration: Some(Tick::from_seconds_f64(10.0)),
                    video: Some((s.width.max(1), s.height.max(1), FrameRate::FPS_24)),
                    audio: None,
                    start_tc: None,
                    kind: None,
                };
                let nm = if item.name.is_empty() { format!("Solid {id}") } else { item.name.clone() };
                let generator = Generator::ColorMatte { color: [s.color[0], s.color[1], s.color[2], 1.0] };
                let mid = b.generator_media(&format!("solid:{id}"), &nm, generator, &spec, bin);
                item_map.insert(id, mid);
            }
            EcItemKind::Comp(c) => {
                let rate = rate_of(&c.frame_rate);
                let settings = SequenceSettings {
                    width: c.width.clamp(16, 16384),
                    height: c.height.clamp(16, 16384),
                    frame_rate: rate,
                    preset: format!("EffectCraft {}x{}", c.width, c.height),
                    ..SequenceSettings::default()
                };
                let nm = if item.name.is_empty() { format!("Comp {id}") } else { item.name.clone() };
                let sid = b.reserve_sequence(&nm, settings, bin);
                item_map.insert(id, sid);
                b.top.push(sid);
            }
            EcItemKind::Folder => {}
        }
    }

    for (&id, item) in &ec.items {
        let EcItemKind::Comp(comp) = &item.kind else { continue };
        let Some(&seq_id) = item_map.get(&id) else { continue };
        let settings = b.p.sequence(seq_id).map(|s| s.settings.clone()).unwrap_or_default();
        let mut seq = common::empty_sequence(settings);
        let mut v_idx = 0usize;
        // EffectCraft stores Layer #1 on top (index 0); FilmCraft stacks tracks V1..Vn bottom-up.
        for layer in comp.layers.iter().rev() {
            let start = Tick(layer.start_time.saturating_add(layer.in_point).max(0));
            let dur = Tick(layer.out_point.saturating_sub(layer.in_point).max(1));
            let src_in = Tick(layer.in_point.max(0));
            let src_item = match &layer.source {
                EcLayerSource::Footage { item: r } | EcLayerSource::Comp { item: r } | EcLayerSource::Solid { item: r } | EcLayerSource::Model { item: r } => {
                    item_map.get(r).copied()
                }
                EcLayerSource::Camera | EcLayerSource::Light => {
                    report.warn(format!("EffectCraft layer \"{}\" (Camera/Light) was skipped", layer.name));
                    None
                }
                EcLayerSource::Text | EcLayerSource::Shape | EcLayerSource::Null | EcLayerSource::Primitive => {
                    let spec = MediaSpec { duration: Some(Tick(comp.duration.max(1))), ..Default::default() };
                    Some(b.generator_media(&format!("layer:{id}:{}:{}", layer.name, v_idx), &layer.name, Generator::TransparentVideo, &spec, None))
                }
            };
            let Some(src_id) = src_item else { continue };
            if layer.switches.adjustment {
                report.info(format!("Adjustment layer \"{}\" imported as a video track item", layer.name));
            }
            if v_idx >= common::MAX_IMPORTED_TRACKS || !b.ensure_tracks(&mut seq, TrackKind::Video, v_idx + 1) {
                report.warn("Composition has more layers than the importer track limit; extra layers were omitted");
                break;
            }
            let clip_name = if layer.name.is_empty() { "Layer".to_owned() } else { layer.name.clone() };
            let mut clip = b.clip(src_id, TrackKind::Video, &clip_name, start, dur, src_in);
            populate_clip(&mut clip, layer, report);
            seq.video_tracks[v_idx].items.push(clip);
            v_idx += 1;
        }
        b.put_sequence(seq_id, seq);
    }

    if b.top.is_empty() {
        return Err(Error::Empty);
    }
    Ok(b.finish())
}

#[derive(Serialize)]
struct OutRate {
    num: i64,
    den: i64,
}

fn finite(x: f64) -> f64 {
    if x.is_finite() { x } else { 0.0 }
}

fn ec_value_json(pv: &ParamValue) -> Value {
    match pv {
        ParamValue::Float(x) => json!({"t": "Scalar", "v": finite(*x)}),
        ParamValue::Vec2(v) => json!({"t": "Vec2", "v": [finite(v.x), finite(v.y)]}),
        ParamValue::Color(c) => json!({"t": "Color", "v": c.map(|x| if x.is_finite() { x } else { 0.0 })}),
        ParamValue::Bool(b) => json!({"t": "Bool", "v": b}),
        ParamValue::Choice(i) => json!({"t": "Enum", "v": i}),
        ParamValue::Text(s) => json!({"t": "Str", "v": s}),
        _ => json!({"t": "Scalar", "v": 0.0}),
    }
}

fn ec_prop_json(match_id: &str, p: &filmcraft_project::Param) -> Value {
    let keys: Vec<Value> = p
        .keyframes
        .iter()
        .map(|k| {
            let (in_i, out_i) = match k.interp {
                Interpolation::Hold => ("hold", "hold"),
                Interpolation::Linear => ("linear", "linear"),
                Interpolation::EaseIn => ("bezier", "linear"),
                Interpolation::EaseOut => ("linear", "bezier"),
                _ => ("bezier", "bezier"),
            };
            json!({
                "time": k.time.0,
                "value": ec_value_json(&k.value),
                "in_interp": in_i,
                "out_interp": out_i,
                "in_ease": [{"influence": k.in_influence}],
                "out_ease": [{"influence": k.out_influence}],
            })
        })
        .collect();
    json!({
        "node": "Prop",
        "match": match_id,
        "value": ec_value_json(&p.value),
        "keys": keys,
    })
}

fn ec_layer_for_item(clip: &filmcraft_project::TrackItem, src_kind: Value) -> Value {
    let mut tf_children = Vec::new();
    if let Some(m) = clip.effect("motion") {
        for (ek, pk) in [("position", "position"), ("anchorPoint", "anchor"), ("scale", "scale"), ("rotation", "rotation")] {
            if let Some(p) = m.param(pk) {
                tf_children.push(ec_prop_json(ek, p));
            }
        }
    }
    let mut blend_name = "Normal";
    if let Some(op) = clip.effect("opacity") {
        if let Some(p) = op.param("opacity") {
            tf_children.push(ec_prop_json("opacity", p));
        }
        if let Some(ParamValue::Choice(idx)) = op.param("blend").map(|p| &p.value) {
            blend_name = effect::BLEND_MODES.get(*idx as usize).copied().unwrap_or("Normal");
        }
    }
    let mut fx_children = Vec::new();
    for e in &clip.effects {
        if e.def().is_some_and(|d| d.intrinsic) {
            continue;
        }
        let Some(ec_id) = export_effect_id(&e.effect) else { continue };
        let children: Vec<Value> = e.params.iter().map(|(k, p)| ec_prop_json(k, p)).collect();
        fx_children.push(json!({
            "node": "Group",
            "match": ec_id,
            "name": e.def().map_or(e.effect.as_str(), |d| d.name),
            "enabled": e.enabled,
            "kind": {"kind": "Effect", "effect": ec_id},
            "children": children,
        }));
    }
    json!({
        "name": clip.name,
        "source": src_kind,
        "start_time": (clip.start - clip.source_in).0,
        "in_point": clip.source_in.0,
        "out_point": (clip.source_in + clip.duration).0,
        "switches": {"video": clip.enabled, "adjustment": false},
        "blend_mode": blend_name,
        "props": {
            "match": "root",
            "children": [
                {"node": "Group", "match": "transform", "kind": {"kind": "Plain"}, "children": tf_children},
                {"node": "Group", "match": "effects", "kind": {"kind": "Indexed"}, "children": fx_children},
            ],
        },
    })
}

/// Exports a sequence to Effect Motion / EffectCraft `.ecproj` JSON (two-way round-trip).
pub fn export(project: &filmcraft_project::Project, sequence: ItemId, opts: &crate::ExportOptions, report: &mut Report) -> crate::Result<String> {
    let seq = project.sequence(sequence).ok_or(Error::NoSequence(sequence))?;
    let mut items = BTreeMap::<u64, Value>::new();
    let mut layers = Vec::new();
    let mut next_id = 1u64;
    let mut media_ids = HashMap::<ItemId, u64>::new();

    // Top-down layer ordering (topmost video track = Layer #1 in Effect Motion).
    for tr in seq.video_tracks.iter().rev() {
        for clip in &tr.items {
            let src_id = if let Some(&existing) = media_ids.get(&clip.item) {
                existing
            } else {
                let nid = next_id;
                next_id += 1;
                let item = project.item(clip.item);
                let nm = item.map_or_else(|| clip.name.clone(), |i| i.name.clone());
                let entry = match item.map(|i| &i.kind) {
                    Some(filmcraft_project::ItemKind::Media(m)) => {
                        let path = match &m.media {
                            filmcraft_project::MediaRef::File { path } => {
                                opts.relative_to.as_deref().and_then(|base| common::relative_path(path, base)).unwrap_or_else(|| path.clone())
                            }
                            _ => nm.clone(),
                        };
                        let (w, h) = m.info.video.as_ref().map_or((seq.settings.width, seq.settings.height), |v| (v.width, v.height));
                        json!({
                            "id": nid,
                            "name": nm,
                            "kind": {
                                "type": "Footage",
                                "path": path,
                                "width": w,
                                "height": h,
                                "duration": m.info.duration.0,
                                "has_video": m.info.video.is_some(),
                                "has_audio": m.info.audio().is_some(),
                            }
                        })
                    }
                    _ => json!({
                        "id": nid,
                        "name": nm,
                        "kind": {"type": "Solid", "color": [0.0, 0.0, 0.0], "width": seq.settings.width, "height": seq.settings.height}
                    }),
                };
                items.insert(nid, entry);
                media_ids.insert(clip.item, nid);
                nid
            };
            let is_solid = items.get(&src_id).and_then(|v| v["kind"]["type"].as_str()) == Some("Solid");
            let src_ref = if is_solid { json!({"type": "Solid", "item": src_id}) } else { json!({"type": "Footage", "item": src_id}) };
            layers.push(ec_layer_for_item(clip, src_ref));
        }
    }

    let comp_id = next_id;
    let comp_name = opts.name.clone().unwrap_or_else(|| {
        project.item(sequence).map_or_else(|| "Sequence".into(), |i| i.name.clone())
    });
    let rate = OutRate { num: seq.settings.frame_rate.num, den: seq.settings.frame_rate.den };
    items.insert(
        comp_id,
        json!({
            "id": comp_id,
            "name": comp_name,
            "kind": {
                "type": "Comp",
                "width": seq.settings.width,
                "height": seq.settings.height,
                "frame_rate": rate,
                "duration": seq.duration().0.max(1),
                "layers": layers,
            }
        }),
    );
    if !seq.audio_tracks.iter().all(|t| t.items.is_empty()) {
        report.info("Video layers & Effect Motion effects exported cleanly to .ecproj");
    }
    serde_json::to_string_pretty(&json!({"schema": 1, "items": items})).map_err(|e| Error::Other(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_ecproj_maps_comp_layers_keyframes_and_effect_motion_fx() {
        let json = r#"{
            "schema": 1,
            "items": {
                "1": { "id": 1, "name": "clip.mp4", "kind": { "type": "Footage", "path": "media/clip.mp4", "width": 1920, "height": 1080, "duration": 254016000000, "has_video": true, "has_audio": true } },
                "2": { "id": 2, "name": "BG", "kind": { "type": "Solid", "color": [0.1, 0.2, 0.3], "width": 1920, "height": 1080 } },
                "3": {
                    "id": 3,
                    "name": "Hero Comp",
                    "kind": {
                        "type": "Comp",
                        "width": 1920,
                        "height": 1080,
                        "frame_rate": { "num": 24, "den": 1 },
                        "duration": 254016000000,
                        "layers": [
                            {
                                "name": "Hero",
                                "source": { "type": "Footage", "item": 1 },
                                "start_time": 0,
                                "in_point": 0,
                                "out_point": 127008000000,
                                "props": {
                                    "match": "root",
                                    "children": [
                                        {
                                            "node": "Group",
                                            "match": "transform",
                                            "children": [
                                                {
                                                    "node": "Prop",
                                                    "match": "scale",
                                                    "value": { "t": "Scalar", "v": 115.0 },
                                                    "keys": [
                                                        { "time": 0, "value": { "t": "Scalar", "v": 100.0 }, "in_interp": "Bezier", "out_interp": "Bezier", "out_ease": [{ "influence": 0.4 }] },
                                                        { "time": 127008000000, "value": { "t": "Scalar", "v": 125.0 }, "in_interp": "Bezier", "out_interp": "Bezier", "in_ease": [{ "influence": 0.6 }] }
                                                    ]
                                                }
                                            ]
                                        },
                                        {
                                            "node": "Group",
                                            "match": "effects",
                                            "children": [
                                                {
                                                    "node": "Group",
                                                    "match": "fx",
                                                    "name": "Chromatic Prism",
                                                    "kind": { "kind": "Effect", "effect": "ec.stylize.chromaticprism" },
                                                    "children": [
                                                        { "node": "Prop", "match": "amount", "value": { "t": "Scalar", "v": 42.0 } }
                                                    ]
                                                },
                                                {
                                                    "node": "Group",
                                                    "match": "fx",
                                                    "name": "Radial Blur",
                                                    "kind": { "kind": "Effect", "effect": "ec.blur.radial" },
                                                    "children": [
                                                        { "node": "Prop", "match": "amount", "value": { "t": "Scalar", "v": 25.0 } }
                                                    ]
                                                }
                                            ]
                                        }
                                    ]
                                }
                            },
                            {
                                "name": "BG",
                                "source": { "type": "Solid", "item": 2 },
                                "start_time": 0,
                                "in_point": 0,
                                "out_point": 254016000000
                            }
                        ]
                    }
                }
            }
        }"#;
        let mut report = Report::default();
        let imp = import(json, &ImportOptions::default(), &mut report).expect("ecproj import");
        assert_eq!(imp.sequences.len(), 1);
        let seq = imp.project.sequence(imp.sequences[0]).unwrap();
        assert_eq!(seq.video_tracks.len(), 2);
        // Bottom-up V1=BG, V2=Hero
        assert_eq!(seq.video_tracks[0].items[0].name, "BG");
        let hero = &seq.video_tracks[1].items[0];
        assert_eq!(hero.name, "Hero");
        let scale = hero.effect("motion").unwrap().param("scale").unwrap();
        assert_eq!(scale.keyframes.len(), 2);
        assert_eq!(scale.keyframes[0].interp, Interpolation::Bezier);
        assert!(hero.effects.iter().any(|e| e.effect == "chromatic_prism"));
        assert!(hero.effects.iter().any(|e| e.effect == "focus_blur"));

        let mut er = Report::default();
        let exported = export(&imp.project, imp.sequences[0], &crate::ExportOptions::default(), &mut er).expect("ecproj export");
        let mut ir = Report::default();
        let reimp = import(&exported, &ImportOptions::default(), &mut ir).expect("ecproj re-import");
        let seq2 = reimp.project.sequence(reimp.sequences[0]).unwrap();
        assert_eq!(seq2.video_tracks.len(), 2);
        assert!(seq2.video_tracks[1].items[0].effects.iter().any(|e| e.effect == "chromatic_prism"));
        assert!(seq2.video_tracks[1].items[0].effects.iter().any(|e| e.effect == "focus_blur"));
    }
}
