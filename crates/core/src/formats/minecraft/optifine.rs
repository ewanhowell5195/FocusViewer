use super::{Assets, split};
use crate::formats::bbmodel::{Project, texture_uuid};
use crate::formats::{list, number, text, triple};
use crate::gltf::File;
use anyhow::{Context, Result, ensure};
use glam::{Vec2, Vec3};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const DEEPEST: usize = 64;
const ENTITY_TEXTURES: &str = "assets/minecraft/textures/entity";
const DEFAULT_WORDS: [&str; 2] = ["normal", "temperate"];
const KNOWN_TEXTURES: [(&str, &str); 20] = [
    ("player", "player/wide/steve"),
    ("player_slim", "player/slim/steve"),
    ("armor_layer_1", "equipment/humanoid/iron"),
    ("armor_layer_2", "equipment/humanoid_leggings/iron"),
    ("horse_armor", "equipment/horse_body/iron"),
    ("wolf_armor", "equipment/wolf_body/armadillo_scute"),
    ("llama_decor", "equipment/llama_body/white"),
    ("trader_llama", "llama/llama_creamy"),
    ("trader_llama_baby", "llama/llama_creamy_baby"),
    ("trader_llama_decor", "equipment/llama_body/trader_llama"),
    ("trader_llama_baby_decor", "equipment/llama_body/trader_llama_baby"),
    ("raft", "boat/bamboo"),
    ("chest_raft", "chest_boat/bamboo"),
    ("shulker_bullet", "shulker/spark"),
    ("giant", "zombie/zombie"),
    ("wither_skull", "wither/wither"),
    ("lectern_book", "enchantment/enchanting_table_book"),
    ("enchanting_screen_book", "enchantment/enchanting_table_book"),
    ("salmon_large", "fish/salmon"),
    ("salmon_small", "fish/salmon"),
];
const FACES: [(&str, [&str; 2]); 6] = [("north", ["uvNorth", "uvFront"]), ("east", ["uvEast", "uvRight"]), ("south", ["uvSouth", "uvBack"]), ("west", ["uvWest", "uvLeft"]), ("up", ["uvUp", "uvUp"]), ("down", ["uvDown", "uvDown"])];

#[derive(Clone, PartialEq, Eq, Hash)]
enum Place {
    Disk(PathBuf),
    Asset(String),
}

impl Place {
    fn describe(&self) -> String {
        match self {
            Place::Disk(path) => path.display().to_string(),
            Place::Asset(path) => path.clone(),
        }
    }
}

#[derive(Clone)]
struct Paint {
    place: Option<Place>,
    size: Vec2,
}

struct Convert<'a> {
    assets: Assets,
    folder: Option<&'a Path>,
    project: Project,
    known: HashMap<(Place, [u32; 2]), usize>,
    problems: Vec<String>,
}

fn size_of(value: &Value) -> Option<Vec2> {
    let list = value.get("textureSize")?.as_array()?;
    Some(Vec2::new(list.first()?.as_f64()? as f32, list.get(1)?.as_f64()? as f32))
}

fn word_matches(name: &str, word: &str) -> bool {
    name == word || (name == "outer" && matches!(word, "overlay" | "layer")) || (name == "charge" && word == "armor")
}

fn guess(candidates: &[String], name: &str) -> Option<String> {
    let words: Vec<&str> = name.split('_').collect();
    let joined = name.replace('_', "");
    candidates
        .iter()
        .filter_map(|path| {
            let relative = path.strip_prefix(ENTITY_TEXTURES)?.strip_prefix('/')?.strip_suffix(".png")?;
            let mut parts: Vec<&str> = relative.split(['/', '_']).collect();
            parts.dedup();
            let found = words.iter().all(|word| parts.iter().any(|part| word_matches(word, part))) || relative.replace(['_', '/'], "").contains(&joined);
            if !found {
                return None;
            }
            let extras = parts.iter().filter(|part| !DEFAULT_WORDS.contains(part) && !words.iter().any(|word| word_matches(word, part))).count();
            let stem = relative.rsplit('/').next().unwrap_or(relative);
            let named = words.iter().all(|word| stem.split('_').any(|part| word_matches(word, part)));
            Some(((stem != name, !named, extras, relative.len(), relative.to_string()), path))
        })
        .min_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, path)| path.clone())
}

