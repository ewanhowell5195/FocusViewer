use super::builder::{Builder, Edge, Look, Part, Shape, Shift, Track, colored, extend, moved, placed, plain, sheared, shift_uv, surface, z_up};
use super::mesh::{Corners, Layer, Links, strongest, triangulate};
use super::{Archive, archive, names, unpack};
use crate::disk;
use crate::geometry::{pack_normal, quantize};
use crate::gltf::{File, Material, Node, TextureInfo};
use crate::image::Feed;
use anyhow::{Context, Result, anyhow};
use glam::{Mat4, Quat, Vec3};
use openusd::ar::{Asset, ResolvedPath, Resolver};
use openusd::usd::{Attribute, Prim, PrimPredicate, Stage, TimeCode};
use openusd::{sdf, tf, vt};
use serde_json::json;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::rc::Rc;

const HOME: &str = "/@/";
const DEEPEST: usize = 256;
const MOST_COPIES: usize = 50_000;
const AROUND: usize = 48;

type Made = Option<(usize, Vec<String>)>;

enum Store {
    Package(RefCell<Archive>, Vec<String>),
    Alone(String, disk::Input),
}

struct Files {
    folder: Option<PathBuf>,
    store: Store,
}

#[derive(Clone)]
struct Shelf(Rc<Files>);

fn tidy(path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    if path.starts_with('/') || path.contains(':') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/').filter(|part| !part.is_empty() && *part != ".") {
        if part == ".." && parts.last().is_some_and(|last| *last != "..") {
            parts.pop();
        } else {
            parts.push(part);
        }
    }
    Some(parts.join("/"))
}

impl Files {
    fn has(&self, name: &str) -> bool {
        match &self.store {
            Store::Package(_, names) => names.iter().any(|known| known.eq_ignore_ascii_case(name)),
            Store::Alone(main, _) => main.eq_ignore_ascii_case(name),
        }
    }

    fn packed(&self, name: &str) -> Option<Result<Vec<u8>>> {
        self.has(name).then(|| match &self.store {
            Store::Package(archive, _) => unpack(&mut archive.borrow_mut(), name),
            Store::Alone(_, input) => Ok(input.part(0, input.len())?.into_owned()),
        })
    }

    fn on_disk(&self, name: &str) -> Option<PathBuf> {
        Some(self.folder.as_ref()?.join(name)).filter(|path| path.is_file())
    }
}

impl Resolver for Shelf {
    fn create_identifier(&self, asset_path: &str, anchor: Option<&ResolvedPath>) -> String {
        if asset_path.starts_with(HOME) {
            return asset_path.to_string();
        }
        let anchor = anchor.map(|anchor| anchor.to_string().replace('\\', "/")).unwrap_or_default();
        let beside = anchor.strip_prefix(HOME).and_then(|anchor| anchor.rsplit_once('/')).map_or(String::new(), |(folder, _)| format!("{folder}/"));
        if asset_path.starts_with(['/', '\\']) {
            return asset_path.to_string();
        }
        tidy(&format!("{beside}{asset_path}")).map_or_else(|| asset_path.to_string(), |path| format!("{HOME}{path}"))
    }

    fn resolve(&self, asset_path: &str) -> Option<ResolvedPath> {
        let name = asset_path.strip_prefix(HOME)?;
        (self.0.has(name) || self.0.on_disk(name).is_some()).then(|| ResolvedPath::new(asset_path))
    }

    fn resolve_for_new_asset(&self, _: &str) -> Option<ResolvedPath> {
        None
    }

    fn open_asset(&self, resolved_path: &ResolvedPath) -> io::Result<Box<dyn Asset>> {
        let path = resolved_path.to_string().replace('\\', "/");
        let name = path.strip_prefix(HOME).ok_or(io::ErrorKind::NotFound)?;
        let bytes = match self.0.packed(name) {
            Some(bytes) => bytes.map_err(io::Error::other)?,
            None => disk::read(self.0.on_disk(name).ok_or(io::ErrorKind::NotFound)?)?,
        };
        Ok(Box::new(Cursor::new(bytes)))
    }
}

fn numbers(value: vt::Value) -> Vec<f32> {
    use vt::Value::*;
    fn all<T: bytemuck::NoUninit, S: bytemuck::AnyBitPattern + bytemuck::NoUninit>(rows: &[T], to: fn(S) -> f32) -> Vec<f32> {
        bytemuck::cast_slice::<T, S>(rows).iter().map(|value| to(*value)).collect()
    }
    let double = |value: f64| value as f32;
    let same = |value: f32| value;
    match value {
        Float(v) => vec![v],
        Double(v) => vec![v as f32],
        Half(v) => vec![v.to_f32()],
        Int(v) => vec![v as f32],
        FloatVec(v) => v,
        DoubleVec(v) => all(&v, double),
        HalfVec(v) => v.into_iter().map(|value| value.to_f32()).collect(),
        Vec2f(v) => all(&[v], same),
        Vec3f(v) => all(&[v], same),
        Vec4f(v) => all(&[v], same),
        Vec2d(v) => all(&[v], double),
        Vec3d(v) => all(&[v], double),
        Vec4d(v) => all(&[v], double),
        Vec2h(v) => all(&[v], half_to_float),
        Vec3h(v) => all(&[v], half_to_float),
        Vec4h(v) => all(&[v], half_to_float),
        Vec2fVec(v) => bytemuck::cast_vec(v),
        Vec3fVec(v) => bytemuck::cast_vec(v),
        Vec4fVec(v) => bytemuck::cast_vec(v),
        Vec2dVec(v) => all(&v, double),
        Vec3dVec(v) => all(&v, double),
        Vec4dVec(v) => all(&v, double),
        Vec2hVec(v) => all(&v, half_to_float),
        Vec3hVec(v) => all(&v, half_to_float),
        Vec4hVec(v) => all(&v, half_to_float),
        Matrix4d(v) => all(&v.0, double),
        Matrix4dVec(v) => v.iter().flat_map(|matrix| matrix.0.map(|value| value as f32)).collect(),
        Quatf(v) => vec![v.x, v.y, v.z, v.w],
        Quatd(v) => [v.x, v.y, v.z, v.w].map(double).to_vec(),
        Quath(v) => [v.x, v.y, v.z, v.w].map(|value| value.to_f32()).to_vec(),
        QuatfVec(v) => v.iter().flat_map(|v| [v.x, v.y, v.z, v.w]).collect(),
        QuatdVec(v) => v.iter().flat_map(|v| [v.x, v.y, v.z, v.w].map(double)).collect(),
        QuathVec(v) => v.iter().flat_map(|v| [v.x, v.y, v.z, v.w].map(|value| value.to_f32())).collect(),
        _ => Vec::new(),
    }
}

