mod obj;

use super::builder::{Builder, Look, Part, extend, linear_color, surface};
use super::{facing, flag, floats, number, pack_root, triple};
use crate::gltf::{File, GuiLight};
use crate::image::{Pixels, decode, encode_png};
use crate::scene::FLIPBOOK;
use anyhow::{Result, bail, ensure};
use glam::{EulerRot, Mat3, Mat4, Quat, Vec2, Vec3};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::SystemTime;

const DEEPEST: usize = 64;
const ROUGHNESS: f32 = 0.85;
const PLAINS: (f32, f32) = (0.8, 0.4);
const HAND_GRASS: (f32, f32) = (0.5, 1.0);
const HAND_MAPS: [(&str, &str); 2] = [("foliage", "#48B518"), ("dry_foliage", "#5C3C32")];
const HAND_BLOCKS: [(&str, Option<&str>); 5] = [("sugar_cane", None), ("lily_pad", Some("#71C35C")), ("water", None), ("bubble_column", None), ("water_cauldron", None)];
const FACES: [&str; 6] = ["east", "west", "up", "down", "south", "north"];
const BLOCK_ROTATION: Vec3 = Vec3::new(30.0, 135.0, 0.0);
const BLOCK_SCALE: f32 = 0.625;
const SLOT: f32 = 8.0;

static COLORS: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("../../../data/minecraft/colors.json")).unwrap_or_default());
static STATE_LAYERS: LazyLock<Vec<Value>> = LazyLock::new(|| [include_str!("../../../data/minecraft/default_blockstates_preferred.json"), include_str!("../../../data/minecraft/default_blockstates.json")].iter().filter_map(|text| serde_json::from_str(text).ok()).collect());

pub fn recognises(value: &Value) -> bool {
    let Some(object) = value.as_object() else { return false };
    if ["asset", "model_format"].iter().any(|key| object.contains_key(*key)) || object.keys().any(|key| key.starts_with("minecraft:") || key.starts_with("geometry.")) {
        return false;
    }
    shape(object).is_some()
}

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Model,
    Blockstate,
    Item,
}

fn shape(object: &Map<String, Value>) -> Option<Shape> {
    if object.get("variants").is_some_and(Value::is_object) || object.get("multipart").is_some_and(Value::is_array) {
        return Some(Shape::Blockstate);
    }
    if object.get("model").and_then(|model| model.get("type")).is_some_and(Value::is_string) {
        return Some(Shape::Item);
    }
    let elements = object.get("elements").and_then(Value::as_array).is_some_and(|elements| elements.iter().all(|element| element.get("from").is_some() && element.get("to").is_some()));
    if elements || object.get("parent").is_some_and(Value::is_string) || object.get("textures").is_some_and(Value::is_object) || Loader::of(object).is_some() {
        return Some(Shape::Model);
    }
    None
}

fn loader_name(layer: &Map<String, Value>) -> Option<&str> {
    let loader = layer.get("loader").or_else(|| layer.get("porting_lib:loader"))?;
    loader.as_str().or_else(|| loader.get("id")?.as_str())
}

#[derive(Clone, Copy, PartialEq)]
enum Loader {
    Obj,
    Composite,
    Separate,
}

impl Loader {
    fn of(layer: &Map<String, Value>) -> Option<Self> {
        let (namespace, name) = split(loader_name(layer)?);
        match name {
            _ if !["forge", "neoforge", "porting_lib"].contains(&namespace) => None,
            "obj" => Some(Self::Obj),
            "composite" => Some(Self::Composite),
            "separate_transforms" | "separate-perspective" => Some(Self::Separate),
            _ => None,
        }
    }
}

// These come with Forge and NeoForge themselves, so no pack has them
fn loader_model(namespace: &str, path: &str) -> Option<Value> {
    match path {
        _ if !["forge", "neoforge"].contains(&namespace) => None,
        "item/default" | "item/default-tool" => Some(json!({ "gui_light": "front" })),
        "block/default" => Some(json!({ "parent": "block/block" })),
        _ => None,
    }
}

pub(super) fn split(id: &str) -> (&str, &str) {
    match id.split_once(':') {
        Some((namespace, path)) => (namespace, path),
        None => ("minecraft", id),
    }
}

fn hex(text: &str) -> Option<[f32; 3]> {
    u32::from_str_radix(text.trim_start_matches('#'), 16).ok().map(rgb)
}

fn rgb(color: u32) -> [f32; 3] {
    [(color >> 16) & 255, (color >> 8) & 255, color & 255].map(|channel| channel as f32 / 255.0)
}

fn release(name: &str) -> Option<Vec<u32>> {
    name.split('.').map(|part| part.parse().ok()).collect()
}

fn vanilla_jar() -> Option<PathBuf> {
    let versions = PathBuf::from(std::env::var_os("APPDATA")?).join(".minecraft").join("versions");
    std::fs::read_dir(&versions)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let order = release(&name)?;
            let jar = entry.path().join(format!("{name}.jar"));
            jar.is_file().then_some((order, jar))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, jar)| jar)
}

struct Jar {
    path: PathBuf,
    modified: Option<SystemTime>,
    archive: zip::ZipArchive<std::fs::File>,
}

static JAR: Mutex<Option<Jar>> = Mutex::new(None);

pub(super) struct Assets {
    root: Option<PathBuf>,
    jar: Option<Option<PathBuf>>,
}

impl Assets {
    pub(super) fn new(path: Option<&Path>) -> Self {
        Self { root: path.and_then(|path| pack_root(path, "assets")), jar: None }
    }

    pub(super) fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        self.packed(path).or_else(|| self.vanilla(path))
    }

    fn packed(&self, path: &str) -> Option<Vec<u8>> {
        crate::disk::read(self.root.as_ref()?.join(path)).ok()
    }

    fn with_jar<T>(&mut self, act: impl FnOnce(&mut zip::ZipArchive<std::fs::File>) -> Option<T>) -> Option<T> {
        let jar = self.jar.get_or_insert_with(vanilla_jar).clone()?;
        let modified = std::fs::metadata(&jar).and_then(|about| about.modified()).ok();
        let mut open = JAR.lock().unwrap_or_else(PoisonError::into_inner);
        if !open.as_ref().is_some_and(|open| open.path == jar && open.modified == modified) {
            *open = std::fs::File::open(&jar).ok().and_then(|file| zip::ZipArchive::new(file).ok()).map(|archive| Jar { path: jar, modified, archive });
        }
        act(&mut open.as_mut()?.archive)
    }

    fn vanilla(&mut self, path: &str) -> Option<Vec<u8>> {
        self.with_jar(|archive| {
            let mut entry = archive.by_name(path).ok()?;
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).ok()?;
            Some(bytes)
        })
    }

    pub(super) fn list(&mut self, folder: &str) -> Vec<String> {
        let prefix = format!("{}/", folder.trim_end_matches('/'));
        let mut names = Vec::new();
        let mut folders: Vec<PathBuf> = self.root.iter().map(|root| root.join(&prefix)).collect();
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    folders.push(path);
                } else if let Some(relative) = self.root.as_ref().and_then(|root| path.strip_prefix(root).ok()) {
                    names.push(relative.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        let vanilla = self.with_jar(|archive| Some(archive.file_names().filter_map(Result::ok).filter(|name| name.len() > prefix.len() && name.starts_with(&prefix) && !name.ends_with('/')).map(|name| name.into_owned()).collect::<Vec<_>>()));
        names.extend(vanilla.unwrap_or_default());
        names.sort();
        names.dedup();
        names
    }

    fn json(&mut self, path: &str) -> Option<Value> {
        let bytes = self.read(path)?;
        serde_json::from_str(&super::text(&bytes)).ok()
    }
}

#[derive(Clone, Copy)]
struct Sprite {
    image: usize,
    frame: Vec2,
}

struct Resolved {
    textures: Map<String, Value>,
    elements: Vec<Value>,
    obj: Option<obj::Settings>,
    children: Vec<Value>,
    separate: Option<Separate>,
    transform: Mat4,
    gui: Option<Value>,
    light: GuiLight,
}

struct Separate {
    base: Value,
    gui: Option<Value>,
}

struct Obj {
    meshes: Vec<obj::Mesh>,
    materials: HashMap<String, obj::Material>,
}

