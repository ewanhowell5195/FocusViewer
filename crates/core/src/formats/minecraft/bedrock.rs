use crate::formats::bbmodel::{FACES, Project};
use crate::formats::{flag, list, pack_root, text, triple};
use crate::gltf::File;
use anyhow::{Context, Result, ensure};
use glam::{Vec2, Vec3};
use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::SystemTime;

const DEEPEST: usize = 64;
const GAP: f32 = 8.0;
const LISTED_MISSING: usize = 3;
const ENTITY_FOLDERS: [&str; 2] = ["entity", "attachables"];
const IMAGE_EXTENSIONS: [&str; 2] = ["png", "tga"];
const KNOWN_TEXTURES: [(&str, &str); 11] = [
    ("llamaspit", "llama/spit"),
    ("llama", "llama/llama_creamy"),
    ("dragon", "dragon/dragon"),
    ("ghast", "ghast/ghast"),
    ("slime", "slime/slime"),
    ("fishing_hook", "fishhook"),
    ("ravager", "illager/ravager"),
    ("bee", "bee/bee"),
    ("fox", "fox/fox"),
    ("shield", "shield"),
    ("shulker_bullet", "shulker/spark"),
];

pub fn lenient(text: &str) -> Option<Value> {
    lenient_as(text)
}

fn lenient_as<T: serde::de::DeserializeOwned>(text: &str) -> Option<T> {
    serde_json::from_str(text).ok().or_else(|| serde_json::from_str(&uncomment(text)).ok())
}

#[derive(Default)]
struct Ordered(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for Ordered {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct Pairs;
        impl<'de> Visitor<'de> for Pairs {
            type Value = Ordered;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Ordered, A::Error> {
                let mut pairs = Vec::new();
                while let Some(pair) = map.next_entry()? {
                    pairs.push(pair);
                }
                Ok(Ordered(pairs))
            }
        }
        deserializer.deserialize_map(Pairs)
    }
}

#[derive(Deserialize)]
struct EntityFile {
    #[serde(rename = "minecraft:client_entity", alias = "minecraft:attachable")]
    main: Option<EntityMain>,
}

#[derive(Deserialize)]
struct EntityMain {
    description: EntityDescription,
}

#[derive(Deserialize)]
struct EntityDescription {
    #[serde(default)]
    geometry: Ordered,
    #[serde(default)]
    textures: Ordered,
}

fn uncomment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    while let Some(letter) = chars.next() {
        if quoted {
            out.push(letter);
            match letter {
                '\\' => out.extend(chars.next()),
                '"' => quoted = false,
                _ => {}
            }
            continue;
        }
        match (letter, chars.peek()) {
            ('"', _) => {
                quoted = true;
                out.push(letter);
            }
            ('/', Some('/')) => {
                while chars.next_if(|next| *next != '\n').is_some() {}
            }
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for next in chars.by_ref() {
                    if last == '*' && next == '/' {
                        break;
                    }
                    last = next;
                }
            }
            _ => out.push(letter),
        }
    }
    out
}

pub fn recognises(value: &Value) -> bool {
    let Some(object) = value.as_object() else { return false };
    object.get("minecraft:geometry").is_some_and(Value::is_array) || object.iter().any(|(key, body)| key.starts_with("geometry.") && body.is_object())
}

struct Geometry {
    name: String,
    parent: Option<String>,
    body: Value,
}

fn short(name: &str) -> String {
    name.trim().trim_start_matches("geometry.").to_string()
}

fn named(identifier: &str, body: &Value) -> Geometry {
    let (name, parent) = match identifier.split_once(':') {
        Some((name, parent)) => (short(name), Some(short(parent))),
        None => (short(identifier), None),
    };
    Geometry { name, parent, body: body.clone() }
}

fn geometries(top: &Ordered) -> Vec<Geometry> {
    if let Some(list) = top.0.iter().find(|(key, _)| key == "minecraft:geometry").and_then(|(_, list)| list.as_array()) {
        return list.iter().map(|body| named(body.pointer("/description/identifier").and_then(Value::as_str).unwrap_or_default(), body)).collect();
    }
    top.0.iter().filter(|(key, body)| key.starts_with("geometry.") && body.is_object()).map(|(key, body)| named(key, body)).collect()
}