fn half_to_float(bits: u16) -> f32 {
    let (sign, exponent, fraction) = ((bits >> 15) as u32, (bits >> 10 & 31) as i32, (bits & 1023) as f32);
    let size = match exponent {
        0 => fraction * 2f32.powi(-24),
        31 => f32::INFINITY,
        _ => (1.0 + fraction / 1024.0) * 2f32.powi(exponent - 15),
    };
    if sign == 1 { -size } else { size }
}

fn rows<const N: usize>(numbers: Vec<f32>) -> Vec<[f32; N]> {
    bytemuck::try_cast_vec(numbers).unwrap_or_else(|(_, numbers)| numbers.as_chunks::<N>().0.to_vec())
}

fn words(value: vt::Value) -> Vec<String> {
    match value {
        vt::Value::Token(word) => vec![word.to_string()],
        vt::Value::String(word) => vec![word],
        vt::Value::TokenVec(words) => words.iter().map(ToString::to_string).collect(),
        vt::Value::StringVec(words) => words,
        _ => Vec::new(),
    }
}

fn times(attribute: &Attribute) -> Vec<f64> {
    attribute.time_sample_times().unwrap_or_default()
}

fn value_at(attribute: &Attribute, time: Option<f64>) -> Option<vt::Value> {
    attribute.get_at::<vt::Value>(time.map(TimeCode::from)).ok().flatten()
}

fn value(attribute: &Attribute) -> Option<vt::Value> {
    value_at(attribute, None).or_else(|| value_at(attribute, Some(*times(attribute).first()?)))
}

fn word(prim: &Prim, name: &str) -> Option<String> {
    words(value(&prim.attribute(name))?).into_iter().next()
}

fn number(prim: &Prim, name: &str) -> Option<f32> {
    numbers(value(&prim.attribute(name))?).first().copied()
}

fn kind(prim: &Prim) -> String {
    prim.type_name().ok().flatten().map(|name| name.to_string()).unwrap_or_default()
}

fn target(prim: &Prim, name: &str) -> Option<String> {
    prim.relationship(name).forwarded_targets().ok()?.first().map(|path| path.as_str().to_string())
}

fn bound(prim: &Prim) -> Option<String> {
    target(prim, "material:binding:preview").or_else(|| target(prim, "material:binding"))
}

fn connection(attribute: &Attribute) -> Option<sdf::Path> {
    attribute.connections().ok()?.first().cloned()
}

fn output(path: &sdf::Path) -> &str {
    path.as_str().rsplit('.').next().unwrap_or_default()
}

fn children(prim: &Prim) -> Vec<Prim> {
    prim.filtered_children(PrimPredicate::DEFAULT_PROXIES).unwrap_or_default()
}

fn step(op: &str, v: &[f32]) -> Mat4 {
    let get = |i: usize| v.get(i).copied().unwrap_or(0.0);
    let turn = |axis: usize| Mat4::from_axis_angle(Vec3::AXES[axis], (if v.len() > 1 { get(axis) } else { get(0) }).to_radians());
    let along = |axis: usize, rest: f32| Vec3::from(std::array::from_fn::<f32, 3, _>(|i| if i == axis { get(0) } else { rest }));
    match op {
        "transform" => <[f32; 16]>::try_from(v).map_or(Mat4::IDENTITY, |v| Mat4::from_cols_array(&v)),
        "translate" => Mat4::from_translation(Vec3::new(get(0), get(1), get(2))),
        "translateX" => Mat4::from_translation(along(0, 0.0)),
        "translateY" => Mat4::from_translation(along(1, 0.0)),
        "translateZ" => Mat4::from_translation(along(2, 0.0)),
        "scale" => Mat4::from_scale(Vec3::new(get(0), get(1), get(2))),
        "scaleX" => Mat4::from_scale(along(0, 1.0)),
        "scaleY" => Mat4::from_scale(along(1, 1.0)),
        "scaleZ" => Mat4::from_scale(along(2, 1.0)),
        "orient" if v.len() == 4 => Mat4::from_quat(Quat::from_slice(v).normalize()),
        _ => op.strip_prefix("rotate").unwrap_or_default().chars().filter_map(|axis| "XYZ".find(axis)).fold(Mat4::IDENTITY, |all, axis| turn(axis) * all),
    }
}

struct Moves {
    steps: Vec<(String, Attribute, bool)>,
    resets: bool,
}

impl Moves {
    fn read(prim: &Prim) -> Self {
        let order = value(&prim.attribute("xformOpOrder")).map(words).unwrap_or_default();
        let resets = order.iter().rposition(|op| op == "!resetXformStack!");
        let steps = order[resets.map_or(0, |at| at + 1)..]
            .iter()
            .map(|op| {
                let (name, undo) = op.strip_prefix("!invert!").map_or((op.as_str(), false), |name| (name, true));
                (name.split(':').nth(1).unwrap_or_default().to_string(), prim.attribute(name), undo)
            })
            .collect();
        Self { steps, resets: resets.is_some() }
    }

    fn matrix(&self, time: Option<f64>) -> Mat4 {
        self.steps.iter().fold(Mat4::IDENTITY, |all, (op, attribute, undo)| {
            let found = if time.is_some() { value_at(attribute, time) } else { value(attribute) };
            let matrix = found.map_or(Mat4::IDENTITY, |value| step(op, &numbers(value)));
            all * if *undo { matrix.inverse() } else { matrix }
        })
    }

    fn times(&self) -> Vec<f64> {
        let mut all: Vec<f64> = self.steps.iter().flat_map(|(_, attribute, _)| times(attribute)).collect();
        all.sort_by(f64::total_cmp);
        all.dedup();
        if all.len() > 1 && self.steps.iter().any(|(op, attribute, _)| op.starts_with("rotate") && times(attribute).len() > 1) {
            let (first, last) = (all[0], all[all.len() - 1]);
            all.extend((1..((last - first).min(10_000.0)) as usize).map(|frame| first + frame as f64));
            all.sort_by(f64::total_cmp);
            all.dedup();
        }
        all
    }
}

#[derive(Clone, Default)]
struct Inherited {
    material: Option<String>,
    skeleton: Option<String>,
    animation: Option<String>,
}

struct Skeleton {
    joints: Vec<usize>,
    names: Vec<String>,
    bind: Vec<Mat4>,
}

struct Worn {
    parent: usize,
    mesh: usize,
    skeleton: Option<String>,
    animation: Option<String>,
    names: Vec<String>,
    shapes: Vec<String>,
    fit: Mat4,
    skinned: bool,
}

#[derive(Clone)]
struct Paint {
    material: usize,
    uv: Option<String>,
    textured: bool,
}

