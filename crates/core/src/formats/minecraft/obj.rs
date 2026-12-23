use super::java::loader_name;
use anyhow::{Context, Result};
use glam::{Vec2, Vec3};
use serde_json::{Map, Value};
use std::collections::HashMap;

const DEFAULT_UVS: [Vec2; 4] = [Vec2::ZERO, Vec2::Y, Vec2::ONE, Vec2::X];

pub(super) struct Settings {
    pub model: String,
    pub library: Option<String>,
    pub flip: bool,
    pub shaded: bool,
    pub emissive: bool,
    pub visibility: Map<String, Value>,
}

impl Settings {
    pub(super) fn new(layer: &Map<String, Value>, visibility: Map<String, Value>) -> Self {
        let find = |names: [&str; 3]| names.iter().find_map(|name| layer.get(*name));
        let switch = |names: [&str; 3], default: bool| find(names).and_then(Value::as_bool).unwrap_or(default);
        Self {
            model: layer.get("model").and_then(Value::as_str).unwrap_or_default().to_string(),
            library: find(["mtl_override", "materialLibraryOverride", "mtlOverride"]).and_then(Value::as_str).map(str::to_string),
            flip: switch(["flip_v", "flip-v", "flipV"], loader_name(layer) == Some("porting_lib:obj")),
            shaded: switch(["shade_quads", "diffuseLighting", "shadeQuads"], true),
            emissive: switch(["emissive_ambient", "ambientToFullbright", "emissiveAmbient"], true),
            visibility,
        }
    }

    pub(super) fn shows(&self, mesh: &Mesh) -> bool {
        let hidden = |name: &str| self.visibility.get(name).and_then(Value::as_bool) == Some(false);
        !hidden(&mesh.group) && !mesh.object.as_deref().is_some_and(hidden)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Corner {
    pub position: Vec3,
    pub normal: Vec3,
    pub uv: Vec2,
}

pub(super) struct Mesh {
    pub group: String,
    pub object: Option<String>,
    pub material: String,
    pub faces: Vec<Vec<Corner>>,
}

pub(super) struct Material {
    pub texture: Option<String>,
    pub color: [f32; 3],
    pub glows: bool,
    pub tint: Option<usize>,
}

#[derive(Default)]
pub(super) struct Model {
    pub meshes: Vec<Mesh>,
    pub libraries: Vec<String>,
    pub unpainted: bool,
}

fn lines(text: &str) -> Vec<Vec<String>> {
    let joined = text.replace("\\\r\n", " ").replace("\\\n", " ");
    joined.lines().filter(|line| !line.starts_with('#')).map(|line| line.split_whitespace().map(str::to_string).collect::<Vec<_>>()).filter(|words| !words.is_empty()).collect()
}

fn numbers<const N: usize>(words: &[String], default: [f32; N]) -> [f32; N] {
    std::array::from_fn(|at| words.get(at + 1).and_then(|word| word.parse().ok()).unwrap_or(default[at]))
}

fn pick<T: Copy>(list: &[T], word: Option<&str>) -> Result<Option<T>> {
    let Some(word) = word.filter(|word| !word.is_empty()) else { return Ok(None) };
    let at: i64 = word.parse().with_context(|| format!("\"{word}\" is not a number"))?;
    let index = if at < 0 { list.len() as i64 + at } else { at - 1 };
    usize::try_from(index).ok().and_then(|index| list.get(index)).copied().map(Some).with_context(|| format!("a face uses point {at}, which does not exist"))
}

pub(super) fn read(text: &str) -> Result<Model> {
    let mut model = Model::default();
    let (mut positions, mut uvs, mut normals) = (Vec::new(), Vec::new(), Vec::new());
    let (mut group, mut object, mut material): (Option<String>, Option<String>, Option<String>) = (None, None, None);
    let mut objects_hold_groups = false;
    let mut fresh = true;
    for words in lines(text) {
        let name = words[1..].join(" ");
        match words[0].as_str() {
            "mtllib" => model.libraries.extend(words.get(1).cloned()),
            "usemtl" => {
                fresh |= material.as_ref() != Some(&name);
                material = Some(name);
            }
            "v" => {
                let [x, y, z, w] = numbers(&words, [0.0, 0.0, 0.0, 1.0]);
                positions.push(Vec3::new(x, y, z) / w);
            }
            "vt" => uvs.push(Vec2::from_array(numbers(&words, [0.0; 2]))),
            "vn" => normals.push(Vec3::from_array(numbers(&words, [0.0; 3]))),
            "o" | "g" => {
                let name = words.get(1).cloned().unwrap_or_default();
                let outer = if words[0] == "o" { objects_hold_groups || group.is_none() } else { !objects_hold_groups };
                if outer {
                    objects_hold_groups |= words[0] == "o";
                    group = Some(name);
                    object = None;
                } else {
                    object = Some(format!("{}/{name}", group.as_deref().unwrap_or_default()));
                }
                fresh = true;
            }
            "f" => {
                let Some(material) = &material else {
                    model.unpainted = true;
                    continue;
                };
                let mut corners = Vec::new();
                let mut flat = false;
                // The loaders only bake the first four corners of a face
                for (word, default) in words[1..].iter().zip(DEFAULT_UVS) {
                    let mut parts = word.split('/');
                    let position = pick(&positions, parts.next())?.context("a face has a corner with no position")?;
                    let uv = pick(&uvs, parts.next())?.unwrap_or(default);
                    let normal = pick(&normals, parts.next())?;
                    flat |= normal.is_none();
                    corners.push(Corner { position, normal: normal.unwrap_or_default(), uv });
                }
                let [a, b, c, ..] = corners[..] else { continue };
                if flat {
                    let normal = (b.position - a.position).cross(c.position - a.position).normalize_or_zero();
                    corners.iter_mut().for_each(|corner| corner.normal = normal);
                }
                if fresh {
                    model.meshes.push(Mesh { group: group.clone().unwrap_or_default(), object: object.clone(), material: material.clone(), faces: Vec::new() });
                    fresh = false;
                }
                model.meshes.last_mut().context("a face has no mesh")?.faces.push(corners);
            }
            _ => {}
        }
    }
    Ok(model)
}

fn texture_id(name: &str) -> String {
    let path = name.replace('\\', "/");
    let Some(stem) = path.strip_suffix(".png") else { return name.to_string() };
    match stem.rsplit_once("assets/").and_then(|(_, inside)| inside.split_once("/textures/")) {
        Some((namespace, path)) => format!("{namespace}:{path}"),
        None => stem.to_string(),
    }
}

pub(super) fn read_library(text: &str, materials: &mut HashMap<String, Material>) {
    let mut name = None;
    for words in lines(text) {
        if words[0] == "newmtl" {
            let new = words[1..].join(" ");
            materials.insert(new.clone(), Material { texture: None, color: [1.0; 3], glows: false, tint: None });
            name = Some(new);
            continue;
        }
        let Some(material) = name.as_ref().and_then(|name| materials.get_mut(name)) else { continue };
        match words[0].as_str() {
            "Ka" => material.glows = numbers(&words, [0.0; 3]).iter().sum::<f32>() * 5.0 >= 1.0,
            "Kd" => material.color = numbers(&words, [0.0; 3]),
            "map_Kd" => material.texture = words.last().map(|name| texture_id(name)),
            "forge_TintIndex" | "neoforge_TintIndex" | "porting_lib_TintIndex" => material.tint = words.get(1).and_then(|index| index.parse().ok()),
            _ => {}
        }
    }
}