type MaterialKey = (String, Option<[u8; 3]>, Option<&'static str>);

struct Load {
    assets: Assets,
    builder: Builder,
    sprites: HashMap<String, Option<Sprite>>,
    pixels: HashMap<String, Option<Pixels>>,
    materials: HashMap<MaterialKey, usize>,
    parts: BTreeMap<usize, Part>,
    gui_parts: BTreeMap<usize, Part>,
    gui_light: Option<GuiLight>,
    missing_image: Option<usize>,
    flipbooks: HashMap<usize, Vec<Value>>,
    objs: HashMap<(String, Option<String>), Option<Rc<Obj>>>,
}

fn frame_size(size: Vec2, animation: &Value) -> Vec2 {
    let given = |key: &str| animation.get(key).and_then(Value::as_u64).filter(|value| *value > 0).map(|value| value as f32);
    match (given("width"), given("height")) {
        (Some(width), Some(height)) => Vec2::new(width, height),
        (Some(width), None) => Vec2::new(width, size.y),
        (None, Some(height)) => Vec2::new(size.x, height),
        (None, None) => Vec2::splat(size.x.min(size.y)),
    }
}

fn flipbook(size: Vec2, frame: Vec2, animation: &Value) -> Vec<Value> {
    let columns = (size.x / frame.x).floor().max(1.0) as u64;
    let count = columns * (size.y / frame.y).floor().max(1.0) as u64;
    let ticks = animation.get("frametime").and_then(Value::as_u64).filter(|ticks| *ticks > 0).unwrap_or(1);
    let frames: Vec<(u64, u64)> = match animation.get("frames").and_then(Value::as_array) {
        Some(list) => list
            .iter()
            .filter_map(|entry| match entry {
                Value::Object(entry) => Some((entry.get("index")?.as_u64()?, entry.get("time").and_then(Value::as_u64).filter(|time| *time > 0).unwrap_or(ticks))),
                entry => Some((entry.as_u64()?, ticks)),
            })
            .filter(|(index, _)| *index < count)
            .collect(),
        None => (0..count).map(|index| (index, ticks)).collect(),
    };
    let step = frame / size;
    frames.into_iter().map(|(index, time)| json!([(index % columns) as f32 * step.x, (index / columns) as f32 * step.y, time as f32 / 20.0])).collect()
}

fn sprite_path(id: &str) -> String {
    let (namespace, path) = split(id);
    format!("assets/{namespace}/textures/{path}.png")
}

fn reference<'a>(textures: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    let mut current = name;
    for _ in 0..DEEPEST {
        let value = textures.get(current.trim_start_matches('#'))?;
        let found = value.as_str().or_else(|| value.get("sprite").and_then(Value::as_str))?;
        if !found.starts_with('#') {
            return Some(found);
        }
        current = found;
    }
    None
}

fn forced_translucent(textures: &Map<String, Value>, name: &str) -> bool {
    let mut current = name;
    for _ in 0..DEEPEST {
        let Some(value) = textures.get(current.trim_start_matches('#')) else { return false };
        if flag(value, "force_translucent") == Some(true) {
            return true;
        }
        match value.as_str().or_else(|| value.get("sprite").and_then(Value::as_str)) {
            Some(found) if found.starts_with('#') => current = found,
            _ => return false,
        }
    }
    false
}

fn transparency(pixels: &Pixels, frame: Vec2, [u1, v1, u2, v2]: [f32; 4]) -> Option<&'static str> {
    let (width, height) = (pixels.width as f32 * frame.x, pixels.height as f32 * frame.y);
    let x0 = ((u1.min(u2) / 16.0 * width).floor().max(0.0) as usize).min(pixels.width as usize);
    let y0 = ((v1.min(v2) / 16.0 * height).floor().max(0.0) as usize).min(pixels.height as usize);
    let x1 = ((u1.max(u2) / 16.0 * width).ceil().max(0.0) as usize).min(pixels.width as usize);
    let y1 = ((v1.max(v2) / 16.0 * height).ceil().max(0.0) as usize).min(pixels.height as usize);
    let mut holes = false;
    for y in y0..y1 {
        for x in x0..x1 {
            match pixels.rgba[(y * pixels.width as usize + x) * 4 + 3] {
                0 => holes = true,
                255 => {}
                _ => return Some("BLEND"),
            }
        }
    }
    holes.then_some("MASK")
}

fn rotate_uv(quad: &mut [Vec2; 4], degrees: f32) {
    if degrees == 0.0 {
        return;
    }
    let turn = Vec2::from_angle(degrees.to_radians());
    for corner in quad {
        *corner = Vec2::splat(8.0) + turn.rotate(*corner - Vec2::splat(8.0));
    }
}

fn cycle(direction: &str, x: bool) -> &str {
    match (x, direction) {
        (true, "north") => "up",
        (true, "up") => "south",
        (true, "south") => "down",
        (true, "down") => "north",
        (false, "north") => "east",
        (false, "east") => "south",
        (false, "south") => "west",
        (false, "west") => "north",
        _ => direction,
    }
}

fn corners(direction: &str, from: Vec3, to: Vec3) -> [Vec3; 4] {
    let at = |x: f32, y: f32, z: f32| Vec3::new(x, y, z);
    match direction {
        "east" => [at(to.x, to.y, to.z), at(to.x, to.y, from.z), at(to.x, from.y, to.z), at(to.x, from.y, from.z)],
        "west" => [at(from.x, to.y, from.z), at(from.x, to.y, to.z), at(from.x, from.y, from.z), at(from.x, from.y, to.z)],
        "up" => [at(from.x, to.y, from.z), at(to.x, to.y, from.z), at(from.x, to.y, to.z), at(to.x, to.y, to.z)],
        "down" => [at(from.x, from.y, to.z), at(to.x, from.y, to.z), at(from.x, from.y, from.z), at(to.x, from.y, from.z)],
        "south" => [at(from.x, to.y, to.z), at(to.x, to.y, to.z), at(from.x, from.y, to.z), at(to.x, from.y, to.z)],
        _ => [at(to.x, to.y, from.z), at(from.x, to.y, from.z), at(to.x, from.y, from.z), at(from.x, from.y, from.z)],
    }
}

fn default_uv(direction: &str, from: Vec3, to: Vec3) -> [f32; 4] {
    match direction {
        "up" => [from.x, from.z, to.x, to.z],
        "down" => [from.x, 16.0 - to.z, to.x, 16.0 - from.z],
        "north" => [16.0 - to.x, 16.0 - to.y, 16.0 - from.x, 16.0 - from.y],
        "south" => [from.x, 16.0 - to.y, to.x, 16.0 - from.y],
        "east" => [16.0 - to.z, 16.0 - to.y, 16.0 - from.z, 16.0 - from.y],
        _ => [from.z, 16.0 - to.y, to.z, 16.0 - from.y],
    }
}

fn element_transform(element: &Value) -> Mat4 {
    let Some(rotation) = element.get("rotation").filter(|rotation| rotation.is_object()) else { return Mat4::IDENTITY };
    let origin = triple(rotation.get("origin"), Vec3::splat(8.0));
    let turn = match rotation.get("axis").and_then(Value::as_str) {
        Some(axis) => {
            let around = match axis {
                "x" => Vec3::X,
                "z" => Vec3::Z,
                _ => Vec3::Y,
            };
            Mat4::from_axis_angle(around, number(rotation, "angle", 0.0).to_radians())
        }
        None => Mat4::from_euler(EulerRot::ZYX, number(rotation, "z", 0.0).to_radians(), number(rotation, "y", 0.0).to_radians(), number(rotation, "x", 0.0).to_radians()),
    };
    let rescale = if flag(rotation, "rescale") == Some(true) && turn != Mat4::IDENTITY {
        let factor = |axis: Vec3| 1.0 / turn.transform_vector3(axis).abs().max_element();
        Mat4::from_scale(Vec3::new(factor(Vec3::X), factor(Vec3::Y), factor(Vec3::Z)))
    } else {
        Mat4::IDENTITY
    };
    Mat4::from_translation(origin) * turn * rescale * Mat4::from_translation(-origin)
}