fn pair(value: Option<&Value>) -> Option<Vec2> {
    let list = value?.as_array()?;
    Some(Vec2::new(list.first()?.as_f64()? as f32, list.get(1).and_then(Value::as_f64).unwrap_or(0.0) as f32))
}

fn mirrored(point: Vec3, shift: f32) -> [f32; 3] {
    [shift - point.x, point.y, point.z]
}

fn turned(value: Option<&Value>) -> [f32; 3] {
    let rotation = triple(value, Vec3::ZERO);
    [-rotation.x, -rotation.y, rotation.z]
}

fn bone_name(bone: &Value) -> String {
    bone.get("name").and_then(Value::as_str).unwrap_or_default().to_ascii_lowercase()
}

fn texture_size(geometry: &Geometry) -> Option<Vec2> {
    let body = &geometry.body;
    let side = |modern: &str, legacy: &str| body.pointer(&format!("/description/{modern}")).or(body.get(legacy)).and_then(Value::as_f64).map(|side| side as f32);
    match (side("texture_width", "texturewidth"), side("texture_height", "textureheight")) {
        (None, None) => None,
        (width, height) => Some(Vec2::new(width.unwrap_or(64.0), height.unwrap_or(64.0))),
    }
}

fn resolved(geometry: &Geometry, all: &[Geometry], depth: usize) -> Result<(Vec<Value>, Option<Vec2>)> {
    ensure!(depth < DEEPEST, "the model's parent geometries loop or are nested too deeply");
    let (mut bones, mut size) = match geometry.parent.as_ref().and_then(|parent| all.iter().find(|other| other.name == *parent)) {
        Some(parent) => resolved(parent, all, depth + 1)?,
        None => (Vec::new(), None),
    };
    for bone in list(&geometry.body, "bones") {
        match bones.iter().position(|known| bone_name(known) == bone_name(bone)) {
            Some(at) => bones[at] = bone.clone(),
            None => bones.push(bone.clone()),
        }
    }
    size = texture_size(geometry).or(size);
    Ok((bones, size))
}

fn width(bones: &[Value]) -> Option<(f32, f32)> {
    bones
        .iter()
        .flat_map(|bone| list(bone, "cubes").iter().map(move |cube| (bone, cube)))
        .map(|(bone, cube)| {
            let (origin, size) = (triple(cube.get("origin"), Vec3::ZERO), triple(cube.get("size"), Vec3::ZERO));
            let inflate = cube.get("inflate").or(bone.get("inflate")).and_then(Value::as_f64).unwrap_or(0.0) as f32;
            (-(origin.x + size.x) - inflate, -origin.x + inflate)
        })
        .reduce(|(low, high), (left, right)| (low.min(left), high.max(right)))
}

fn face_size(face: &str, size: Vec3) -> Vec2 {
    match face {
        "east" | "west" => Vec2::new(size.z, size.y),
        "up" | "down" => Vec2::new(size.x, size.z),
        _ => Vec2::new(size.x, size.y),
    }
}

fn painted(mut face: Value, texture: Option<usize>) -> Value {
    if let Some(index) = texture {
        face["texture"] = index.into();
    }
    face
}

fn image_size(bytes: &[u8]) -> Option<Vec2> {
    let side = |at: usize, big: bool| -> Option<f32> {
        let raw: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
        Some(if big { u32::from_be_bytes(raw) } else { u32::from_le_bytes(raw) & 0xffff } as f32)
    };
    let (width, height) = if bytes.starts_with(b"\x89PNG") { (side(16, true)?, side(20, true)?) } else { (side(12, false)?, side(14, false)?) };
    (width > 0.0 && height > 0.0).then_some(Vec2::new(width, height))
}