fn resolve_name(candidates: &[String], name: &str) -> Option<String> {
    if let Some((_, path)) = KNOWN_TEXTURES.iter().find(|(known, _)| *known == name) {
        return Some(format!("{ENTITY_TEXTURES}/{path}.png"));
    }
    let exact = format!("{ENTITY_TEXTURES}/{name}/{name}.png");
    if candidates.contains(&exact) { Some(exact) } else { guess(candidates, name) }
}

fn vanilla_texture(candidates: &[String], entity: &str) -> Option<String> {
    let trimmed = entity.trim_end_matches(|letter: char| letter.is_ascii_digit()).trim_end_matches('_');
    if trimmed.rsplit('_').next() == Some("sign") {
        return None;
    }
    let words: Vec<&str> = trimmed.split('_').filter(|word| *word != "baby").collect();
    let adult = words.join("_");
    if let Some(found) = [entity, trimmed, &adult].into_iter().find_map(|name| resolve_name(candidates, name)) {
        return Some(found);
    }
    let folder = |name: &str| candidates.iter().any(|path| path.starts_with(&format!("{ENTITY_TEXTURES}/{name}/")));
    let stem = |name: &str| candidates.iter().any(|path| path.ends_with(&format!("/{name}.png")));
    for length in (1..words.len()).rev() {
        let leading = words[words.len() - length..].join("_");
        let trailing = words[..length].join("_");
        if (length > 1 || folder(&leading) || stem(&leading)) && let Some(found) = resolve_name(candidates, &leading) {
            return Some(found);
        }
        if (length > 1 || folder(&trailing)) && let Some(found) = resolve_name(candidates, &trailing) {
            return Some(found);
        }
    }
    None
}