fn item_transform(value: Option<&Value>) -> Option<Mat4> {
    let value = value?;
    if let Some(list) = value.as_array() {
        let numbers: Vec<f32> = list.iter().filter_map(Value::as_f64).map(|number| number as f32).collect();
        return (numbers.len() == 16).then(|| Mat4::from_cols_slice(&numbers));
    }
    let quaternion = |key: &str| glam::Quat::from_array(floats(value.get(key), [0.0, 0.0, 0.0, 1.0])).normalize();
    let translation = triple(value.get("translation"), Vec3::ZERO) * 16.0;
    let scale = triple(value.get("scale"), Vec3::ONE).to_array().map(|scale| if scale == 0.0 { 0.001 } else { scale });
    Some(Mat4::from_translation(translation) * Mat4::from_quat(quaternion("left_rotation")) * Mat4::from_scale(Vec3::from_array(scale)) * Mat4::from_quat(quaternion("right_rotation")))
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Model,
    BlockModel,
    Block,
    Item,
}

#[derive(Clone)]
struct Placed {
    kind: Kind,
    model: Value,
    block: Vec3,
    uvlock: bool,
    transform: Option<Mat4>,
    tints: Vec<Option<[f32; 3]>>,
}

fn first_choice(value: &Value) -> Option<&Value> {
    match value {
        Value::Array(list) => list.first(),
        Value::Object(_) => Some(value),
        _ => None,
    }
}

fn first_values(when: &Value, state: &mut HashMap<String, String>) {
    if let Some(any) = when.get("OR").and_then(Value::as_array) {
        if let Some(first) = any.first() {
            first_values(first, state);
        }
        return;
    }
    if let Some(all) = when.get("AND").and_then(Value::as_array) {
        for when in all {
            first_values(when, state);
        }
        return;
    }
    for (key, value) in when.as_object().into_iter().flatten() {
        state.entry(key.clone()).or_insert_with(|| state_text(value).split('|').next().unwrap_or_default().to_string());
    }
}

impl Load {
    fn colormap(&mut self, name: &str, temperature: f32, downfall: f32) -> Option<[f32; 3]> {
        let path = format!("assets/minecraft/textures/colormap/{name}.png");
        if !self.pixels.contains_key(&path) {
            let pixels = self.assets.read(&path).and_then(|bytes| decode(&bytes).ok());
            self.pixels.insert(path.clone(), pixels);
        }
        let pixels = self.pixels.get(&path)?.as_ref()?;
        let temperature = temperature.clamp(0.0, 1.0);
        let downfall = downfall.clamp(0.0, 1.0) * temperature;
        let x = (((1.0 - temperature) * 255.0) as u32).min(pixels.width - 1);
        let y = (((1.0 - downfall) * 255.0) as u32).min(pixels.height - 1);
        let at = ((y * pixels.width + x) * 4) as usize;
        Some([0, 1, 2].map(|channel| pixels.rgba[at + channel] as f32 / 255.0))
    }

    fn block_tints(&mut self, block: &str, in_hand: bool) -> Vec<Option<[f32; 3]>> {
        let colors = &*COLORS;
        let map = colors.get("colormap").and_then(Value::as_object).and_then(|maps| maps.iter().find(|(_, blocks)| blocks.as_array().is_some_and(|blocks| blocks.iter().any(|name| name.as_str() == Some(block))))).map(|(map, _)| map.clone());
        let hand = HAND_BLOCKS.iter().find(|(name, _)| *name == block).filter(|_| in_hand);
        let tint = match map {
            _ if hand.is_some() => hand.and_then(|(_, color)| color.and_then(hex)),
            Some(map) if in_hand => match HAND_MAPS.iter().find(|(name, _)| *name == map) {
                Some((_, color)) => hex(color),
                None => self.colormap(&map, HAND_GRASS.0, HAND_GRASS.1),
            },
            Some(map) => self.colormap(&map, PLAINS.0, PLAINS.1),
            None => {
                let fixed = colors.get("fixed").and_then(|fixed| fixed.get(block)).and_then(Value::as_str);
                let indexed = colors.get("indexed").and_then(|indexed| indexed.get(block)).and_then(|entry| {
                    let at = entry.get("default").and_then(Value::as_u64)? as usize;
                    entry.get("colors")?.get(at)?.as_str()
                });
                fixed.or(indexed).and_then(hex)
            }
        };
        let index = colors.get("tintindex").and_then(|indices| indices.get(block)).and_then(Value::as_u64).unwrap_or(0) as usize;
        match tint {
            Some(tint) => (0..=index).map(|at| (at == index).then_some(tint)).collect(),
            None => Vec::new(),
        }
    }

    fn item_tint(&mut self, tint: &Value) -> Option<[f32; 3]> {
        let kind = tint.get("type").and_then(Value::as_str).unwrap_or_default();
        let kind = kind.strip_prefix("minecraft:").unwrap_or(kind);
        if matches!(kind, "grass" | "foliage" | "dry_foliage") {
            return self.colormap(kind, number(tint, "temperature", PLAINS.0), number(tint, "downfall", PLAINS.1));
        }
        match tint.get("value").or_else(|| tint.get("default")) {
            Some(list @ Value::Array(_)) => Some(floats(Some(list), [1.0; 3])),
            Some(Value::Number(number)) => Some(rgb(number.as_i64().unwrap_or(0xFFFFFF) as u32)),
            _ => None,
        }
    }

    fn missing_image(&mut self) -> usize {
        if let Some(image) = self.missing_image {
            return image;
        }
        let pixels: Vec<u8> = (0..16 * 16).flat_map(|at| if ((at % 16) < 8) == ((at / 16) < 8) { [248, 0, 255, 255] } else { [0, 0, 0, 255] }).collect();
        let image = self.builder.embedded(encode_png(&pixels, 16, 16, false).unwrap_or_default());
        self.missing_image = Some(image);
        image
    }

    fn sprite(&mut self, id: &str) -> Sprite {
        if !self.sprites.contains_key(id) {
            let path = sprite_path(id);
            let meta_path = format!("{path}.mcmeta");
            let found = match self.assets.packed(&path) {
                Some(bytes) => Some((bytes, self.assets.packed(&meta_path))),
                None => self.assets.vanilla(&path).map(|bytes| (bytes, self.assets.vanilla(&meta_path))),
            };
            let found = found.map(|(bytes, meta)| {
                let size = decode(&bytes).ok().map(|pixels| Vec2::new(pixels.width as f32, pixels.height as f32));
                let meta = meta.and_then(|meta| serde_json::from_str::<Value>(&super::text(&meta)).ok());
                let image = self.builder.embedded(bytes);
                let frame = match (size, meta.as_ref().and_then(|meta| meta.get("animation"))) {
                    (Some(size), Some(animation)) => {
                        let crop = frame_size(size, animation);
                        let frames = flipbook(size, crop, animation);
                        if frames.len() > 1 {
                            self.flipbooks.insert(image, frames);
                        }
                        (crop / size).min(Vec2::ONE)
                    }
                    _ => Vec2::ONE,
                };
                Sprite { image, frame }
            });
            if found.is_none() {
                self.builder.missing("A texture", id);
            }
            self.sprites.insert(id.to_string(), found);
        }
        match self.sprites.get(id) {
            Some(Some(sprite)) => *sprite,
            _ => Sprite { image: self.missing_image(), frame: Vec2::ONE },
        }
    }

    fn pixels(&mut self, id: &str) -> Option<&Pixels> {
        if !self.pixels.contains_key(id) {
            let pixels = self.assets.read(&sprite_path(id)).and_then(|bytes| decode(&bytes).ok());
            self.pixels.insert(id.to_string(), pixels);
        }
        self.pixels.get(id)?.as_ref()
    }

    fn material(&mut self, id: Option<&str>, tint: Option<[f32; 3]>, alpha: Option<&'static str>) -> (usize, Vec2) {
        let sprite = match id {
            Some(id) => self.sprite(id),
            None => Sprite { image: self.missing_image(), frame: Vec2::ONE },
        };
        let key = (id.unwrap_or_default().to_string(), tint.map(|tint| tint.map(|channel| (channel * 255.0).round() as u8)), alpha);
        if let Some(material) = self.materials.get(&key) {
            return (*material, sprite.frame);
        }
        let mut material = surface(linear_color(tint.unwrap_or([1.0; 3])), 1.0, 0.0, ROUGHNESS);
        material.pbr_metallic_roughness.base_color_texture = Some(self.builder.texture(sprite.image, Look { nearest: true, ..Default::default() }));
        if let Some(frames) = self.flipbooks.get(&sprite.image) {
            extend(&mut material, FLIPBOOK, json!({ "frames": frames }));
        }
        material.double_sided = Some(false);
        material.alpha_mode = alpha.map(str::to_string);
        let named = match id.map(split) {
            Some(("minecraft", path)) => path.to_string(),
            Some((namespace, path)) => format!("{namespace}:{path}"),
            None => "Missing texture".to_string(),
        };
        material.name = Some(if tint.is_some() { format!("{named} (tinted)") } else { named });
        let index = self.builder.material(material);
        self.materials.insert(key, index);
        (index, sprite.frame)
    }