fn element(project: &mut Project, cube: &Value, bone: &Value, shift: f32, texture: Option<usize>, color: usize) -> Value {
    let (origin, size) = (triple(cube.get("origin"), Vec3::ZERO), triple(cube.get("size"), Vec3::ZERO));
    let from = Vec3::new(shift - (origin.x + size.x), origin.y, origin.z);
    let to = from + size;
    let pivot = cube.get("pivot").map_or(((from + to) / 2.0).to_array(), |pivot| mirrored(triple(Some(pivot), Vec3::ZERO), shift));
    let inflate = cube.get("inflate").or(bone.get("inflate")).and_then(Value::as_f64).unwrap_or(0.0);
    let mirror = flag(cube, "mirror").unwrap_or(flag(bone, "mirror") == Some(true));
    let mut element = json!({ "from": from.to_array(), "to": to.to_array(), "origin": pivot, "rotation": turned(cube.get("rotation")), "inflate": inflate, "mirror_uv": mirror, "color": color });
    let faces: Map<String, Value> = match cube.get("uv") {
        Some(Value::Object(sides)) => {
            element["box_uv"] = false.into();
            FACES
                .iter()
                .map(|face| {
                    let side = sides.get(*face).filter(|side| side.get("uv").is_some());
                    let value = side.map_or_else(
                        || json!({ "texture": null }),
                        |side| {
                            let at = pair(side.get("uv")).unwrap_or_default();
                            let span = pair(side.get("uv_size")).unwrap_or_else(|| face_size(face, size));
                            let mut uv = [at.x, at.y, at.x + span.x, at.y + span.y];
                            if matches!(*face, "up" | "down") {
                                uv = [uv[2], uv[3], uv[0], uv[1]];
                            }
                            painted(json!({ "uv": uv, "rotation": side.get("uv_rotation").and_then(Value::as_f64).unwrap_or(0.0) }), texture)
                        },
                    );
                    (face.to_string(), value)
                })
                .collect()
        }
        offset => {
            element["box_uv"] = true.into();
            element["uv_offset"] = pair(offset).unwrap_or_default().to_array().into();
            FACES.iter().map(|face| (face.to_string(), painted(json!({}), texture))).collect()
        }
    };
    element["faces"] = Value::Object(faces);
    project.cube(element)
}

fn group(project: &mut Project, index: usize, tree: &Tree, shift: f32, texture: Option<usize>, depth: usize) -> Result<Value> {
    ensure!(depth < DEEPEST, "the model's bones are nested too deeply");
    let bone = &tree.bones[index];
    let name = bone.get("name").and_then(Value::as_str).unwrap_or("bone");
    let origin = mirrored(triple(bone.get("pivot"), Vec3::ZERO), shift);
    let uuid = project.group_uuid();
    let mut children: Vec<Value> = Vec::new();
    if flag(bone, "neverRender") != Some(true) {
        let cubes: Vec<Value> = list(bone, "cubes").iter().map(|cube| element(project, cube, bone, shift, texture, index)).collect();
        match bone.get("bind_pose_rotation") {
            Some(pose) if !cubes.is_empty() => {
                let uuid = project.group_uuid();
                children.push(json!({ "name": format!("{name}_bind_pose"), "uuid": uuid, "origin": origin, "rotation": turned(Some(pose)), "children": cubes }));
            }
            _ => children.extend(cubes),
        }
    }
    for child in &tree.children[index] {
        children.push(group(project, *child, tree, shift, texture, depth + 1)?);
    }
    Ok(json!({ "name": name, "uuid": uuid, "origin": origin, "rotation": turned(bone.get("rotation")), "children": children }))
}

struct Tree {
    bones: Vec<Value>,
    children: Vec<Vec<usize>>,
    roots: Vec<usize>,
}

impl Tree {
    fn new(bones: Vec<Value>) -> Self {
        let names: HashMap<String, usize> = bones.iter().enumerate().map(|(index, bone)| (bone_name(bone), index)).collect();
        let mut children = vec![Vec::new(); bones.len()];
        let mut placed = vec![false; bones.len()];
        for (index, bone) in bones.iter().enumerate() {
            let parent = bone.get("parent").and_then(Value::as_str).and_then(|parent| names.get(&parent.to_ascii_lowercase())).copied();
            if let Some(parent) = parent.filter(|parent| *parent != index) {
                children[parent].push(index);
                placed[index] = true;
            }
        }
        let mut roots: Vec<usize> = (0..bones.len()).filter(|index| !placed[*index]).collect();
        let mut reached = vec![false; bones.len()];
        for root in &roots {
            reach(&children, *root, &mut reached);
        }
        for index in 0..bones.len() {
            if !reached[index] {
                for child in children.iter_mut() {
                    child.retain(|known| *known != index);
                }
                roots.push(index);
                reach(&children, index, &mut reached);
            }
        }
        Self { bones, children, roots }
    }
}