impl Convert<'_> {
    fn place(&self, name: &str, extension: &str) -> Option<Place> {
        let name = name.trim().replace('\\', "/");
        if name.is_empty() {
            return None;
        }
        let name = if Path::new(&name).extension().is_some() { name } else { format!("{name}.{extension}") };
        if let Some(rest) = name.strip_prefix("~/") {
            return Some(Place::Asset(format!("assets/minecraft/optifine/{rest}")));
        }
        if let Some(rest) = name.strip_prefix("./") {
            return self.folder.map(|folder| Place::Disk(folder.join(rest)));
        }
        if name.contains(':') {
            let (namespace, path) = split(&name);
            return Some(Place::Asset(format!("assets/{namespace}/{path}")));
        }
        if !name.contains('/') {
            return self.folder.map(|folder| Place::Disk(folder.join(&name)));
        }
        Some(Place::Asset(format!("assets/minecraft/{}", name.trim_start_matches('/'))))
    }

    fn bytes(&mut self, place: &Place) -> Option<Vec<u8>> {
        match place {
            Place::Disk(path) => crate::disk::read(path).ok(),
            Place::Asset(path) => self.assets.read(path),
        }
    }

    fn vanilla_texture(&mut self, entity: &str) -> Option<Place> {
        let candidates = self.assets.list(ENTITY_TEXTURES);
        vanilla_texture(&candidates, entity).map(Place::Asset)
    }

    fn paint(&self, part: &Value, inherited: &Paint) -> Paint {
        let place = part.get("texture").and_then(Value::as_str).and_then(|name| self.place(name, "png")).or_else(|| inherited.place.clone());
        Paint { place, size: size_of(part).unwrap_or(inherited.size) }
    }

    fn texture(&mut self, paint: &Paint) -> Option<String> {
        let place = paint.place.clone()?;
        let key = (place.clone(), paint.size.to_array().map(f32::to_bits));
        if let Some(index) = self.known.get(&key) {
            return Some(texture_uuid(*index));
        }
        let bytes = self.bytes(&place);
        let index = self.project.texture(place.describe(), paint.size, bytes);
        self.known.insert(key, index);
        Some(texture_uuid(index))
    }

    fn expand(&mut self, part: &Value, models: &[Value], depth: usize) -> Result<Value> {
        ensure!(depth < DEEPEST, "the model's base ids loop or are nested too deeply");
        let mut merged = part.as_object().cloned().unwrap_or_default();
        if let Some(name) = part.get("model").and_then(Value::as_str) {
            let found = self.place(name, "jpm").and_then(|place| self.bytes(&place)).and_then(|bytes| serde_json::from_str::<Value>(&text(&bytes)).ok());
            match found {
                Some(Value::Object(extra)) => {
                    for (key, value) in extra {
                        merged.entry(key).or_insert(value);
                    }
                }
                _ => self.problems.push(format!("A part model is missing: \"{name}\" could not be read")),
            }
        }
        if let Some(base) = part.get("baseId").and_then(Value::as_str)
            && let Some(parent) = models.iter().find(|model| model.get("id").and_then(Value::as_str) == Some(base))
        {
            let parent = self.expand(parent, models, depth + 1)?;
            for (key, value) in parent.as_object().into_iter().flatten() {
                if key != "id" {
                    merged.entry(key.clone()).or_insert(value.clone());
                }
            }
        }
        Ok(Value::Object(merged))
    }

    fn cube(&mut self, item: &Value, offset: Vec3, mirror: bool, color: usize) -> Value {
        let numbers: Vec<f32> = list(item, "coordinates").iter().map(|number| number.as_f64().unwrap_or(0.0) as f32).collect();
        let at = |index: usize| numbers.get(index).copied().unwrap_or(0.0);
        let from = Vec3::new(at(0), at(1), at(2)) + offset;
        let to = from + Vec3::new(at(3), at(4), at(5));
        let inflate = if item.get("sizesAdd").is_some() { triple(item.get("sizesAdd"), Vec3::ZERO) } else { Vec3::splat(number(item, "sizeAdd", 0.0)) };
        let mut element = json!({ "from": from.to_array(), "to": to.to_array(), "inflate": inflate.to_array(), "mirror_uv": mirror, "color": color });
        match item.get("textureOffset") {
            Some(offset) => {
                element["box_uv"] = true.into();
                element["uv_offset"] = offset.clone();
            }
            None => {
                element["box_uv"] = false.into();
                let faces: Map<String, Value> = FACES
                    .iter()
                    .map(|(face, keys)| {
                        let uv = keys.iter().find_map(|key| item.get(*key));
                        (face.to_string(), uv.map_or_else(|| json!({ "texture": null }), |uv| json!({ "uv": uv })))
                    })
                    .collect();
                element["faces"] = Value::Object(faces);
            }
        }
        self.project.cube(element)
    }

    fn group(&mut self, part: &Value, name: String, origin: Vec3, paint: &Paint, depth: usize, color: usize) -> Result<Value> {
        ensure!(depth < DEEPEST, "the model is nested too deeply");
        let uuid = self.project.group_uuid();
        let mirror = part.get("mirrorTexture").and_then(Value::as_str).is_some_and(|axes| axes.contains('u'));
        let offset = if depth > 0 { origin } else { Vec3::ZERO };
        let mut children: Vec<Value> = list(part, "boxes").iter().map(|item| self.cube(item, offset, mirror, color)).collect();
        if !list(part, "sprites").is_empty() {
            self.problems.push("Sprite parts of OptiFine models cannot be shown yet".into());
        }
        for sub in list(part, "submodels").iter().chain(part.get("submodel")) {
            let at = triple(sub.get("translate"), Vec3::ZERO) + offset;
            let inner = self.paint(sub, paint);
            let name = sub.get("id").and_then(Value::as_str).map_or_else(|| format!("{name}_sub_{}", self.project.group_count()), String::from);
            children.push(self.group(sub, name, at, &inner, depth + 1, color)?);
        }
        let mut group = json!({ "name": name, "uuid": uuid, "origin": origin.to_array(), "rotation": triple(part.get("rotate"), Vec3::ZERO).to_array(), "children": children });
        if let Some(uuid) = self.texture(paint) {
            group["texture"] = uuid.into();
        }
        Ok(group)
    }
}