enum Input {
    Number(Vec<f32>),
    Texture { image: usize, info: TextureInfo, channel: String, scale: [f32; 4], uv: Option<String> },
}

struct Primvar {
    values: Vec<f32>,
    width: usize,
    spread: String,
    indices: Vec<i32>,
}

impl Primvar {
    fn straight(&self, points: usize) -> bool {
        self.indices.is_empty() && !["faceVarying", "uniform", "constant"].contains(&self.spread.as_str()) && self.values.len() / self.width == points
    }

    fn slot(&self, face: usize, corner: usize, vertex: usize) -> usize {
        let slot = match self.spread.as_str() {
            "faceVarying" => corner,
            "uniform" => face,
            "constant" => 0,
            _ => vertex,
        };
        if self.indices.is_empty() { slot } else { self.indices.get(slot).copied().unwrap_or(0).max(0) as usize }
    }

    fn at<const N: usize>(&self, face: usize, corner: usize, vertex: usize) -> [f32; N] {
        let slot = self.slot(face, corner, vertex);
        std::array::from_fn(|i| if i < self.width { self.values.get(slot * self.width + i).copied().unwrap_or(0.0) } else { 1.0 })
    }
}

fn layer<T: Copy>(list: Cow<[T]>, links: Vec<u32>, rest: T) -> Layer<T> {
    if links.is_empty() { Layer::Points(list) } else { Layer::Linked { list, links: Links::Own(links), rest } }
}

fn primvar(prim: &Prim, name: &str, width: usize, spread: &str) -> Option<Primvar> {
    let attribute = prim.attribute(name);
    let values = numbers(value(&attribute)?);
    let authored = attribute.metadata::<tf::Token>("interpolation").ok().flatten().map(|spread| spread.to_string());
    let indices = value(&prim.attribute(format!("{name}:indices").as_str())).map(whole).unwrap_or_default();
    (values.len() >= width).then(|| Primvar { values, width, spread: authored.unwrap_or_else(|| spread.into()), indices })
}

fn whole(value: vt::Value) -> Vec<i32> {
    match value {
        vt::Value::IntVec(values) => values,
        vt::Value::UintVec(values) => values.into_iter().map(|value| value as i32).collect(),
        vt::Value::Int(value) => vec![value],
        _ => Vec::new(),
    }
}

struct Import {
    stage: Stage,
    files: Rc<Files>,
    builder: Builder,
    images: HashMap<String, usize>,
    paints: HashMap<String, Paint>,
    meshes: HashMap<(String, Option<String>), Made>,
    skeletons: HashMap<String, Skeleton>,
    worn: Vec<Worn>,
    tracks: Vec<Track>,
    bare: HashMap<(bool, bool), usize>,
    start: f64,
    rate: f64,
    copies: usize,
}

impl Import {
    fn prim(&self, path: &str) -> Option<Prim> {
        self.stage.prim(path).ok().filter(|prim| prim.is_valid().unwrap_or(false))
    }

    fn image(&mut self, path: &sdf::AssetPath) -> usize {
        let authored = path.asset_path().replace("<UDIM>", "1001");
        let known = path.resolved_path().map(|path| path.replace('\\', "/").replace("<UDIM>", "1001"));
        let key = known.clone().unwrap_or_else(|| authored.clone());
        if let Some(image) = self.images.get(&key) {
            return *image;
        }
        let name = known.as_deref().and_then(|path| path.strip_prefix(HOME)).map(str::to_string).or_else(|| tidy(&authored));
        let packed = name.as_ref().and_then(|name| self.files.packed(name)?.ok());
        let image = match packed {
            Some(bytes) => self.builder.embedded(bytes),
            None => self.builder.file(&[name.as_deref().unwrap_or_default(), &authored]),
        };
        self.images.insert(key, image);
        image
    }

    fn input(&mut self, prim: &Prim, name: &str, depth: usize) -> Option<Input> {
        let attribute = prim.attribute(name);
        if let Some(source) = connection(&attribute).filter(|_| depth < 12) {
            let from = self.prim(source.prim_path().as_str())?;
            let property = output(&source);
            if kind(&from) != "Shader" {
                return self.input(&from, property, depth + 1);
            }
            if word(&from, "info:id").as_deref() == Some("UsdUVTexture") {
                return self.sampled(&from, property.trim_start_matches("outputs:"));
            }
            return None;
        }
        value(&attribute).map(numbers).filter(|numbers| !numbers.is_empty()).map(Input::Number)
    }

    fn sampled(&mut self, shader: &Prim, channel: &str) -> Option<Input> {
        let path = self.follow(shader, "inputs:file", 0).and_then(|value| if let vt::Value::AssetPath(path) = value { Some(path) } else { None })?;
        let image = self.image(&path);
        let wrap = |name: &str| match word(shader, name).as_deref() {
            Some("mirror") => Edge::Mirror,
            Some("clamp" | "black") => Edge::Clamp,
            _ => Edge::Repeat,
        };
        let mut info = self.builder.texture(image, Look { nearest: false, wrap: [wrap("inputs:wrapS"), wrap("inputs:wrapT")] });
        let mut uv = None;
        let mut next = connection(&shader.attribute("inputs:st"));
        for _ in 0..12 {
            let Some(path) = next.take() else { break };
            let Some(from) = self.prim(path.prim_path().as_str()) else { break };
            match word(&from, "info:id").as_deref() {
                Some("UsdTransform2d") => {
                    let pair = |name: &str, rest: f32| value(&from.attribute(name)).map(numbers).filter(|v| v.len() == 2).map_or([rest; 2], |v| [v[0], v[1]]);
                    let (scale, shift) = (pair("inputs:scale", 1.0), pair("inputs:translation", 0.0));
                    let (sin, cos) = number(&from, "inputs:rotation").unwrap_or(0.0).to_radians().sin_cos();
                    shift_uv(&mut info, [[scale[0] * cos, -scale[1] * sin, shift[0]], [scale[0] * sin, scale[1] * cos, shift[1]]]);
                    next = connection(&from.attribute("inputs:in"));
                }
                Some(id) if id.starts_with("UsdPrimvarReader") => uv = self.follow(&from, "inputs:varname", 0).and_then(|value| words(value).into_iter().next()),
                _ => next = connection(&from.attribute(output(&path))),
            }
        }
        let scale = value(&shader.attribute("inputs:scale")).map(numbers).and_then(|scale| scale.try_into().ok()).unwrap_or([1.0; 4]);
        Some(Input::Texture { image, info, channel: channel.to_string(), scale, uv })
    }