fn reach(children: &[Vec<usize>], from: usize, reached: &mut [bool]) {
    let mut stack = vec![from];
    while let Some(index) = stack.pop() {
        if !reached[index] {
            reached[index] = true;
            stack.extend(&children[index]);
        }
    }
}

#[derive(Clone)]
struct Link {
    texture: String,
    file: PathBuf,
}

type Index = HashMap<String, Vec<Link>>;
type Signature = Vec<(PathBuf, Option<SystemTime>)>;
type Indexes = HashMap<PathBuf, (Signature, Arc<Index>)>;

static INDEXES: LazyLock<Mutex<Indexes>> = LazyLock::new(Default::default);

fn entity_index(root: &Path) -> Arc<Index> {
    let mut files = Vec::new();
    for folder in ENTITY_FOLDERS {
        json_files(&root.join(folder), 0, &mut files);
    }
    files.sort();
    let signature: Signature = files.iter().map(|file| (file.clone(), std::fs::metadata(file).and_then(|meta| meta.modified()).ok())).collect();
    let mut indexes = INDEXES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((known, index)) = indexes.get(root)
        && *known == signature
    {
        return index.clone();
    }
    let mut index = Index::new();
    for file in files {
        let Some(entity) = std::fs::read(&file).ok().and_then(|bytes| lenient_as::<EntityFile>(&text(&bytes))) else { continue };
        let Some(description) = entity.main.map(|main| main.description) else { continue };
        let Some(texture) = chosen_texture(&description.textures) else { continue };
        for geometry in description.geometry.0.iter().filter_map(|(_, value)| value.as_str()) {
            index.entry(short(geometry)).or_default().push(Link { texture: texture.clone(), file: file.clone() });
        }
    }
    let index = Arc::new(index);
    indexes.insert(root.to_path_buf(), (signature, index.clone()));
    index
}

struct Pack {
    root: Option<PathBuf>,
    folder: Option<PathBuf>,
    stem: String,
}

fn json_files(folder: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            if depth < DEEPEST {
                json_files(&path, depth + 1, found);
            }
        } else if path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("json")) {
            found.push(path);
        }
    }
}

fn chosen_texture(textures: &Ordered) -> Option<String> {
    let strings = || textures.0.iter().filter_map(|(key, value)| Some((key, value.as_str()?)));
    strings().find(|(key, _)| *key == "default").or_else(|| strings().next()).map(|(_, path)| path.to_string())
}