    fn resolve(&mut self, id: &str) -> Option<Resolved> {
        let (namespace, path) = split(id);
        let Some(json) = self.assets.json(&format!("assets/{namespace}/models/{path}.json")) else {
            self.builder.missing("A model", id);
            return None;
        };
        Some(self.resolve_value(json))
    }

    fn resolve_value(&mut self, first: Value) -> Resolved {
        let mut stack = vec![first];
        let mut generated = false;
        while stack.len() < DEEPEST {
            let Some(parent) = stack.last().and_then(|layer| layer.get("parent")).and_then(Value::as_str).map(str::to_string) else { break };
            let (namespace, path) = split(&parent);
            if path.starts_with("builtin/") {
                generated = namespace == "minecraft" && path == "builtin/generated";
                break;
            }
            match self.assets.json(&format!("assets/{namespace}/models/{path}.json")).or_else(|| loader_model(namespace, path)) {
                Some(json) => stack.push(json),
                None => {
                    self.builder.missing("A parent model", &parent);
                    break;
                }
            }
        }
        let mut textures = Map::new();
        for layer in &stack {
            for (key, value) in layer.get("textures").and_then(Value::as_object).into_iter().flatten() {
                textures.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
        let elements = stack.iter().find_map(|layer| layer.get("elements").and_then(Value::as_array)).cloned();
        let mut visibility = Map::new();
        for (name, shown) in stack.iter().filter_map(|layer| layer.get("visibility")).filter_map(Value::as_object).flatten() {
            visibility.entry(name.clone()).or_insert_with(|| shown.clone());
        }
        let hidden = |name: &str| visibility.get(name).and_then(Value::as_bool) == Some(false);
        let (mut obj, mut children, mut separate) = (None, Vec::new(), None);
        let loaded = stack.iter().filter_map(Value::as_object).find(|layer| loader_name(layer).is_some()).and_then(|layer| Some((Loader::of(layer)?, layer)));
        match loaded {
            Some((Loader::Obj, layer)) => obj = Some(obj::Settings::new(layer, visibility)),
            Some((Loader::Composite, layer)) => {
                let named = ["children", "parts"].into_iter().filter_map(|key| layer.get(key)?.as_object()).flatten();
                children = named.filter(|(name, _)| !hidden(name)).map(|(_, child)| child.clone()).collect();
            }
            Some((Loader::Separate, layer)) => {
                let gui = layer.get("perspectives").and_then(|perspectives| perspectives.get("gui")).filter(|gui| gui.is_object()).cloned();
                separate = Some(Separate { base: layer.get("base").cloned().unwrap_or_default(), gui });
            }
            None => {}
        }
        let transform = stack.iter().find_map(|layer| layer.get("transform")).map_or(Mat4::IDENTITY, root_transform);
        let elements = match elements {
            _ if loaded.is_some() => Vec::new(),
            Some(elements) => elements,
            None if generated => self.generate(&textures),
            None => Vec::new(),
        };
        let gui = stack.iter().find_map(|layer| layer.get("display").and_then(|display| display.get("gui")).filter(|gui| gui.is_object())).cloned();
        let light = match stack.iter().find_map(|layer| layer.get("gui_light").and_then(Value::as_str)) {
            Some("front") => GuiLight::Front,
            None if generated => GuiLight::Front,
            _ => GuiLight::Side,
        };
        Resolved { textures, elements, obj, children, separate, transform, gui, light }
    }

    fn generate(&mut self, textures: &Map<String, Value>) -> Vec<Value> {
        let mut layers: Vec<(usize, String)> = textures.keys().filter_map(|key| Some((key.strip_prefix("layer")?.parse().ok()?, key.clone()))).collect();
        layers.sort();
        let mut elements = Vec::new();
        for (tint, key) in layers {
            let Some(id) = reference(textures, &key).map(str::to_string) else { continue };
            let frame = self.sprite(&id).frame;
            let Some(pixels) = self.pixels(&id) else { continue };
            let (width, height) = (pixels.width as usize, ((pixels.height as f32 * frame.y).round() as usize).max(1));
            let width = ((width as f32 * frame.x).round() as usize).max(1);
            let full = pixels.width as usize;
            let opaque = |x: isize, y: isize| x >= 0 && y >= 0 && (x as usize) < width && (y as usize) < height && pixels.rgba[(y as usize * full + x as usize) * 4 + 3] >= 1;
            let edge = |x: usize, y: usize, dx: isize, dy: isize| opaque(x as isize, y as isize) && !opaque(x as isize + dx, y as isize + dy);
            let depth = 16.0 / width.max(height) as f32;
            let (inset, offset) = (0.01, 0.001 * tint as f32);
            let texture = format!("#{key}");
            let (w, h) = (width as f32, height as f32);
            elements.push(json!({
                "from": [0.0, 16.0 - h * depth, 8.0 - depth / 2.0 + inset],
                "to": [w * depth, 16.0, 8.0 + depth / 2.0 - inset],
                "faces": {
                    "north": { "texture": texture, "uv": [16, 0, 0, 16], "tintindex": tint },
                    "south": { "texture": texture, "uv": [0, 0, 16, 16], "tintindex": tint }
                }
            }));
            let mut run = |face: &str, (x1, y1, x2, y2): (f32, f32, f32, f32), uv: [f32; 4]| {
                let (dx, dy) = match face {
                    "up" => (0.0, 1.0),
                    "down" => (0.0, -1.0),
                    "west" => (-1.0, 0.0),
                    _ => (1.0, 0.0),
                };
                elements.push(json!({
                    "from": [x1 + dx * offset, y1 + dy * offset, 8.0 - depth / 2.0 - offset],
                    "to": [x2 + dx * offset, y2 + dy * offset, 8.0 + depth / 2.0 + offset],
                    "faces": { face: { "texture": texture, "uv": uv, "tintindex": tint } }
                }));
            };
            for y in 0..height {
                for (face, dy) in [("up", -1), ("down", 1)] {
                    let mut start = None;
                    for x in 0..=width {
                        let hit = x < width && edge(x, y, 0, dy);
                        match (hit, start) {
                            (true, None) => start = Some(x),
                            (false, Some(first)) => {
                                let (a, b, yf) = (first as f32, x as f32, y as f32);
                                run(face, (a * depth, 16.0 - (yf + 1.0) * depth, b * depth, 16.0 - yf * depth), [a / w * 16.0, yf / h * 16.0, b / w * 16.0, (yf + 1.0) / h * 16.0]);
                                start = None;
                            }
                            _ => {}
                        }
                    }
                }
            }
            for x in 0..width {
                for (face, dx) in [("west", -1), ("east", 1)] {
                    let mut start = None;
                    for y in 0..=height {
                        let hit = y < height && edge(x, y, dx, 0);
                        match (hit, start) {
                            (true, None) => start = Some(y),
                            (false, Some(first)) => {
                                let (a, b, xf) = (first as f32, y as f32, x as f32);
                                run(face, (xf * depth, 16.0 - b * depth, (xf + 1.0) * depth, 16.0 - a * depth), [xf / w * 16.0, a / h * 16.0, (xf + 1.0) / w * 16.0, b / h * 16.0]);
                                start = None;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        elements
    }

    fn resolve_shown(&mut self, model: &Value, in_slot: bool) -> Option<Resolved> {
        let mut model = model.clone();
        let mut light = None;
        for _ in 0..DEEPEST {
            let mut resolved = match model {
                Value::String(id) => self.resolve(&id)?,
                Value::Object(_) => self.resolve_value(model),
                _ => return None,
            };
            resolved.light = *light.get_or_insert(resolved.light);
            match resolved.separate {
                Some(Separate { base, gui }) => model = gui.filter(|_| in_slot).unwrap_or(base),
                None => return Some(resolved),
            }
        }
        None
    }

    fn place(&mut self, placed: &Placed, gui: bool) {
        let Some(resolved) = self.resolve_shown(&placed.model, gui && placed.kind != Kind::Block) else { return };
        let gui = gui.then(|| {
            self.gui_light.get_or_insert(if placed.kind == Kind::Block { GuiLight::World } else { resolved.light });
            let display = match placed.kind {
                _ if placed.kind == Kind::Block || placed.kind == Kind::BlockModel && resolved.gui.is_none() => {
                    let edge_on = |rotation: Vec3| flat_plane_yaws(&resolved.elements).is_some_and(|yaws| yaws.iter().any(|yaw| turn(rotation).transform_vector3(Vec3::new(yaw.to_radians().sin(), 0.0, yaw.to_radians().cos())).z.abs() < 0.01));
                    let rotation = if edge_on(BLOCK_ROTATION) { BLOCK_ROTATION - Vec3::Y * 45.0 } else { BLOCK_ROTATION };
                    turn(rotation) * Mat4::from_scale(Vec3::splat(BLOCK_SCALE))
                }
                _ => display_matrix(resolved.gui.as_ref()),
            };
            (Mat4::from_scale(Vec3::splat(1.0 / SLOT)) * display, placed.kind)
        });
        let [x, y, z] = placed.block.to_array();
        let block = Mat4::from_euler(EulerRot::ZYX, z.to_radians(), (-y).to_radians(), (-x).to_radians());
        let corner = Mat4::from_translation(Vec3::splat(-8.0));
        let outer = match placed.transform {
            Some(transform) => corner * transform * Mat4::from_translation(Vec3::splat(8.0)) * block * corner,
            None => block * corner,
        };
        self.draw(&resolved, placed, outer, gui, &mut Vec::new());
    }

    fn draw(&mut self, resolved: &Resolved, placed: &Placed, outer: Mat4, gui: Option<(Mat4, Kind)>, within: &mut Vec<Value>) {
        let outer = outer * resolved.transform;
        for element in &resolved.elements {
            self.element(element, &resolved.textures, placed, outer, gui);
        }
        if let Some(settings) = &resolved.obj {
            self.obj(settings, &resolved.textures, placed, outer, gui);
        }
        for child in &resolved.children {
            if within.contains(child) {
                self.builder.problems.push("A composite model contains itself, so part of it is not shown".into());
                continue;
            }
            let Some(resolved) = self.resolve_shown(child, false) else { continue };
            within.push(child.clone());
            self.draw(&resolved, placed, outer, gui, within);
            within.pop();
        }
    }

    fn load_obj(&mut self, settings: &obj::Settings) -> Option<Rc<Obj>> {
        let (namespace, path) = split(&settings.model);
        let Some(bytes) = self.assets.read(&format!("assets/{namespace}/{path}")) else {
            self.builder.missing("An OBJ model", &settings.model);
            return None;
        };
        let model = match obj::read(&super::text(&bytes)) {
            Ok(model) => model,
            Err(error) => {
                self.builder.problems.push(format!("The OBJ model \"{}\" cannot be read: {error}", settings.model));
                return None;
            }
        };
        if model.unpainted {
            self.builder.problems.push(format!("Some faces of \"{}\" have no material, so they are not shown", settings.model));
        }
        let folder = path.rsplit_once('/').map_or(String::new(), |(folder, _)| format!("{folder}/"));
        let mut materials = HashMap::new();
        for library in settings.library.as_ref().map_or(&model.libraries[..], std::slice::from_ref) {
            let file = match library.split_once(':') {
                Some((namespace, path)) => format!("assets/{namespace}/{path}"),
                None => format!("assets/{namespace}/{folder}{library}"),
            };
            match self.assets.read(&file) {
                Some(bytes) => obj::read_library(&super::text(&bytes), &mut materials),
                None => self.builder.missing("A material library", library),
            }
        }
        for mesh in &model.meshes {
            if !materials.contains_key(&mesh.material) {
                self.builder.missing("A material", &mesh.material);
            }
        }
        Some(Rc::new(Obj { meshes: model.meshes, materials }))
    }

    fn obj(&mut self, settings: &obj::Settings, textures: &Map<String, Value>, placed: &Placed, outer: Mat4, gui: Option<(Mat4, Kind)>) {
        let key = (settings.model.clone(), settings.library.clone());
        if !self.objs.contains_key(&key) {
            let loaded = self.load_obj(settings);
            self.objs.insert(key.clone(), loaded);
        }
        let Some(obj) = self.objs.get(&key).cloned().flatten() else { return };
        let matrix = outer * Mat4::from_scale(Vec3::splat(16.0));
        let normals = Mat3::from_mat4(matrix).inverse().transpose();
        let view = gui.map_or(Mat4::IDENTITY, |(view, _)| view);
        let mirrored = view.determinant() < 0.0;
        let mut whole_alphas: HashMap<String, Option<&'static str>> = HashMap::new();
        for mesh in obj.meshes.iter().filter(|mesh| settings.shows(mesh)) {
            let material = obj.materials.get(&mesh.material);
            let name = material.and_then(|material| material.texture.as_deref());
            let id = name.and_then(|name| if name.starts_with('#') { reference(textures, name) } else { Some(name) }).map(str::to_string);
            let tint = material.and_then(|material| material.tint).and_then(|tint| placed.tints.get(tint).copied().flatten());
            let color = material.map_or([1.0; 3], |material| material.color);
            let tint = if color == [1.0; 3] { tint } else { Some(std::array::from_fn(|at| color[at] * tint.map_or(1.0, |tint| tint[at]))) };
            let glows = settings.emissive && material.is_some_and(|material| material.glows);
            let shade = (glows || !settings.shaded).then_some(Vec3::Y);
            let forced = name.is_some_and(|name| forced_translucent(textures, name));
            let frame = id.as_deref().map_or(Vec2::ONE, |id| self.sprite(id).frame);
            let whole_alpha = match &id {
                Some(id) => *whole_alphas.entry(id.clone()).or_insert_with(|| self.pixels(id).and_then(|pixels| transparency(pixels, frame, [0.0, 0.0, 16.0 / frame.x, 16.0 / frame.y]))),
                None => None,
            };
            for face in &mesh.faces {
                let uvs = face.iter().map(|corner| if settings.flip { Vec2::new(corner.uv.x, 1.0 - corner.uv.y) } else { corner.uv });
                let alpha = match &id {
                    _ if forced => Some("BLEND"),
                    Some(id) if whole_alpha.is_some() && frame == Vec2::ONE => {
                        let (low, high) = uvs.clone().fold((Vec2::INFINITY, Vec2::NEG_INFINITY), |(low, high), uv| (low.min(uv), high.max(uv)));
                        self.pixels(id).and_then(|pixels| transparency(pixels, frame, [low.x * 16.0, low.y * 16.0, high.x * 16.0, high.y * 16.0]))
                    }
                    _ => whole_alpha,
                };
                let (material, _) = self.material(id.as_deref(), tint, alpha);
                let parts = if gui.is_some() { &mut self.gui_parts } else { &mut self.parts };
                let part = parts.entry(material).or_insert_with(|| Part { material: Some(material), ..Default::default() });
                let first = part.positions.len() as u32;
                for (corner, uv) in face.iter().zip(uvs) {
                    let (lit, shade) = lighting((normals * corner.normal).normalize_or_zero(), shade, gui);
                    part.positions.push(view.transform_point3(matrix.transform_point3(corner.position)).to_array());
                    part.normals.push(lit.to_array());
                    part.shades.push(shade.to_array());
                    part.uvs.push((uv * frame).to_array());
                }
                for last in 2..face.len() as u32 {
                    part.indices.extend(if mirrored { [first, first + last, first + last - 1] } else { [first, first + last - 1, first + last] });
                }
            }
        }
    }

    fn element(&mut self, element: &Value, textures: &Map<String, Value>, placed: &Placed, outer: Mat4, gui: Option<(Mat4, Kind)>) {
        let (from, to) = (triple(element.get("from"), Vec3::ZERO), triple(element.get("to"), Vec3::splat(16.0)));
        let matrix = outer * element_transform(element);
        let normals = Mat3::from_mat4(matrix).inverse().transpose();
        let [lock_x, lock_y, lock_z] = placed.block.to_array();
        for direction in FACES {
            let Some(face) = element.get("faces").and_then(|faces| faces.get(direction)).filter(|face| face.is_object()) else { continue };
            let Some(name) = face.get("texture").and_then(Value::as_str) else { continue };
            let id = reference(textures, name).map(str::to_string);
            let tint = face.get("tintindex").and_then(Value::as_i64).and_then(|tint| usize::try_from(tint).ok()).and_then(|tint| placed.tints.get(tint).copied().flatten());
            let [u1, v1, u2, v2] = match face.get("uv").and_then(Value::as_array) {
                Some(list) if list.len() >= 4 => std::array::from_fn(|at| list[at].as_f64().unwrap_or(0.0) as f32),
                _ => default_uv(direction, from, to),
            };
            let alpha = match id.as_deref() {
                _ if forced_translucent(textures, name) => Some("BLEND"),
                Some(id) => {
                    let frame = self.sprite(id).frame;
                    let whole = if frame == Vec2::ONE { [u1, v1, u2, v2] } else { [0.0, 0.0, 16.0 / frame.x, 16.0 / frame.y] };
                    self.pixels(id).and_then(|pixels| transparency(pixels, frame, whole))
                }
                None => None,
            };
            let (material, frame) = self.material(id.as_deref(), tint, alpha);
            let mut quad = match number(face, "rotation", 0.0) as i32 {
                90 => [Vec2::new(u1, v2), Vec2::new(u1, v1), Vec2::new(u2, v2), Vec2::new(u2, v1)],
                180 => [Vec2::new(u2, v2), Vec2::new(u1, v2), Vec2::new(u2, v1), Vec2::new(u1, v1)],
                270 => [Vec2::new(u2, v1), Vec2::new(u2, v2), Vec2::new(u1, v1), Vec2::new(u1, v2)],
                _ => [Vec2::new(u1, v1), Vec2::new(u2, v1), Vec2::new(u1, v2), Vec2::new(u2, v2)],
            };
            if placed.uvlock {
                let mut turned = direction;
                let x = lock_x.rem_euclid(360.0);
                if x != 0.0 {
                    let angle = match direction {
                        "east" => lock_x,
                        "west" => -lock_x,
                        "north" => 180.0,
                        "south" if x == 180.0 => 180.0,
                        "up" if x == 90.0 => 180.0,
                        "down" if x == 270.0 => 180.0,
                        _ => 0.0,
                    };
                    rotate_uv(&mut quad, angle);
                    for _ in 0..(x / 90.0) as usize {
                        turned = cycle(turned, true);
                    }
                }
                if lock_y != 0.0 {
                    for _ in 0..(lock_y.rem_euclid(360.0) / 90.0) as usize {
                        turned = cycle(turned, false);
                    }
                    if turned == "up" || turned == "down" {
                        rotate_uv(&mut quad, if (turned == "up") ^ (x % 180.0 != 0.0) { lock_y } else { -lock_y });
                    }
                }
                if lock_z != 0.0 {
                    rotate_uv(&mut quad, if turned == "north" { -lock_z } else { lock_z });
                }
            }
            let normal = (normals * facing(direction)).normalize_or_zero();
            let (shading, shade) = lighting(normal, shade_override(element), gui);
            let view = gui.map_or(Mat4::IDENTITY, |(view, _)| view);
            let placed_corners = corners(direction, from, to).map(|point| view.transform_point3(matrix.transform_point3(point)));
            let normal = in_view(view, normal);
            let parts = if gui.is_some() { &mut self.gui_parts } else { &mut self.parts };
            let part = parts.entry(material).or_insert_with(|| Part { material: Some(material), ..Default::default() });
            let first = part.positions.len() as u32;
            part.positions.extend(placed_corners.map(|point| point.to_array()));
            part.normals.extend([shading.to_array(); 4]);
            part.shades.extend([shade.to_array(); 4]);
            part.uvs.extend(quad.map(|uv| [uv.x / 16.0 * frame.x, uv.y / 16.0 * frame.y]));
            let outward = (placed_corners[2] - placed_corners[0]).cross(placed_corners[1] - placed_corners[0]).dot(normal) >= 0.0;
            let order = if outward { [0, 2, 1, 2, 3, 1] } else { [0, 1, 2, 2, 1, 3] };
            part.indices.extend(order.map(|corner| first + corner));
        }
    }

    fn item_models(&mut self, definition: &Value, transform: Option<Mat4>, depth: usize, out: &mut Vec<Placed>, gui: bool) {
        if depth > DEEPEST {
            return;
        }
        let kind = definition.get("type").and_then(Value::as_str).unwrap_or_default();
        let kind = kind.strip_prefix("minecraft:").unwrap_or(kind);
        let transform = match (transform, item_transform(definition.get("transformation"))) {
            (Some(outer), Some(inner)) => Some(outer * inner),
            (outer, inner) => outer.or(inner),
        };
        let next = |key: &str| definition.get(key).filter(|value| value.is_object());
        match kind {
            "model" => {
                let Some(model) = definition.get("model").filter(|model| model.is_string()) else { return };
                let tints = definition.get("tints").and_then(Value::as_array).cloned().unwrap_or_default();
                let tints = tints.iter().map(|tint| self.item_tint(tint)).collect();
                out.push(Placed { kind: Kind::Item, model: model.clone(), block: Vec3::ZERO, uvlock: false, transform, tints });
            }
            "composite" => {
                for model in definition.get("models").and_then(Value::as_array).into_iter().flatten() {
                    self.item_models(model, transform, depth + 1, out, gui);
                }
            }
            "condition" => {
                if let Some(next) = next("on_false").or_else(|| next("on_true")) {
                    self.item_models(next, transform, depth + 1, out, gui);
                }
            }
            "select" => {
                let cases = definition.get("cases").and_then(Value::as_array);
                let first_case = cases.and_then(|cases| cases.first()).and_then(|case| case.get("model"));
                let by_context = gui && definition.get("property").and_then(Value::as_str).is_some_and(|property| property.trim_start_matches("minecraft:") == "display_context");
                let in_gui = by_context.then(|| cases?.iter().find(|case| shows_in_gui(case.get("when")))?.get("model").filter(|model| model.is_object())).flatten();
                if let Some(next) = in_gui.or_else(|| next("fallback")).or(first_case) {
                    self.item_models(next, transform, depth + 1, out, gui);
                }
            }
            "range_dispatch" => {
                let value = if definition.get("property").and_then(Value::as_str).is_some_and(|property| property.trim_start_matches("minecraft:") == "count") { 1.0 } else { 0.0 } * definition.get("scale").and_then(Value::as_f64).unwrap_or(1.0);
                let mut entries: Vec<&Value> = definition.get("entries").and_then(Value::as_array).into_iter().flatten().collect();
                entries.sort_by(|a, b| number(a, "threshold", 0.0).total_cmp(&number(b, "threshold", 0.0)));
                let chosen = entries.iter().rev().find(|entry| number(entry, "threshold", 0.0) as f64 <= value).and_then(|entry| entry.get("model"));
                if let Some(next) = chosen.or_else(|| next("fallback")).or_else(|| entries.first().and_then(|entry| entry.get("model"))) {
                    self.item_models(next, transform, depth + 1, out, gui);
                }
            }
            "special" if !gui => {
                let special = definition.get("model").and_then(|model| model.get("type")).and_then(Value::as_str).unwrap_or("special");
                self.builder.problems.push(format!("The \"{special}\" special item model cannot be shown yet"));
            }
            _ => {}
        }
    }
}

fn turn(degrees: Vec3) -> Mat4 {
    Mat4::from_rotation_x(degrees.x.to_radians()) * Mat4::from_rotation_y(degrees.y.to_radians()) * Mat4::from_rotation_z(degrees.z.to_radians())
}

fn rotation(value: &Value) -> Mat4 {
    match value {
        Value::Array(list) if list.first().is_some_and(Value::is_object) => list.iter().map(rotation).product(),
        Value::Array(list) if list.len() == 4 => Mat4::from_quat(Quat::from_array(floats(Some(value), [0.0, 0.0, 0.0, 1.0])).normalize()),
        Value::Array(_) => turn(triple(Some(value), Vec3::ZERO)),
        _ => turn(Vec3::from_array(["x", "y", "z"].map(|axis| number(value, axis, 0.0)))),
    }
}

fn root_transform(value: &Value) -> Mat4 {
    if let Some(rows) = value.get("matrix").unwrap_or(value).as_array() {
        let row = |at: usize, default: [f32; 4]| floats(rows.get(at), default);
        let mut matrix = Mat4::from_cols_array_2d(&[row(0, [1.0, 0.0, 0.0, 0.0]), row(1, [0.0, 1.0, 0.0, 0.0]), row(2, [0.0, 0.0, 1.0, 0.0]), [0.0, 0.0, 0.0, 1.0]]).transpose();
        matrix.w_axis = (matrix.w_axis.truncate() * 16.0).extend(1.0);
        return matrix;
    }
    let turned = |names: [&str; 2]| names.iter().find_map(|name| value.get(*name)).map_or(Mat4::IDENTITY, rotation);
    let scale = match value.get("scale") {
        Some(Value::Number(scale)) => Vec3::splat(scale.as_f64().unwrap_or(1.0) as f32),
        scale => triple(scale, Vec3::ONE),
    };
    let origin = match value.get("origin") {
        Some(Value::String(origin)) if origin == "center" => Vec3::splat(8.0),
        Some(Value::String(origin)) if origin == "corner" => Vec3::ZERO,
        origin => triple(origin, Vec3::ONE) * 16.0,
    };
    let moved = Mat4::from_translation(origin + triple(value.get("translation"), Vec3::ZERO) * 16.0);
    moved * turned(["rotation", "left_rotation"]) * Mat4::from_scale(scale) * turned(["right_rotation", "post-rotation"]) * Mat4::from_translation(-origin)
}

fn display_matrix(gui: Option<&Value>) -> Mat4 {
    let Some(gui) = gui else { return Mat4::IDENTITY };
    let translation = triple(gui.get("translation"), Vec3::ZERO).clamp(Vec3::splat(-80.0), Vec3::splat(80.0));
    let scale = triple(gui.get("scale"), Vec3::ONE).clamp(Vec3::splat(-4.0), Vec3::splat(4.0));
    Mat4::from_translation(translation) * turn(triple(gui.get("rotation"), Vec3::ZERO)) * Mat4::from_scale(scale)
}

fn flat_plane_yaws(elements: &[Value]) -> Option<Vec<f32>> {
    if elements.len() < 2 {
        return None;
    }
    let mut yaws: Vec<f32> = Vec::new();
    for element in elements {
        let yaw = match element.get("rotation").filter(|rotation| rotation.is_object()) {
            None => 0.0,
            Some(rotation) => match rotation.get("axis").and_then(Value::as_str) {
                Some("y") => rotation.get("angle").and_then(Value::as_f64)? as f32,
                Some(_) => return None,
                None if number(rotation, "x", 0.0) != 0.0 || number(rotation, "z", 0.0) != 0.0 => return None,
                None => number(rotation, "y", 0.0),
            },
        };
        let (from, to) = (triple(element.get("from"), Vec3::ZERO), triple(element.get("to"), Vec3::splat(16.0)));
        let (flat_x, flat_z) = (to.x == from.x, to.z == from.z);
        if to.y == from.y || flat_x == flat_z {
            return None;
        }
        let yaw = ((if flat_x { 90.0 } else { 0.0 } + yaw) % 180.0 + 180.0) % 180.0;
        if !yaws.contains(&yaw) {
            yaws.push(yaw);
        }
    }
    (yaws.len() >= 2 && yaws.iter().all(|yaw| ((yaw - yaws[0]) % 90.0 + 90.0) % 90.0 == 0.0)).then_some(yaws)
}

fn shade_override(element: &Value) -> Option<Vec3> {
    let direction = match element.get("shade_direction_override").and_then(Value::as_str) {
        Some(direction) => direction,
        None if flag(element, "shade") == Some(false) => "up",
        None => return None,
    };
    FACES.contains(&direction).then(|| facing(direction))
}

fn in_view(view: Mat4, normal: Vec3) -> Vec3 {
    (Mat3::from_mat4(view).inverse().transpose() * normal).normalize_or_zero()
}

fn lighting(normal: Vec3, shade: Option<Vec3>, gui: Option<(Mat4, Kind)>) -> (Vec3, Vec3) {
    match gui {
        Some((_, Kind::Block)) => (shade.unwrap_or(normal), Vec3::ZERO),
        Some((view, Kind::Item)) => (in_view(view, normal), Vec3::ZERO),
        Some((view, _)) => (shade.unwrap_or_else(|| in_view(view, normal)), Vec3::ZERO),
        None => (normal, shade.unwrap_or_default()),
    }
}

fn shows_in_gui(when: Option<&Value>) -> bool {
    match when {
        Some(Value::String(context)) => context.trim_start_matches("minecraft:") == "gui",
        Some(Value::Array(contexts)) => contexts.iter().any(|context| shows_in_gui(Some(context))),
        _ => false,
    }
}

fn state_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn wildcard(pattern: &str, name: &str) -> bool {
    let pieces: Vec<&str> = pattern.split('*').collect();
    let [first, .., last] = pieces.as_slice() else { return pattern == name };
    if name.len() < first.len() + last.len() || !name.starts_with(first) || !name.ends_with(last) {
        return false;
    }
    let mut rest = &name[first.len()..name.len() - last.len()];
    for middle in &pieces[1..pieces.len() - 1] {
        match rest.find(middle) {
            Some(at) => rest = &rest[at + middle.len()..],
            None => return false,
        }
    }
    true
}

fn default_state(block: &str) -> HashMap<String, Vec<String>> {
    let layers = &*STATE_LAYERS;
    let ranked = |value: &Value| match value {
        Value::Array(list) => list.iter().map(state_text).collect(),
        other => vec![state_text(other)],
    };
    let mut state = HashMap::new();
    for layer in layers {
        let rule = layer.get("blocks").and_then(Value::as_array).into_iter().flatten().find(|rule| rule.get("match").and_then(Value::as_str).is_some_and(|patterns| patterns.split('|').any(|pattern| wildcard(pattern, block))));
        for (key, value) in rule.and_then(|rule| rule.get("defaults")).and_then(Value::as_object).into_iter().flatten() {
            state.entry(key.clone()).or_insert_with(|| ranked(value));
        }
    }
    for layer in layers {
        for (key, value) in layer.get("properties").and_then(Value::as_object).into_iter().flatten() {
            state.entry(key.clone()).or_insert_with(|| ranked(value));
        }
    }
    state
}

struct Judged {
    score: f32,
    matched: bool,
    values: Vec<(String, String)>,
}

fn judge(when: &Value, state: &HashMap<String, Vec<String>>, ranges: &mut Vec<String>) -> Judged {
    let group = when.get("OR").or_else(|| when.get("AND")).and_then(Value::as_array);
    let Some(group) = group else {
        let mut score = 0.0;
        let mut matched = true;
        for (key, value) in when.as_object().into_iter().flatten() {
            let allowed = state_text(value);
            let allowed: Vec<&str> = allowed.split('|').collect();
            let none = vec!["none".to_string()];
            let actual = state.get(key).unwrap_or(&none);
            if actual.len() > 1 && !ranges.contains(key) {
                ranges.push(key.clone());
            }
            match actual.iter().position(|value| allowed.contains(&value.as_str())) {
                Some(index) => score += (actual.len() - index) as f32,
                None => matched = false,
            }
        }
        let values = if matched { when.as_object().into_iter().flatten().map(|(key, value)| (key.clone(), state_text(value))).collect() } else { Vec::new() };
        return Judged { score, matched, values };
    };
    let any = when.get("OR").is_some();
    let mut judged = Judged { score: 0.0, matched: !any, values: Vec::new() };
    for condition in group {
        let inner = judge(condition, state, ranges);
        judged.score += inner.score;
        if inner.matched {
            judged.values.extend(inner.values);
        }
        if any == inner.matched {
            judged.matched = inner.matched;
            break;
        }
    }
    judged
}

fn blockstate_models(json: &Value, block: &str) -> Vec<(Value, bool, Vec3)> {
    let mut state = default_state(block);
    let mut chosen: Vec<&Value> = Vec::new();
    if let Some(variants) = json.get("variants").and_then(Value::as_object) {
        let score = |key: &str| -> f32 {
            if key.is_empty() {
                return 0.1;
            }
            key.split(',')
                .filter_map(|part| {
                    let (key, value) = part.trim().split_once('=')?;
                    let actual = state.get(key)?;
                    Some((actual.len() - actual.iter().position(|known| known == value)?) as f32)
                })
                .sum()
        };
        let mut best: Option<(f32, &Value)> = None;
        for (key, value) in variants {
            let Some(choice) = first_choice(value) else { continue };
            let score = score(key);
            if best.is_none_or(|(top, _)| score > top) {
                best = Some((score, choice));
            }
        }
        chosen.extend(best.map(|(_, choice)| choice));
    } else if let Some(parts) = json.get("multipart").and_then(Value::as_array) {
        let mut fallback = HashMap::new();
        for when in parts.iter().filter_map(|part| part.get("when")) {
            first_values(when, &mut fallback);
        }
        for (key, value) in fallback {
            state.entry(key).or_insert_with(|| vec![value]);
        }
        let mut ranges = Vec::new();
        let mut judged: Vec<(Judged, usize)> = parts.iter().enumerate().map(|(index, part)| (part.get("when").map_or(Judged { score: 0.0, matched: true, values: Vec::new() }, |when| judge(when, &state, &mut ranges)), index)).filter(|(judged, _)| judged.matched).collect();
        judged.sort_by(|(a, first), (b, second)| b.score.total_cmp(&a.score).then(first.cmp(second)));
        let mut used: HashMap<String, String> = HashMap::new();
        for (judged, index) in judged {
            if judged.values.iter().any(|(key, value)| used.get(key).is_some_and(|known| known != value)) {
                continue;
            }
            for (key, value) in &judged.values {
                if ranges.contains(key) {
                    used.insert(key.clone(), value.clone());
                }
            }
            chosen.extend(parts[index].get("apply").and_then(first_choice));
        }
    }
    chosen
        .into_iter()
        .filter_map(|variant| {
            let model = variant.get("model")?.clone();
            let rotation = Vec3::new(number(variant, "x", 0.0), number(variant, "y", 0.0), number(variant, "z", 0.0));
            Some((model, flag(variant, "uvlock") == Some(true), rotation))
        })
        .collect()
}

pub fn read(text: &str, path: Option<&Path>) -> Result<File> {
    let json: Value = serde_json::from_str(text)?;
    let Some(kind) = json.as_object().and_then(shape) else { bail!("this JSON file is not a Minecraft model") };
    let name = path.and_then(Path::file_stem).map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
    let root = Mat4::from_rotation_y(std::f32::consts::PI) * Mat4::from_scale(Vec3::splat(1.0 / 16.0));
    let mut load = Load {
        assets: Assets::new(path),
        builder: Builder::new(path.and_then(Path::parent), root),
        sprites: HashMap::new(),
        pixels: HashMap::new(),
        materials: HashMap::new(),
        parts: BTreeMap::new(),
        gui_parts: BTreeMap::new(),
        gui_light: None,
        missing_image: None,
        flipbooks: HashMap::new(),
        objs: HashMap::new(),
    };
    let mut placed = Vec::new();
    let mut gui_placed = Vec::new();
    match kind {
        Shape::Model => {
            let tints = load.block_tints(&name, false);
            let in_blocks = path.is_some_and(|path| path.components().map(|part| part.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>().windows(2).any(|pair| pair == ["models", "block"]));
            let kind = if in_blocks { Kind::BlockModel } else { Kind::Model };
            placed.push(Placed { kind, model: json, block: Vec3::ZERO, uvlock: false, transform: None, tints });
        }
        Shape::Blockstate => {
            let tints = load.block_tints(&name, false);
            for (model, uvlock, block) in blockstate_models(&json, &name) {
                placed.push(Placed { kind: Kind::Block, model, block, uvlock, transform: None, tints: tints.clone() });
            }
        }
        Shape::Item => {
            let definition = json.get("model").cloned().unwrap_or_default();
            load.item_models(&definition, None, 0, &mut placed, false);
            load.item_models(&definition, None, 0, &mut gui_placed, true);
        }
    }
    if kind != Shape::Item {
        let tints = load.block_tints(&name, true);
        gui_placed = placed.iter().map(|placed| Placed { tints: tints.clone(), ..placed.clone() }).collect();
    }
    for placed in &placed {
        load.place(placed, false);
    }
    if load.parts.is_empty() {
        for placed in &gui_placed {
            load.place(placed, false);
        }
    }
    let problems = load.builder.problems.clone();
    for placed in &gui_placed {
        load.place(placed, true);
    }
    load.builder.problems = problems;
    let parts: Vec<Part> = std::mem::take(&mut load.parts).into_values().collect();
    ensure!(!parts.is_empty(), "{}", load.builder.problems.first().cloned().unwrap_or_else(|| "this Minecraft model has no faces to show".into()));
    load.builder.show(0, parts);
    let gui_parts: Vec<Part> = std::mem::take(&mut load.gui_parts).into_values().collect();
    load.builder.gui(gui_parts, load.gui_light.unwrap_or(GuiLight::Side));
    Ok(load.builder.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn frames(size: Vec2, animation: Value) -> Vec<[f32; 3]> {
        let number = |value: &Value| value.as_f64().unwrap() as f32;
        flipbook(size, frame_size(size, &animation), &animation).iter().map(|frame| [number(&frame[0]), number(&frame[1]), number(&frame[2])]).collect()
    }

    #[test]
    fn frames_default_to_squares_down_the_strip() {
        assert_eq!(frames(Vec2::new(16.0, 64.0), json!({})), [[0.0, 0.0, 0.05], [0.0, 0.25, 0.05], [0.0, 0.5, 0.05], [0.0, 0.75, 0.05]]);
    }

    #[test]
    fn frame_lists_keep_their_order_and_times() {
        let animation = json!({ "frametime": 3, "frames": [{ "index": 2, "time": 10 }, 1, 9] });
        assert_eq!(frames(Vec2::new(16.0, 48.0), animation), [[0.0, 2.0 / 3.0, 0.5], [0.0, 1.0 / 3.0, 0.15]]);
    }

    #[test]
    fn wide_sheets_read_frames_across_rows() {
        let animation = json!({ "width": 16, "height": 16 });
        assert_eq!(frame_size(Vec2::new(32.0, 32.0), &animation), Vec2::splat(16.0));
        assert_eq!(frames(Vec2::new(32.0, 32.0), animation), [[0.0, 0.0, 0.05], [0.5, 0.0, 0.05], [0.0, 0.5, 0.05], [0.5, 0.5, 0.05]]);
    }

    #[test]
    fn flat_planes_are_found_only_when_every_element_is_one() {
        let plane = |from: [f32; 3], to: [f32; 3], rotation: Value| json!({ "from": from, "to": to, "rotation": rotation });
        let y45 = json!({ "axis": "y", "angle": 45 });
        let cross = [plane([0.8, 0.0, 8.0], [15.2, 16.0, 8.0], y45.clone()), plane([8.0, 0.0, 0.8], [8.0, 16.0, 15.2], y45.clone())];
        assert_eq!(flat_plane_yaws(&cross), Some(vec![45.0, 135.0]));
        assert_eq!(flat_plane_yaws(&cross[..1]), None);
        let tilted = [cross[0].clone(), plane([8.0, 0.0, 0.8], [8.0, 16.0, 15.2], json!({ "axis": "x", "angle": 22.5 }))];
        assert_eq!(flat_plane_yaws(&tilted), None);
        let boxed = [cross[0].clone(), plane([0.0, 0.0, 0.0], [16.0, 16.0, 16.0], Value::Null)];
        assert_eq!(flat_plane_yaws(&boxed), None);
        let parallel = [cross[0].clone(), plane([0.0, 0.0, 4.0], [16.0, 16.0, 4.0], y45)];
        assert_eq!(flat_plane_yaws(&parallel), None);
    }

    #[test]
    fn gui_contexts_and_shade_directions() {
        assert!(shows_in_gui(Some(&json!("gui"))) && shows_in_gui(Some(&json!("minecraft:gui"))) && shows_in_gui(Some(&json!(["ground", "gui"]))));
        assert!(!shows_in_gui(Some(&json!("ground"))) && !shows_in_gui(None));
        assert_eq!(shade_override(&json!({ "shade": false })), Some(Vec3::Y));
        assert_eq!(shade_override(&json!({ "shade_direction_override": "north", "shade": false })), Some(Vec3::NEG_Z));
        assert_eq!(shade_override(&json!({ "shade_direction_override": "sideways" })), None);
        assert_eq!(shade_override(&json!({ "shade": true })), None);
    }
}