    fn follow(&self, prim: &Prim, name: &str, depth: usize) -> Option<vt::Value> {
        let attribute = prim.attribute(name);
        match connection(&attribute) {
            Some(source) if depth < 12 => self.follow(&self.prim(source.prim_path().as_str())?, output(&source), depth + 1),
            _ => value(&attribute),
        }
    }

    fn surface(&self, material: &Prim) -> Option<Prim> {
        let mut at = (material.clone(), "outputs:surface".to_string());
        for _ in 0..12 {
            let source = connection(&at.0.attribute(at.1.as_str()))?;
            let prim = self.prim(source.prim_path().as_str())?;
            if kind(&prim) == "Shader" {
                return (word(&prim, "info:id").as_deref() == Some("UsdPreviewSurface")).then_some(prim);
            }
            at = (prim, output(&source).to_string());
        }
        None
    }

    fn paint(&mut self, path: &str) -> Option<Paint> {
        if let Some(known) = self.paints.get(path) {
            return Some(known.clone());
        }
        let shader = self.prim(path).and_then(|material| self.surface(&material))?;
        let (mut material, uv, textured) = self.shade(&shader);
        material.name = path.rsplit('/').next().map(str::to_string);
        let paint = Paint { material: self.builder.material(material), uv, textured };
        self.paints.insert(path.to_string(), paint.clone());
        Some(paint)
    }

    fn shade(&mut self, shader: &Prim) -> (Material, Option<String>, bool) {
        let mut reader = None;
        let mut read = |import: &mut Self, name: &str| {
            let input = import.input(shader, name, 0);
            if let Some(Input::Texture { uv: Some(uv), .. }) = &input {
                reader.get_or_insert_with(|| uv.clone());
            }
            input
        };
        let base = read(self, "inputs:diffuseColor");
        let opacity = read(self, "inputs:opacity");
        let [shading, rough, metal] = ["inputs:occlusion", "inputs:roughness", "inputs:metallic"].map(|name| read(self, name));
        let emissive = read(self, "inputs:emissiveColor");
        let normal = read(self, "inputs:normal");
        let single = |input: &Option<Input>, rest: f32| if let Some(Input::Number(value)) = input { value[0] } else { rest };
        let triple = |input: &Option<Input>, rest: f32| match input {
            Some(Input::Number(value)) if value.len() >= 3 => [value[0], value[1], value[2]],
            Some(Input::Texture { scale, .. }) => [scale[0], scale[1], scale[2]],
            _ => [rest; 3],
        };
        let index = |channel: &str| match channel {
            "g" => 1,
            "b" => 2,
            "a" => 3,
            _ => 0,
        };
        let is_texture = |input: &Option<Input>| matches!(input, Some(Input::Texture { .. }));
        let cutoff = number(shader, "inputs:opacityThreshold").unwrap_or(0.0);

        let mut material = surface(triple(&base, 0.18), single(&opacity, 1.0), if is_texture(&metal) { 1.0 } else { single(&metal, 0.0) }, if is_texture(&rough) { 1.0 } else { single(&rough, 0.5) });
        material.emissive_factor = triple(&emissive, 0.0);
        if cutoff > 0.0 {
            material.alpha_mode = Some("MASK".into());
            material.alpha_cutoff = cutoff;
        }
        let coat = number(shader, "inputs:clearcoat").unwrap_or(0.0);
        if coat > 0.0 {
            extend(&mut material, "KHR_materials_clearcoat", json!({ "clearcoatFactor": coat, "clearcoatRoughnessFactor": number(shader, "inputs:clearcoatRoughness").unwrap_or(0.01) }));
        }
        if let Some(ior) = number(shader, "inputs:ior") {
            extend(&mut material, "KHR_materials_ior", json!({ "ior": ior }));
        }

        let clear = if let Some(Input::Texture { image, channel, info, .. }) = &opacity { Some((*image, index(channel), info.clone())) } else { None };
        if clear.is_some() && cutoff <= 0.0 {
            material.alpha_mode = Some("BLEND".into());
        }
        let covered = match (&base, clear) {
            (Some(Input::Texture { image, info, .. }), Some((mask, channel, _))) if (mask != *image || channel != 3) && !self.builder.is_missing(*image) => {
                Some((self.builder.with_alpha(*image, Feed::From { image: mask, channel, invert: false }), info.clone()))
            }
            (Some(Input::Texture { info, .. }), _) => {
                material.pbr_metallic_roughness.base_color_texture = Some(info.clone());
                None
            }
            (_, Some((mask, channel, info))) => Some((self.builder.mix([Feed::Value(255), Feed::Value(255), Feed::Value(255), Feed::From { image: mask, channel, invert: false }]), info)),
            _ => None,
        };
        if let Some((image, info)) = covered {
            material.pbr_metallic_roughness.base_color_texture = Some(self.builder.again(image, &info));
        }

        let slots = [&shading, &rough, &metal].map(|input| if let Some(Input::Texture { image, channel, info, .. }) = input { Some((*image, index(channel), info.clone())) } else { None });
        if let Some((first, _, info)) = slots.iter().flatten().next().cloned() {
            let packed = slots.iter().enumerate().all(|(slot, input)| input.as_ref().is_none_or(|(image, channel, _)| *image == first && *channel == slot));
            let info = if packed {
                info
            } else {
                let [a, b, c] = [0, 1, 2].map(|slot| slots[slot].as_ref().map_or(Feed::Value(255), |(image, channel, _)| Feed::From { image: *image, channel: *channel, invert: false }));
                let image = self.builder.mix([a, b, c, Feed::Value(255)]);
                self.builder.again(image, &info)
            };
            if slots[0].is_some() {
                material.occlusion_texture = Some(info.clone());
            }
            if slots[1].is_some() || slots[2].is_some() {
                material.pbr_metallic_roughness.metallic_roughness_texture = Some(info);
            }
        }
        if let Some(Input::Texture { info, .. }) = &normal {
            material.normal_texture = Some(info.clone());
        }
        if let Some(Input::Texture { info, .. }) = &emissive {
            material.emissive_texture = Some(info.clone());
        }
        let textured = is_texture(&base);
        (material, reader, textured)
    }

    fn bare(&mut self, painted: bool, clear: bool) -> Paint {
        let material = *self.bare.entry((painted, clear)).or_insert_with(|| {
            let mut material = if painted { colored() } else { plain() };
            if clear {
                material.alpha_mode = Some("BLEND".into());
            }
            self.builder.material(material)
        });
        Paint { material, uv: None, textured: false }
    }