impl Pack {
    fn new(path: Option<&Path>) -> Self {
        let stem = path.and_then(Path::file_name).map(|name| name.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let stem = stem.trim_end_matches(".json").trim_end_matches(".geo").to_string();
        Self { root: path.and_then(|path| pack_root(path, "models")), folder: path.and_then(Path::parent).map(Path::to_path_buf), stem }
    }

    fn linked(&self, index: &Index, name: &str) -> Option<Link> {
        let links = index.get(name)?;
        let named = |part: &str| links.iter().find(|link| !part.is_empty() && link.file.file_name().is_some_and(|file| file.to_string_lossy().to_ascii_lowercase().contains(part)));
        let mob = name.split('.').next().unwrap_or(name);
        named(&self.stem).or_else(|| named(mob)).or(links.first()).cloned()
    }

    fn terrain_texture(&self, name: &str) -> Option<String> {
        let root = self.root.as_ref()?;
        let value = lenient(&text(&crate::disk::read(root.join("textures").join("terrain_texture.json")).ok()?))?;
        let textures = value.get("texture_data")?.get(name)?.get("textures")?;
        let first = match textures {
            Value::Array(list) => list.first()?,
            other => other,
        };
        first.as_str().or_else(|| first.get("path").and_then(Value::as_str)).map(str::to_string)
    }

    fn image(base: &Path, relative: &str) -> Option<(PathBuf, Vec<u8>)> {
        let relative = relative.trim_start_matches(['/', '\\']);
        let given = Path::new(relative).extension().is_some_and(|extension| IMAGE_EXTENSIONS.iter().any(|known| extension.eq_ignore_ascii_case(known)));
        let names: Vec<String> = if given { vec![relative.to_string()] } else { IMAGE_EXTENSIONS.iter().map(|extension| format!("{relative}.{extension}")).collect() };
        names.into_iter().map(|name| base.join(name)).find_map(|path| crate::disk::read(&path).ok().map(|bytes| (path, bytes)))
    }

    fn texture(&self, name: &str, linked: Option<&String>) -> Option<(String, Vec<u8>)> {
        let mut tries: Vec<(&Path, String)> = Vec::new();
        if let Some(root) = &self.root {
            if let Some(linked) = linked {
                tries.push((root, linked.clone()));
            }
            if let Some(terrain) = self.terrain_texture(name) {
                tries.push((root, terrain));
            }
            let mob = name.split('.').next().unwrap_or(name);
            let known = KNOWN_TEXTURES.iter().find(|(known, _)| *known == mob).map_or(mob, |(_, path)| *path);
            for relative in [format!("textures/blocks/{name}"), format!("textures/entity/{known}"), format!("textures/entity/{mob}/{mob}")] {
                tries.push((root, relative));
            }
        }
        if let Some(folder) = &self.folder {
            tries.push((folder, name.to_string()));
            tries.push((folder, self.stem.clone()));
        }
        tries.into_iter().find_map(|(base, relative)| {
            Self::image(base, &relative).map(|(path, bytes)| {
                let shown = path.strip_prefix(base).map_or_else(|_| path.display().to_string(), |inside| inside.with_extension("").to_string_lossy().replace('\\', "/"));
                (shown, bytes)
            })
        })
    }
}

pub fn read(text: &str, path: Option<&Path>) -> Result<File> {
    let top: Ordered = lenient_as(text).context("the model is not valid JSON")?;
    let all = geometries(&top);
    ensure!(!all.is_empty(), "this Bedrock file has no geometry in it");
    let pack = Pack::new(path);
    let index = pack.root.as_deref().map(entity_index).unwrap_or_default();
    let mut project = Project::default();
    let mut known: HashMap<(String, [u32; 2]), usize> = HashMap::new();
    let mut missing: Vec<String> = Vec::new();
    let mut shapes = Vec::new();
    for geometry in &all {
        let (bones, size) = resolved(geometry, &all, 0)?;
        shapes.push((geometry, bones, size));
    }
    let row = shapes.len() > 1;
    let spans: Vec<(f32, f32)> = shapes.iter().map(|(_, bones, _)| width(bones).unwrap_or((0.0, 0.0))).collect();
    let total = spans.iter().map(|(low, high)| high - low).sum::<f32>() + GAP * (spans.len() - 1) as f32;
    let mut cursor = total / 2.0;
    let mut outliner = Vec::new();
    let mut resolution = None;
    for ((geometry, bones, size), (low, high)) in shapes.into_iter().zip(spans) {
        let shift = if row { cursor - high } else { 0.0 };
        cursor -= high - low + GAP;
        let link = pack.linked(&index, &geometry.name);
        if let Some(link) = &link {
            crate::disk::note(&link.file);
        }
        let found = pack.texture(&geometry.name, link.map(|link| link.texture).as_ref());
        let size = size.or_else(|| found.as_ref().and_then(|(_, bytes)| image_size(bytes))).unwrap_or(Vec2::splat(64.0));
        resolution.get_or_insert(size);
        let texture = match found {
            Some((name, bytes)) => {
                let key = (name.clone(), size.to_array().map(f32::to_bits));
                Some(*known.entry(key).or_insert_with(|| project.texture(name, size, Some(bytes))))
            }
            None => {
                missing.push(format!("geometry.{}", geometry.name));
                None
            }
        };
        let tree = Tree::new(bones);
        for root in tree.roots.clone() {
            outliner.push(group(&mut project, root, &tree, shift, texture, 0)?);
        }
    }
    let mut file = project.build("bedrock_geometry", resolution.unwrap_or(Vec2::splat(64.0)), outliner, path.and_then(Path::parent))?;
    match missing.len() {
        0 => {}
        1 => file.problems.push(format!("No texture was found for \"{}\"", missing[0])),
        count if count <= LISTED_MISSING => file.problems.push(format!("No textures were found for {}", missing.iter().map(|name| format!("\"{name}\"")).collect::<Vec<_>>().join(", "))),
        count => file.problems.push(format!("No textures were found for {count} of the {} models", all.len())),
    }
    Ok(file)
}