pub fn read(text: &str, path: Option<&Path>) -> Result<File> {
    let model: Value = serde_json::from_str(text).context("the model is not valid JSON")?;
    let part_file = path.and_then(Path::extension).is_some_and(|extension| extension.eq_ignore_ascii_case("jpm"));
    let entity = path.and_then(Path::file_stem).map(|stem| stem.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let folder = path.and_then(Path::parent);
    let mut convert = Convert { assets: Assets::new(path), folder, project: Project::default(), known: HashMap::new(), problems: Vec::new() };
    let size = size_of(&model).unwrap_or(Vec2::new(64.0, 32.0));
    let given = model.get("texture").and_then(Value::as_str).and_then(|name| convert.place(name, "png"));
    let place = match given {
        Some(place) if convert.bytes(&place).is_some() => Some(place),
        _ if part_file => given,
        _ => {
            if let Some(place) = &given {
                convert.problems.push(format!("A texture is missing: \"{}\" could not be found, so the vanilla texture is shown", place.describe()));
            }
            convert.vanilla_texture(&entity).or_else(|| Some(Place::Asset(format!("{ENTITY_TEXTURES}/{entity}/{entity}.png"))))
        }
    };
    let paint = Paint { place, size };
    let models = if part_file { vec![model] } else { model.get("models").and_then(Value::as_array).context("this OptiFine model has no models list")?.clone() };
    let mut outliner = Vec::new();
    for (index, part) in models.iter().enumerate() {
        let part = convert.expand(part, &models, 0)?;
        let name = part.get("part").or(part.get("id")).and_then(Value::as_str).map_or_else(|| entity.clone(), String::from);
        let inner = convert.paint(&part, &paint);
        outliner.push(convert.group(&part, name, -triple(part.get("translate"), Vec3::ZERO), &inner, 0, index)?);
    }
    let mut file = convert.project.build("optifine_entity", size, outliner, folder)?;
    file.problems.extend(convert.problems);
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_vanilla_entity_textures() {
        let candidates: Vec<String> = include_str!("../../../tests/vanilla_entity_textures.txt").lines().map(|line| format!("assets/minecraft/textures/{line}.png")).collect();
        let cases = [
            ("creeper", Some("creeper/creeper")),
            ("creeper2", Some("creeper/creeper")),
            ("creeper_charge", Some("creeper/creeper_armor")),
            ("cow", Some("cow/cow_temperate")),
            ("chest", Some("chest/normal")),
            ("trapped_chest", Some("chest/trapped")),
            ("bogged_outer", Some("skeleton/bogged_overlay")),
            ("drowned_outer", Some("zombie/drowned_outer_layer")),
            ("elder_guardian", Some("guardian/guardian_elder")),
            ("polar_bear", Some("bear/polarbear")),
            ("villager_baby", Some("villager/villager_baby")),
            ("wolf_baby", Some("wolf/wolf_baby")),
            ("chest_minecart", Some("minecart/minecart")),
            ("breeze_wind_charge", Some("projectiles/wind_charge")),
            ("head_zombie", Some("zombie/zombie")),
            ("giant", Some("zombie/zombie")),
            ("horse_armor", Some("equipment/horse_body/iron")),
            ("player_slim", Some("player/slim/steve")),
            ("trader_llama_decor", Some("equipment/llama_body/trader_llama")),
            ("crimson_boat", Some("boat/oak")),
            ("oak_sign", None),
            ("hanging_sign", None),
        ];
        for (entity, expected) in cases {
            let found = vanilla_texture(&candidates, entity);
            let found = found.as_deref().map(|path| path.trim_start_matches("assets/minecraft/textures/entity/").trim_end_matches(".png"));
            assert_eq!(found, expected, "{entity}");
        }
    }
}