    fn mesh(&mut self, prim: &Prim, material: &Option<String>) -> Made {
        let points: Vec<[f32; 3]> = rows(numbers(value(&prim.attribute("points"))?));
        let counts = whole(value(&prim.attribute("faceVertexCounts"))?);
        let vertices = whole(value(&prim.attribute("faceVertexIndices"))?);
        let flipped = word(prim, "orientation").as_deref() == Some("leftHanded");
        let holes = value(&prim.attribute("holeIndices")).map(whole).unwrap_or_default();

        let mut groups: Vec<(Option<String>, Vec<u32>)> = Vec::new();
        let mut owner = Vec::new();
        for subset in children(prim).iter().filter(|child| kind(child) == "GeomSubset" && word(child, "familyName").is_none_or(|family| family == "materialBind")) {
            let faces: Vec<usize> = value(&subset.attribute("indices")).map(whole).unwrap_or_default().into_iter().filter_map(|face| usize::try_from(face).ok()).collect();
            owner.resize(counts.len(), 0);
            groups.push((bound(subset).or_else(|| material.clone()), Vec::new()));
            for face in faces {
                if let Some(slot) = owner.get_mut(face) {
                    *slot = groups.len();
                }
            }
        }
        groups.insert(0, (material.clone(), Vec::new()));
        owner.iter().enumerate().for_each(|(face, group)| groups[*group].1.push(face as u32));
        if owner.is_empty() {
            groups[0].1.extend(0..counts.len() as u32);
        }
        let starts: Vec<u32> = counts.iter().scan(0u32, |at, count| Some(std::mem::replace(at, at.saturating_add((*count).max(0) as u32)))).collect();

        let normals = primvar(prim, "primvars:normals", 3, "vertex").or_else(|| primvar(prim, "normals", 3, "vertex"));
        let tints = primvar(prim, "primvars:displayColor", 3, "constant").filter(|tints| tints.values.len() >= 3);
        let clears = primvar(prim, "primvars:displayOpacity", 1, "constant");
        let names = prim.authored_property_names().unwrap_or_default();
        let spare_uv = names.iter().map(|name| name.to_string()).find(|name| name.starts_with("primvars:") && !name.ends_with(":indices") && matches!(prim.attribute(name.as_str()).get::<vt::Value>(), Ok(Some(vt::Value::Vec2fVec(_)))));

        let wide = primvar(prim, "primvars:skel:jointIndices", 1, "vertex").map(|joints| joints.spread).unwrap_or_default();
        let joints = value(&prim.attribute("primvars:skel:jointIndices")).map(whole).unwrap_or_default();
        let weights = value(&prim.attribute("primvars:skel:jointWeights")).map(numbers).unwrap_or_default();
        let rigid = wide == "constant" || prim.attribute("primvars:skel:jointIndices").metadata::<tf::Token>("interpolation").ok().flatten().is_some_and(|spread| spread == "constant");
        let width = if joints.is_empty() { 0 } else if rigid { joints.len() } else { joints.len() / points.len().max(1) };
        let bind = |vertex: usize| -> ([u16; 4], [f32; 4]) {
            let start = if rigid { 0 } else { vertex * width };
            strongest((start..start + width).filter_map(|i| Some((u16::try_from(*joints.get(i)?).ok()?, *weights.get(i)?))).collect(), 0)
        };

        let shape_names = value(&prim.attribute("skel:blendShapes")).map(words).unwrap_or_default();
        let targets = prim.relationship("skel:blendShapeTargets").targets().unwrap_or_default();
        let shapes: Vec<Vec<[f32; 3]>> = targets
            .iter()
            .take(shape_names.len())
            .map(|path| {
                let mut out = vec![[0.0; 3]; points.len()];
                let Some(shape) = self.prim(path.as_str()) else { return out };
                let offsets: Vec<[f32; 3]> = value(&shape.attribute("offsets")).map(numbers).map(rows).unwrap_or_default();
                let at = value(&shape.attribute("pointIndices")).map(whole).unwrap_or_default();
                for (i, offset) in offsets.into_iter().enumerate() {
                    let vertex = if at.is_empty() { i } else { at.get(i).copied().unwrap_or(-1) as usize };
                    if let Some(slot) = out.get_mut(vertex) {
                        *slot = offset;
                    }
                }
                out
            })
            .collect();

        let normal_linked = normals.as_ref().is_some_and(|normals| !normals.straight(points.len()));
        let mut made = Vec::new();
        for (material, faces) in groups {
            let paint = material.as_deref().and_then(|path| self.paint(path));
            let painted = paint.is_none() && tints.is_some();
            let clear = painted && clears.as_ref().is_some_and(|clears| clears.values.iter().any(|value| *value < 1.0));
            let paint = paint.unwrap_or_else(|| self.bare(painted, clear));
            let named = paint.uv.as_ref().map(|name| format!("primvars:{name}")).filter(|name| names.iter().any(|known| *known == name.as_str()));
            let uv_name = named.or_else(|| names.iter().any(|name| *name == "primvars:st").then(|| "primvars:st".to_string())).or_else(|| spare_uv.clone());
            let uvs = uv_name.and_then(|name| primvar(prim, &name, 2, "vertex"));
            let mut corners = Corners::default();
            let uv_linked = uvs.as_ref().is_some_and(|uvs| !uvs.straight(points.len()));
            let (mut normal_links, mut uv_links, mut colors) = (Vec::new(), Vec::new(), Vec::new());
            for face in faces.into_iter().map(|face| face as usize) {
                let (start, count) = (starts[face] as usize, counts[face].max(0) as usize);
                let Some(ring) = vertices.get(start..start + count).filter(|ring| ring.iter().all(|vertex| (*vertex as usize) < points.len())) else { continue };
                if holes.contains(&(face as i32)) {
                    continue;
                }
                let outline: Vec<Vec3> = ring.iter().map(|vertex| Vec3::from(points[*vertex as usize])).collect();
                triangulate(&outline, |mut triangle| {
                    if flipped {
                        triangle.swap(1, 2);
                    }
                    for corner in triangle {
                        let vertex = ring[corner] as usize;
                        corners.vertex.push(vertex as u32);
                        if let Some(normals) = normals.as_ref().filter(|_| normal_linked) {
                            normal_links.push(normals.slot(face, start + corner, vertex) as u32);
                        }
                        if let Some(uvs) = uvs.as_ref().filter(|_| uv_linked) {
                            uv_links.push(uvs.slot(face, start + corner, vertex) as u32);
                        }
                        if let Some(tints) = tints.as_ref().filter(|_| painted) {
                            let [r, g, b] = tints.at(face, start + corner, vertex);
                            let [a] = clears.as_ref().map_or([1.0], |clears| clears.at(face, start + corner, vertex));
                            colors.push([r, g, b, a].map(quantize));
                        }
                    }
                });
            }
            corners.colors = Layer::Corners(colors);
            made.push((paint.material, corners, normal_links, uvs, uv_links));
        }
        drop((vertices, counts, starts, owner));
        let directions: Vec<u32> = normals.map(|normals| normals.values.as_chunks::<3>().0.iter().map(|normal| pack_normal(*normal)).collect()).unwrap_or_default();

        let mut parts = Vec::new();
        for (material, mut corners, normal_links, uvs, uv_links) in made {
            if !directions.is_empty() {
                corners.normals = layer(directions.as_slice().into(), normal_links, 0);
            }
            if let Some(uvs) = uvs {
                let list = uvs.values.as_chunks::<2>().0.iter().map(|[u, v]| [*u, 1.0 - v]).collect();
                corners.uvs = layer(list, uv_links, [0.0, 1.0]);
            }
            let (mut part, from) = corners.part(&points, material);
            part.targets = shapes.iter().map(|shape| Shift { positions: from.iter().map(|vertex| shape[*vertex as usize]).collect(), normals: Vec::new() }).collect();
            if width > 0 {
                (part.joints, part.weights) = from.iter().map(|vertex| bind(*vertex as usize)).unzip();
            }
            parts.push(part);
        }
        let shape_names = if shapes.is_empty() { Vec::new() } else { shape_names };
        Some((self.builder.mesh(parts)?, shape_names))
    }

    fn solid(&mut self, prim: &Prim, kind: &str, material: &Option<String>) -> Made {
        let get = |name: &str, rest: f32| number(prim, name).unwrap_or(rest);
        let axis = word(prim, "axis").unwrap_or_else(|| "Z".into());
        let mut points: Vec<[f32; 3]> = Vec::new();
        let mut rings: Vec<Vec<u32>> = Vec::new();
        let mut lathe = |profile: Vec<(f32, f32)>| {
            for (radius, height) in &profile {
                points.extend((0..AROUND).map(|i| (i as f32 * TAU / AROUND as f32).sin_cos()).map(|(sin, cos)| [cos * radius, sin * radius, *height]));
            }
            let around = AROUND as u32;
            for ring in 0..profile.len() as u32 - 1 {
                rings.extend((0..around).map(|i| [(ring, i), (ring, (i + 1) % around), (ring + 1, (i + 1) % around), (ring + 1, i)].map(|(ring, i)| ring * around + i).to_vec()));
            }
        };
        match kind {
            "Sphere" => {
                let radius = get("radius", 1.0);
                lathe((0..=24).map(|i| (i as f32 / 24.0 * PI).sin_cos()).map(|(sin, cos)| (sin * radius, -cos * radius)).collect());
            }
            "Cylinder" | "Cone" => {
                let (radius, half) = (get("radius", 1.0), get("height", 2.0) / 2.0);
                lathe(vec![(0.0, -half), (radius, -half), (if kind == "Cone" { 0.0 } else { radius }, half), (0.0, half)]);
            }
            "Capsule" => {
                let (radius, half) = (get("radius", 0.5), get("height", 1.0) / 2.0);
                lathe((0..=24).map(|i| (i as f32 / 24.0 * PI).sin_cos()).enumerate().flat_map(|(i, (sin, cos))| [-half, half].into_iter().enumerate().filter(move |(side, _)| i == 12 || (i > 12) == (*side == 1)).map(move |(_, middle)| (sin * radius, middle - cos * radius))).collect());
            }
            "Cube" => {
                let half = get("size", 2.0) / 2.0;
                points = (0..8).map(|i| [0, 1, 2].map(|axis| if i >> axis & 1 == 1 { half } else { -half })).collect();
                rings = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]].map(|ring| ring.to_vec()).to_vec();
            }
            _ => {
                let (wide, long) = (get("width", 2.0) / 2.0, get("length", 2.0) / 2.0);
                points = vec![[-wide, -long, 0.0], [wide, -long, 0.0], [wide, long, 0.0], [-wide, long, 0.0]];
                rings = vec![vec![0, 1, 2, 3]];
            }
        }
        match axis.as_str() {
            "X" => points.iter_mut().for_each(|[x, y, z]| (*x, *y, *z) = (*z, *x, *y)),
            "Y" => points.iter_mut().for_each(|[x, y, z]| (*x, *y, *z) = (*y, *z, *x)),
            _ => {}
        }
        let tint = primvar(prim, "primvars:displayColor", 3, "constant").map(|tints| tints.at::<3>(0, 0, 0));
        let paint = material.as_deref().and_then(|path| self.paint(path));
        let color = tint.filter(|_| paint.is_none());
        let paint = paint.unwrap_or_else(|| self.bare(color.is_some(), false));
        let vertex: Vec<u32> = rings.iter().flat_map(|ring| (1..ring.len() - 1).flat_map(move |i| [ring[0], ring[i], ring[i + 1]])).collect();
        let colors = color.map_or(Layer::None, |[r, g, b]| Layer::Faces(vec![[r, g, b, 1.0].map(quantize); vertex.len() / 3]));
        let (part, _) = Corners { vertex, colors, ..Default::default() }.part(&points, paint.material);
        Some((self.builder.mesh(vec![part])?, Vec::new()))
    }

    fn lines(&mut self, prim: &Prim, kind: &str, material: &Option<String>) -> Made {
        let positions: Vec<[f32; 3]> = rows(numbers(value(&prim.attribute("points"))?));
        let paint = material.as_deref().and_then(|path| self.paint(path)).filter(|paint| !paint.textured);
        let colors: Vec<[u16; 4]> = primvar(prim, "primvars:displayColor", 3, "constant").filter(|_| paint.is_none()).map(|tints| (0..positions.len()).map(|i| tints.at::<3>(0, i, i)).map(|[r, g, b]| [r, g, b, 1.0].map(quantize)).collect()).unwrap_or_default();
        let paint = paint.unwrap_or_else(|| self.bare(!colors.is_empty(), false));
        let mut part = Part { colors, material: Some(paint.material), shape: Shape::Points, ..Default::default() };
        if kind == "BasisCurves" {
            part.shape = Shape::Lines;
            let mut start = 0u32;
            for count in value(&prim.attribute("curveVertexCounts")).map(whole)? {
                let end = start.saturating_add(count.max(0) as u32).min(positions.len() as u32);
                part.indices.extend((start + 1..end).flat_map(|i| [i - 1, i]));
                start = end;
            }
        }
        part.positions = positions;
        Some((self.builder.mesh(vec![part])?, Vec::new()))
    }

    fn skeleton(&mut self, prim: &Prim, node: usize, animation: Option<String>) {
        let names = value(&prim.attribute("joints")).map(words).unwrap_or_default();
        let matrices = |name: &str| rows::<16>(value(&prim.attribute(name)).map(numbers).unwrap_or_default()).iter().map(Mat4::from_cols_array).collect::<Vec<_>>();
        let (bind, rest) = (matrices("bindTransforms"), matrices("restTransforms"));
        let at: HashMap<&str, usize> = names.iter().enumerate().map(|(index, name)| (name.as_str(), index)).collect();
        let parent = |name: &str| {
            let mut path = name;
            while let Some((above, _)) = path.rsplit_once('/') {
                if let Some(index) = at.get(above) {
                    return Some(*index);
                }
                path = above;
            }
            None
        };
        let mut joints: Vec<usize> = Vec::new();
        for (index, name) in names.iter().enumerate() {
            let above = parent(name).filter(|above| *above < index);
            let local = rest.get(index).copied().unwrap_or_else(|| {
                let own = bind.get(index).copied().unwrap_or(Mat4::IDENTITY);
                above.and_then(|above| bind.get(above)).map_or(own, |above| above.inverse() * own)
            });
            let (scale, rotation, translation) = local.to_scale_rotation_translation();
            joints.push(self.builder.node(above.map_or(node, |above| joints[above]), moved(translation, rotation, scale)));
        }
        if let Some(source) = target(prim, "skel:animationSource").or(animation).and_then(|path| self.prim(&path)) {
            let driven: Vec<Option<usize>> = value(&source.attribute("joints")).map(words).unwrap_or_default().iter().map(|name| at.get(name.as_str()).map(|index| joints[*index])).collect();
            for (name, path, width) in [("translations", "translation", 3), ("rotations", "rotation", 4), ("scales", "scale", 3)] {
                let attribute = source.attribute(name);
                let times = times(&attribute);
                if times.is_empty() {
                    let values = value(&attribute).map(numbers).unwrap_or_default();
                    for (node, row) in driven.iter().zip(values.chunks_exact(width)).filter_map(|(node, row)| Some(((*node)?, row))) {
                        let target = self.builder.node_mut(node);
                        match path {
                            "translation" => target.translation = row.try_into().ok(),
                            "rotation" => target.rotation = row.try_into().ok(),
                            _ => target.scale = row.try_into().ok(),
                        }
                    }
                    continue;
                }
                let frames: Vec<Vec<f32>> = times.iter().map(|time| value_at(&attribute, Some(*time)).map(numbers).unwrap_or_default()).collect();
                let seconds: Vec<f32> = times.iter().map(|time| self.seconds(*time)).collect();
                for (joint, node) in driven.iter().enumerate().filter_map(|(joint, node)| Some((joint, (*node)?))) {
                    let rows: Option<Vec<&[f32]>> = frames.iter().map(|frame| frame.get(joint * width..(joint + 1) * width)).collect();
                    if let Some(rows) = rows {
                        self.tracks.push(Track { node, path, step: false, times: seconds.clone(), values: rows.concat() });
                    }
                }
            }
        }
        self.skeletons.insert(prim.path().as_str().to_string(), Skeleton { joints, names, bind });
    }

    fn seconds(&self, time: f64) -> f32 {
        ((time - self.start) / self.rate) as f32
    }

    fn copies(&mut self, prim: &Prim, node: usize, from: &Inherited, depth: usize) {
        let prototypes: Vec<Prim> = prim.relationship("prototypes").forwarded_targets().unwrap_or_default().iter().filter_map(|path| self.prim(path.as_str())).collect();
        let picks = value(&prim.attribute("protoIndices")).map(whole).unwrap_or_default();
        let positions: Vec<[f32; 3]> = value(&prim.attribute("positions")).map(numbers).map(rows).unwrap_or_default();
        let turns: Vec<[f32; 4]> = value(&prim.attribute("orientations")).map(numbers).map(rows).unwrap_or_default();
        let scales: Vec<[f32; 3]> = value(&prim.attribute("scales")).map(numbers).map(rows).unwrap_or_default();
        for (index, pick) in picks.iter().enumerate() {
            self.copies += 1;
            if self.copies > MOST_COPIES {
                self.builder.problems.push(format!("Only the first {MOST_COPIES} copies are shown"));
                return;
            }
            let Some(prototype) = usize::try_from(*pick).ok().and_then(|pick| prototypes.get(pick)).cloned() else { continue };
            let place = moved(positions.get(index).copied().unwrap_or_default().into(), turns.get(index).map_or(Quat::IDENTITY, |turn| Quat::from_array(*turn).normalize()), scales.get(index).copied().unwrap_or([1.0; 3]).into());
            let at = self.builder.node(node, place);
            self.visit(&prototype, at, from, depth + 1);
        }
    }

    fn visit(&mut self, prim: &Prim, parent: usize, from: &Inherited, depth: usize) {
        if depth > DEEPEST || word(prim, "visibility").as_deref() == Some("invisible") || matches!(word(prim, "purpose").as_deref(), Some("proxy" | "guide")) {
            return;
        }
        let kind = kind(prim);
        if matches!(kind.as_str(), "Material" | "Shader" | "NodeGraph" | "GeomSubset" | "SkelAnimation" | "BlendShape" | "Camera") {
            return;
        }
        let inherited = Inherited {
            material: bound(prim).or_else(|| from.material.clone()),
            skeleton: target(prim, "skel:skeleton").or_else(|| from.skeleton.clone()),
            animation: target(prim, "skel:animationSource").or_else(|| from.animation.clone()),
        };
        let moves = Moves::read(prim);
        let matrix = moves.matrix(None);
        let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
        let times = moves.times();
        let place = if sheared(matrix) && times.len() < 2 { placed(matrix) } else { moved(translation, rotation, scale) };
        let node = self.builder.node(if moves.resets { 0 } else { parent }, place);
        if times.len() > 1 {
            let frames: Vec<(Vec3, Quat, Vec3)> = times.iter().map(|time| moves.matrix(Some(*time)).to_scale_rotation_translation()).collect();
            let seconds: Vec<f32> = times.iter().map(|time| self.seconds(*time)).collect();
            let mut add = |path, values: Vec<f32>| self.tracks.push(Track { node, path, step: false, times: seconds.clone(), values });
            add("translation", frames.iter().flat_map(|(.., translation)| translation.to_array()).collect());
            add("rotation", frames.iter().flat_map(|(_, rotation, _)| rotation.to_array()).collect());
            add("scale", frames.iter().flat_map(|(scale, ..)| scale.to_array()).collect());
        }
        let shape = matches!(kind.as_str(), "Mesh" | "Sphere" | "Cube" | "Cylinder" | "Cone" | "Capsule" | "Plane" | "Points" | "BasisCurves");
        if shape {
            let path = if prim.is_instance_proxy().unwrap_or(false) { prim.prim_in_prototype().ok().flatten().map(|prim| prim.path().as_str().to_string()) } else { None };
            let key = (path.unwrap_or_else(|| prim.path().as_str().to_string()), inherited.material.clone());
            let made = match self.meshes.get(&key) {
                Some(known) => known.clone(),
                None => {
                    let made = match kind.as_str() {
                        "Mesh" => self.mesh(prim, &inherited.material),
                        "Points" | "BasisCurves" => self.lines(prim, &kind, &inherited.material),
                        _ => self.solid(prim, &kind, &inherited.material),
                    };
                    self.meshes.insert(key, made.clone());
                    made
                }
            };
            if let Some((mesh, shapes)) = made {
                let skinned = prim.attribute("primvars:skel:jointIndices").has_value().unwrap_or(false);
                let fit = value(&prim.attribute("primvars:skel:geomBindTransform")).map(numbers).and_then(|values| values.try_into().ok()).map_or(Mat4::IDENTITY, |values: [f32; 16]| Mat4::from_cols_array(&values));
                let names = value(&prim.attribute("skel:joints")).map(words).unwrap_or_default();
                self.worn.push(Worn { parent: node, mesh, skeleton: inherited.skeleton.clone(), animation: inherited.animation.clone(), names, shapes, fit, skinned });
            }
        }
        match kind.as_str() {
            "Skeleton" => self.skeleton(prim, node, inherited.animation.clone()),
            "PointInstancer" => return self.copies(prim, node, &inherited, depth),
            _ => {}
        }
        for child in children(prim) {
            self.visit(&child, node, &inherited, depth + 1);
        }
    }

    fn dress(&mut self, worn: Worn) {
        let skin = worn.skeleton.as_ref().filter(|_| worn.skinned).and_then(|path| self.skeletons.get(path)).map(|skeleton| {
            let order: Vec<Option<usize>> = if worn.names.is_empty() { (0..skeleton.joints.len()).map(Some).collect() } else { worn.names.iter().map(|name| skeleton.names.iter().position(|known| known == name)).collect() };
            let joints: Vec<usize> = order.iter().map(|index| index.map_or(worn.parent, |index| skeleton.joints[index])).collect();
            let inverse: Vec<Mat4> = order.iter().map(|index| index.and_then(|index| skeleton.bind.get(index)).map_or(Mat4::IDENTITY, |bind| bind.inverse() * worn.fit)).collect();
            (joints, inverse)
        });
        let skin = skin.filter(|(joints, _)| !joints.is_empty()).map(|(joints, inverse)| self.builder.skin(joints, &inverse));
        let source = worn.skeleton.as_ref().and_then(|path| target(&self.prim(path)?, "skel:animationSource")).or(worn.animation).filter(|_| !worn.shapes.is_empty()).and_then(|path| self.prim(&path));
        let mut weights = vec![0.0; worn.shapes.len()];
        let mut moving = None;
        if let Some(source) = source {
            let names = value(&source.attribute("blendShapes")).map(words).unwrap_or_default();
            let order: Vec<Option<usize>> = worn.shapes.iter().map(|shape| names.iter().position(|name| name == shape)).collect();
            let attribute = source.attribute("blendShapeWeights");
            let pick = |values: Vec<f32>| order.iter().map(|index| index.and_then(|index| values.get(index)).copied().unwrap_or(0.0)).collect::<Vec<f32>>();
            weights = value(&attribute).map(numbers).map(&pick).unwrap_or(weights);
            let times = times(&attribute);
            if times.len() > 1 {
                let values = times.iter().flat_map(|time| pick(value_at(&attribute, Some(*time)).map(numbers).unwrap_or_default())).collect();
                moving = Some((times.iter().map(|time| self.seconds(*time)).collect(), values));
            }
        }
        let node = self.builder.node(worn.parent, Node { mesh: Some(worn.mesh), skin, weights, ..Default::default() });
        if let Some((times, values)) = moving {
            self.tracks.push(Track { node, path: "weights", step: false, times, values });
        }
    }
}

pub fn read(input: disk::Input, path: Option<&Path>) -> Result<File> {
    let folder = path.and_then(Path::parent);
    let packed = input.head(4)?.starts_with(b"PK\x03\x04");
    let mut main = format!("{}.usd", path.and_then(Path::file_stem).map_or("model".into(), |stem| stem.to_string_lossy().replace(['[', ']', ':'], "_")));
    let store = if packed {
        let archive = archive(input)?;
        let names: Vec<String> = names(&archive).into_iter().filter(|name| !name.is_empty() && !name.ends_with('/')).collect();
        main = names.iter().find(|name| [".usdc", ".usda", ".usd"].iter().any(|end| name.to_ascii_lowercase().ends_with(end))).context("the file has no model in it")?.clone();
        Store::Package(RefCell::new(archive), names)
    } else {
        Store::Alone(main.clone(), input)
    };
    let files = Rc::new(Files { folder: folder.map(Path::to_path_buf), store });
    let stage = Stage::builder().resolver(Shelf(files.clone())).open(&format!("{HOME}{main}")).map_err(|error| anyhow!("{error}"))?;
    let metadata = |name: &str| stage.stage_metadata(name).ok().flatten();
    let up = match metadata("upAxis").map(words).and_then(|words| words.into_iter().next()).as_deref() {
        Some("Z") => z_up(),
        Some("X") => Mat4::from_rotation_z(FRAC_PI_2),
        _ => Mat4::IDENTITY,
    };
    let unit = metadata("metersPerUnit").map(numbers).and_then(|values| values.first().copied()).filter(|unit| *unit > 0.0).unwrap_or(0.01);
    let builder = Builder::new(folder, up * Mat4::from_scale(Vec3::splat(unit)));
    let (start, rate) = (if stage.has_authored_time_code_range() { stage.start_time_code() } else { 0.0 }, stage.time_codes_per_second().max(1e-3));
    let root = stage.prim("/").map_err(|error| anyhow!("{error}"))?;
    let mut import = Import { stage, files, builder, images: HashMap::new(), paints: HashMap::new(), meshes: HashMap::new(), skeletons: HashMap::new(), worn: Vec::new(), tracks: Vec::new(), bare: HashMap::new(), start, rate, copies: 0 };
    for prim in children(&root) {
        import.visit(&prim, 0, &Inherited::default(), 0);
    }
    for worn in std::mem::take(&mut import.worn) {
        import.dress(worn);
    }
    for error in import.stage.composition_errors().iter().take(5) {
        import.builder.problems.push(format!("A part of the scene could not be read: {}", error.to_string().replace(HOME, "")));
    }
    let tracks = std::mem::take(&mut import.tracks);
    import.builder.clip(None, tracks);
    Ok(import.builder.finish())
}
