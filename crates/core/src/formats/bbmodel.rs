use super::builder::{Builder, Look, Part, extend, guess_cutout, linear_color, surface};
use super::{cube_facing, facing, flag, floats, list, number, triple};
use crate::geometry::pack_normal;
use crate::gltf::{File, decode_base64};
use crate::image::MAX_SIZE;
use crate::scene::{FLIPBOOK, TICKS_PER_SECOND};
use anyhow::{Context, Result, bail, ensure};
use glam::{EulerRot, Mat3, Mat4, Vec2, Vec3};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

const DEEPEST: usize = 64;
const ROUGHNESS: f32 = 0.85;
const BOX_MARGIN: f32 = 1.0 / 64.0;
pub(super) const FACES: [&str; 6] = ["north", "east", "south", "west", "up", "down"];
const MARKERS: [u32; 10] = [0xa2ebff, 0xfff899, 0xf1bb75, 0xff9b97, 0xc5a6e8, 0xa6c8ff, 0x7bffa3, 0xbdffa6, 0xffa5d5, 0xe0e9fb];

struct Kind {
    bone_rig: bool,
    single: bool,
    single_default: bool,
    per_group: bool,
    per_texture_size: bool,
    animated: bool,
    ticks: bool,
    rotate_cubes: bool,
    front: bool,
}

impl Kind {
    fn of(format: &str) -> Self {
        let is = |names: &[&str]| names.contains(&format);
        Self {
            bone_rig: !is(&["java_block", "image"]),
            single: is(&["bedrock", "bedrock_old", "modded_entity", "skin", "image"]),
            single_default: is(&["bedrock_block", "optifine_entity", "optifine_part"]),
            per_group: is(&["optifine_entity", "optifine_part"]),
            per_texture_size: is(&["free", "image", "optifine_entity", "optifine_part", "bedrock_geometry"]) || !KNOWN.contains(&format),
            animated: is(&["bedrock", "bedrock_block", "bedrock_old", "free", "image", "java_block"]) || !KNOWN.contains(&format),
            ticks: is(&["java_block"]),
            rotate_cubes: !is(&["skin"]),
            front: is(&["java_block"]),
        }
    }
}

const KNOWN: [&str; 11] = ["free", "java_block", "image", "bedrock", "bedrock_block", "bedrock_old", "modded_entity", "skin", "optifine_entity", "optifine_part", "bedrock_geometry"];

#[derive(Clone, Copy)]
struct Picture {
    material: usize,
    size: Vec2,
    frames: f32,
}

#[derive(Clone, Copy)]
enum Paint {
    Skip,
    Empty,
    Picture(usize),
}

struct Load<'a> {
    kind: Kind,
    builder: Builder,
    pictures: Vec<Picture>,
    uuids: HashMap<&'a str, usize>,
    fallback: Option<usize>,
    resolution: Vec2,
    box_uv: bool,
    markers: HashMap<usize, usize>,
    parts: BTreeMap<usize, Part>,
    elements: HashMap<&'a str, &'a Value>,
    groups: HashMap<&'a str, &'a Value>,
    seen: HashSet<&'a str>,
    textures: &'a [Value],
    folder: Option<&'a Path>,
}

fn turn(value: &Value) -> Mat4 {
    let [x, y, z] = triple(value.get("rotation"), Vec3::ZERO).to_array().map(f32::to_radians);
    Mat4::from_euler(EulerRot::ZYX, z, y, x)
}

fn around(origin: Vec3, transform: Mat4) -> Mat4 {
    Mat4::from_translation(origin) * transform * Mat4::from_translation(-origin)
}

fn png_size(bytes: &[u8]) -> Option<Vec2> {
    let header = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?.get(8..16)?;
    let side = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().unwrap()) as f32;
    Some(Vec2::new(side(0), side(4)))
}

fn texture_bytes(texture: &Value, folder: Option<&Path>) -> Option<Vec<u8>> {
    let text = |key: &str| texture.get(key).and_then(Value::as_str).filter(|text| !text.is_empty());
    let relative = text("relative_path").zip(folder).map(|(relative, folder)| folder.join(relative.trim_start_matches(['/', '\\'])));
    relative
        .into_iter()
        .chain(text("path").map(Into::into))
        .find_map(|path| crate::disk::read(path).ok())
        .or_else(|| text("source").and_then(|source| source.strip_prefix("data:")).and_then(|data| data.split_once(";base64,")).and_then(|(_, body)| decode_base64(body).ok()))
}

fn frame_order(texture: &Value, count: usize) -> Vec<(usize, Option<f32>)> {
    let text = |key: &str| texture.get(key).and_then(Value::as_str).unwrap_or_default();
    let order: Vec<(usize, Option<f32>)> = match text("frame_order_type") {
        "backwards" => (0..count).rev().map(|frame| (frame, None)).collect(),
        "back_and_forth" => (0..count).chain((1..count - 1).rev()).map(|frame| (frame, None)).collect(),
        "custom" => text("frame_order")
            .split_whitespace()
            .filter_map(|entry| {
                let (frame, time) = entry.split_once(':').unwrap_or((entry, ""));
                Some((frame.parse::<usize>().ok()? % count, time.parse().ok()))
            })
            .collect(),
        _ => Vec::new(),
    };
    if order.is_empty() { (0..count).map(|frame| (frame, None)).collect() } else { order }
}

impl<'a> Load<'a> {
    fn flipbook(&self, texture: &Value, count: usize) -> Value {
        let ticks = |time: f32| time.max(1.0) / TICKS_PER_SECOND;
        let usual = if self.kind.ticks { ticks(number(texture, "frame_time", 1.0)) } else { 1.0 / number(texture, "fps", 7.0).max(1.0) };
        let seconds = |time: Option<f32>| time.filter(|_| self.kind.ticks).map_or(usual, ticks);
        let frames: Vec<Value> = frame_order(texture, count).into_iter().map(|(frame, time)| json!([0.0, frame as f32 / count as f32, seconds(time)])).collect();
        json!({ "frames": frames, "interpolate": self.kind.ticks && flag(texture, "frame_interpolate") == Some(true) })
    }

    fn picture(&mut self, texture: &Value, given: Option<Vec<u8>>) -> Picture {
        let name = texture.get("name").and_then(Value::as_str).unwrap_or("texture");
        let (image, found) = match given.or_else(|| texture_bytes(texture, self.folder)) {
            Some(bytes) => {
                let found = png_size(&bytes);
                (self.builder.embedded(bytes), found)
            }
            None => {
                let image = self.builder.file(&[name]);
                if self.builder.is_missing(image) {
                    self.builder.missing("A texture", name);
                }
                (image, None)
            }
        };
        let size = if self.kind.per_texture_size { Vec2::new(number(texture, "uv_width", self.resolution.x), number(texture, "uv_height", self.resolution.y)) } else { self.resolution };
        let frames = match found {
            Some(found) if self.kind.animated && found.y > 0.0 && found.y <= MAX_SIZE as f32 && size.y > 0.0 && found.x / found.y != size.x / size.y => ((size.x / size.y) / (found.x / found.y) - 0.05).ceil().clamp(1.0, found.y),
            _ => 1.0,
        };
        let mut material = surface([1.0; 3], 1.0, 0.0, ROUGHNESS);
        let info = self.builder.texture(image, Look { nearest: true, ..Default::default() });
        if texture.get("render_mode").and_then(Value::as_str) == Some("emissive") {
            material.emissive_factor = [1.0; 3];
            material.emissive_texture = Some(self.builder.again(image, &info));
        }
        material.pbr_metallic_roughness.base_color_texture = Some(info);
        material.double_sided = Some(match texture.get("render_sides").and_then(Value::as_str) {
            Some("front") => false,
            Some("double") => true,
            _ => !self.kind.front,
        });
        guess_cutout(&mut material);
        if frames > 1.0 {
            extend(&mut material, FLIPBOOK, self.flipbook(texture, frames as usize));
        }
        material.name = texture.get("name").and_then(Value::as_str).map(str::to_string);
        Picture { material: self.builder.material(material), size, frames }
    }

    fn paint(&self, face: Option<&Value>, group: Option<&Value>) -> Paint {
        let chosen = face.and_then(|face| face.get("texture"));
        if matches!(chosen, Some(Value::Null)) {
            return Paint::Skip;
        }
        if self.kind.per_group
            && let Some(index) = group.and_then(|group| group.get("texture")).and_then(Value::as_str).and_then(|uuid| self.uuids.get(uuid))
        {
            return Paint::Picture(*index);
        }
        let index = chosen.and_then(Value::as_u64).map(|index| index as usize).filter(|index| *index < self.pictures.len());
        if self.kind.single || (self.kind.single_default && (self.kind.per_group || index.is_none())) {
            return self.fallback.map_or(Paint::Empty, Paint::Picture);
        }
        index.map_or(Paint::Empty, Paint::Picture)
    }

    fn material(&mut self, paint: Paint, color: usize) -> Option<(usize, Vec2, f32)> {
        match paint {
            Paint::Skip => None,
            Paint::Picture(index) => {
                let picture = &self.pictures[index];
                Some((picture.material, picture.size, picture.frames))
            }
            Paint::Empty => {
                let (builder, front) = (&mut self.builder, self.kind.front);
                let material = *self.markers.entry(color % MARKERS.len()).or_insert_with(|| {
                    let rgb = MARKERS[color % MARKERS.len()].to_be_bytes();
                    let mut material = surface(linear_color([rgb[1], rgb[2], rgb[3]].map(|value| value as f32 / 255.0)), 1.0, 0.0, ROUGHNESS);
                    material.double_sided = Some(!front);
                    builder.material(material)
                });
                Some((material, self.resolution, 1.0))
            }
        }
    }

    fn part(&mut self, material: usize) -> &mut Part {
        self.parts.entry(material).or_insert_with(|| Part { material: Some(material), ..Default::default() })
    }

    fn cube(&mut self, element: &Value, matrix: Mat4, group: Option<&Value>) {
        let (start, end) = (triple(element.get("from"), Vec3::ZERO), triple(element.get("to"), Vec3::splat(16.0)));
        let origin = triple(element.get("origin"), Vec3::ZERO);
        let half = (end - start) / 2.0;
        let inflate = if element.get("inflate").is_some_and(Value::is_array) { triple(element.get("inflate"), Vec3::ZERO) } else { Vec3::splat(number(element, "inflate", 0.0)) };
        let grow = (half + inflate) * triple(element.get("stretch"), Vec3::ONE);
        let (from, to) = (start + half - grow, start + half + grow);
        let rotation = triple(element.get("rotation"), Vec3::ZERO);
        let rescale = if self.kind.rotate_cubes && flag(element, "rescale") == Some(true) {
            let factor = rotation.to_array().map(|angle| {
                let angle = angle.abs();
                1.0 / (if angle > 45.0 { 90.0 - angle } else { angle }).to_radians().cos()
            });
            Mat4::from_scale(Vec3::new(factor[1] * factor[2], factor[0] * factor[2], factor[0] * factor[1]))
        } else {
            Mat4::IDENTITY
        };
        let matrix = matrix * around(origin, turn(element) * rescale);
        let normals = Mat3::from_mat4(matrix).inverse().transpose();
        let color = element.get("color").and_then(Value::as_u64).unwrap_or(0) as usize;
        let box_uv = flag(element, "box_uv").unwrap_or(self.box_uv);
        let size = (end - start + Vec3::splat(1e-7)).floor();
        let offset = Vec2::from(floats(element.get("uv_offset"), [0.0; 2]));
        let mirror = flag(element, "mirror_uv") == Some(true);
        for direction in FACES {
            let face = element.get("faces").and_then(|faces| faces.get(direction));
            if face.and_then(|face| flag(face, "enabled")) == Some(false) {
                continue;
            }
            let Some((material, uv_size, frames)) = self.material(self.paint(face, group), color) else { continue };
            let mut uv = match face.and_then(|face| face.get("uv")).filter(|uv| uv.is_array()) {
                Some(uv) => floats(Some(uv), [0.0; 4]),
                None => [0.0, 0.0, 16.0, 16.0],
            };
            if box_uv {
                uv = box_face(direction, size, offset, mirror);
                for axis in 0..2 {
                    let margin = if uv[axis] > uv[axis + 2] { -BOX_MARGIN } else { BOX_MARGIN };
                    uv[axis] += margin;
                    uv[axis + 2] -= margin;
                }
            }
            let quarter = face.map_or(0.0, |face| number(face, "rotation", 0.0));
            let part = self.part(material);
            let first = part.positions.len() as u32;
            let mut corners = [Vec3::ZERO; 4];
            let mut upright = [Vec3::ZERO; 4];
            for (corner, (across, down)) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].into_iter().enumerate() {
                let (mut x, mut y) = (across, down);
                let mut turned = 0.0;
                while turned < quarter {
                    (x, y) = (1.0 - y, x);
                    turned += 90.0;
                }
                corners[corner] = matrix.transform_point3(local(direction, from, to, x, y));
                upright[corner] = local(direction, from.min(to), from.max(to), x, y);
                let texel = Vec2::new(uv[0] + (uv[2] - uv[0]) * across, uv[1] + (uv[3] - uv[1]) * down);
                part.uvs.push([texel.x / uv_size.x, texel.y / uv_size.y / frames]);
            }
            let normal = (normals * cube_facing(direction, from, to)).normalize_or_zero();
            let outward = (upright[1] - upright[0]).cross(upright[2] - upright[0]).dot(facing(direction)) >= 0.0;
            part.positions.extend(corners.map(|corner| corner.to_array()));
            part.normals.extend([pack_normal(normal); 4]);
            let order = if outward { [0, 1, 2, 0, 2, 3] } else { [0, 2, 1, 0, 3, 2] };
            part.indices.extend(order.map(|corner| first + corner));
        }
    }

    fn mesh(&mut self, element: &Value, matrix: Mat4, group: Option<&Value>) {
        let matrix = matrix * Mat4::from_translation(triple(element.get("origin"), Vec3::ZERO)) * turn(element);
        let normals = Mat3::from_mat4(matrix).inverse().transpose();
        let color = element.get("color").and_then(Value::as_u64).unwrap_or(0) as usize;
        let empty = Map::new();
        let spots = element.get("vertices").and_then(Value::as_object).unwrap_or(&empty);
        let spot = |key: &str| spots.get(key).filter(|spot| spot.is_array()).map(|spot| triple(Some(spot), Vec3::ZERO));
        let smooth = element.get("shading").and_then(Value::as_str) == Some("smooth");
        let mut faces = Vec::new();
        for face in element.get("faces").and_then(Value::as_object).into_iter().flat_map(|faces| faces.values()) {
            let keys: Vec<&str> = face.get("vertices").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
            let Some(places) = keys.iter().map(|key| spot(key)).collect::<Option<Vec<Vec3>>>() else { continue };
            if !(3..=4).contains(&places.len()) {
                continue;
            }
            let order = sorted(&places);
            let normal = (places[order[1]] - places[order[0]]).cross(places[order[2]] - places[order[0]]).normalize_or_zero();
            faces.push((face, keys, places, order, normal));
        }
        let mut averaged: HashMap<&str, (Vec3, f32)> = HashMap::new();
        if smooth {
            for (_, keys, _, _, normal) in &faces {
                for key in keys {
                    let entry = averaged.entry(key).or_default();
                    entry.0 += *normal;
                    entry.1 += 1.0;
                }
            }
        }
        for (face, keys, places, order, normal) in &faces {
            let Some((material, uv_size, frames)) = self.material(self.paint(Some(face), group), color) else { continue };
            let part = self.part(material);
            let first = part.positions.len() as u32;
            for (key, place) in keys.iter().zip(places) {
                let texel = Vec2::from(floats(face.get("uv").and_then(|uv| uv.get(*key)), [0.0; 2]));
                let normal = averaged.get(key).map_or(*normal, |(sum, count)| *sum / *count);
                part.positions.push(matrix.transform_point3(*place).to_array());
                part.normals.push(pack_normal((normals * normal).normalize_or_zero()));
                part.uvs.push([texel.x / uv_size.x, texel.y / uv_size.y / frames]);
            }
            let corners: Vec<u32> = order.iter().map(|at| first + *at as u32).collect();
            part.indices.extend([corners[0], corners[1], corners[2]]);
            if corners.len() == 4 {
                part.indices.extend([corners[0], corners[2], corners[3]]);
            }
        }
    }

    fn element(&mut self, uuid: &'a str, matrix: Mat4, group: Option<&Value>) {
        let Some(element) = self.elements.get(uuid).copied() else { return };
        self.seen.insert(uuid);
        if flag(element, "visibility") == Some(false) {
            return;
        }
        match element.get("type").and_then(Value::as_str).unwrap_or("cube") {
            "cube" => self.cube(element, matrix, group),
            "mesh" => self.mesh(element, matrix, group),
            "texture_mesh" => self.extrude(element, matrix),
            "generated_item_mesh" => self.extrude(element, Mat4::IDENTITY),
            _ => {}
        }
    }

    fn extrude(&mut self, element: &Value, matrix: Mat4) {
        let named = element.get("texture_name").and_then(Value::as_str).and_then(|name| self.textures.iter().position(|texture| texture.get("name").and_then(Value::as_str) == Some(name)));
        let Some(index) = named.or(self.fallback) else { return };
        let Some(pixels) = texture_bytes(&self.textures[index], self.folder).and_then(|bytes| crate::image::decode(&bytes).ok()) else { return };
        let Picture { material, size, frames } = self.pictures[index];
        let (width, height) = (pixels.width as usize, (pixels.height as f32 / frames).max(1.0) as usize);
        let opaque = |x: usize, y: usize| (0..frames as usize).any(|frame| pixels.rgba.get(((y + frame * height) * width + x) * 4 + 3).is_some_and(|alpha| *alpha > 140));
        let (scale, pivot) = (triple(element.get("scale"), Vec3::ONE), triple(element.get("local_pivot"), Vec3::ZERO));
        let matrix = matrix * Mat4::from_translation(triple(element.get("origin"), Vec3::ZERO)) * turn(element) * Mat4::from_translation(pivot) * Mat4::from_scale(scale);
        let normals = Mat3::from_mat4(matrix).inverse().transpose();
        let step = Vec2::new(size.x / width as f32, size.y / height as f32);
        let tall = 1.0 / frames;
        let part = self.part(material);
        let mut quad = |corners: [Vec3; 4], uvs: [[f32; 2]; 4], normal: Vec3| {
            let first = part.positions.len() as u32;
            let placed = corners.map(|corner| matrix.transform_point3(corner));
            let normal = (normals * normal).normalize_or_zero();
            let outward = (placed[1] - placed[0]).cross(placed[2] - placed[0]).dot(normal) >= 0.0;
            part.positions.extend(placed.map(|corner| corner.to_array()));
            part.normals.extend([pack_normal(normal); 4]);
            part.uvs.extend(uvs);
            part.indices.extend((if outward { [0, 1, 2, 0, 2, 3] } else { [0, 2, 1, 0, 3, 2] }).map(|corner| first + corner));
        };
        for depth in [0.0, -1.0] {
            let corners = [Vec3::new(-size.x, depth, 0.0), Vec3::new(-size.x, depth, size.y), Vec3::new(0.0, depth, size.y), Vec3::new(0.0, depth, 0.0)];
            quad(corners, [[1.0, 0.0], [1.0, tall], [0.0, tall], [0.0, 0.0]], if depth == 0.0 { Vec3::Y } else { Vec3::NEG_Y });
        }
        let mut side = |start: Vec2, end: Vec2, across: bool, dir: f32| {
            let place = |at: Vec2, depth: f32| Vec3::new(-at.x * step.x, depth, at.y * step.y);
            let corners = [place(start, 0.0), place(start, -1.0), place(end, -1.0), place(end, 0.0)];
            let (mut start, mut end) = (start, end);
            let normal = if across {
                start += Vec2::new(-0.1 * dir, 0.1);
                end += Vec2::new(-0.4 * dir, -0.1);
                Vec3::new(-dir, 0.0, 0.0)
            } else {
                start += Vec2::new(0.1, 0.1 * dir);
                end += Vec2::new(-0.1, 0.4 * dir);
                Vec3::new(0.0, 0.0, -dir)
            };
            let uv = |x: f32, y: f32| [x / width as f32, y / pixels.height as f32];
            quad(corners, [uv(end.x, start.y), uv(end.x, end.y), uv(start.x, end.y), uv(start.x, start.y)], normal);
        };
        for y in 0..height {
            for x in 0..=width {
                let (before, after) = (x > 0 && opaque(x - 1, y), x < width && opaque(x, y));
                let (start, end) = (Vec2::new(x as f32, y as f32), Vec2::new(x as f32, y as f32 + 1.0));
                if before && !after {
                    side(start, end, true, 1.0);
                }
                if after && !before {
                    side(start, end, true, -1.0);
                }
            }
        }
        for x in 0..width {
            for y in 0..=height {
                let (before, after) = (y > 0 && opaque(x, y - 1), y < height && opaque(x, y));
                let (start, end) = (Vec2::new(x as f32, y as f32), Vec2::new(x as f32 + 1.0, y as f32));
                if before && !after {
                    side(start, end, false, -1.0);
                }
                if after && !before {
                    side(start, end, false, 1.0);
                }
            }
        }
    }

    fn walk(&mut self, items: &'a [Value], matrix: Mat4, group: Option<&'a Value>, depth: usize) -> Result<()> {
        ensure!(depth < DEEPEST, "the outliner is nested too deeply");
        for item in items {
            if let Some(uuid) = item.as_str() {
                self.element(uuid, matrix, group);
                continue;
            }
            let uuid = item.get("uuid").and_then(Value::as_str).unwrap_or_default();
            let node = if item.get("name").is_some() { Some(item) } else { self.groups.get(uuid).copied() };
            let children = item.get("children").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
            match node {
                Some(node) => {
                    if flag(node, "visibility") == Some(false) {
                        continue;
                    }
                    let inner = if self.kind.bone_rig { matrix * around(triple(node.get("origin"), Vec3::ZERO), turn(node)) } else { matrix };
                    self.walk(children, inner, Some(node), depth + 1)?;
                }
                None => {
                    self.seen.insert(uuid);
                    if self.elements.get(uuid).is_some_and(|element| flag(element, "visibility") == Some(false)) {
                        continue;
                    }
                    self.walk(children, matrix, group, depth + 1)?;
                }
            }
        }
        Ok(())
    }
}

fn local(direction: &str, from: Vec3, to: Vec3, x: f32, y: f32) -> Vec3 {
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    match direction {
        "east" => Vec3::new(to.x, lerp(to.y, from.y, y), lerp(to.z, from.z, x)),
        "west" => Vec3::new(from.x, lerp(to.y, from.y, y), lerp(from.z, to.z, x)),
        "up" => Vec3::new(lerp(from.x, to.x, x), to.y, lerp(from.z, to.z, y)),
        "down" => Vec3::new(lerp(from.x, to.x, x), from.y, lerp(to.z, from.z, y)),
        "south" => Vec3::new(lerp(from.x, to.x, x), lerp(to.y, from.y, y), to.z),
        _ => Vec3::new(lerp(to.x, from.x, x), lerp(to.y, from.y, y), from.z),
    }
}

fn box_face(direction: &str, size: Vec3, offset: Vec2, mirror: bool) -> [f32; 4] {
    let Vec3 { x, y, z } = size;
    let layout = |direction: &str| match direction {
        "east" => ([0.0, z], [z, y]),
        "west" => ([z + x, z], [z, y]),
        "up" => ([z + x, z], [-x, -z]),
        "down" => ([z + x * 2.0, 0.0], [-x, z]),
        "south" => ([z * 2.0 + x, z], [x, y]),
        _ => ([z, z], [x, y]),
    };
    let swapped = match (mirror, direction) {
        (true, "east") => "west",
        (true, "west") => "east",
        _ => direction,
    };
    let (mut from, mut size) = layout(swapped);
    if mirror {
        from[0] += size[0];
        size[0] = -size[0];
    }
    [from[0] + offset.x, from[1] + offset.y, from[0] + size[0] + offset.x, from[1] + size[1] + offset.y]
}

fn sorted(places: &[Vec3]) -> Vec<usize> {
    if places.len() < 4 {
        return (0..places.len()).collect();
    }
    let beyond = |base: Vec3, other: Vec3, top: Vec3, check: Vec3| {
        let line = other - base;
        let closest = base + line * ((top - base).dot(line) / line.length_squared().max(1e-12));
        (closest - top).dot(check - other) > 0.0
    };
    if beyond(places[1], places[2], places[0], places[3]) {
        vec![2, 0, 1, 3]
    } else if beyond(places[0], places[1], places[2], places[3]) {
        vec![0, 2, 1, 3]
    } else {
        vec![0, 1, 2, 3]
    }
}

#[derive(Default)]
pub(super) struct Project {
    textures: Vec<Value>,
    images: Vec<Option<Vec<u8>>>,
    elements: Vec<Value>,
    groups: usize,
}

pub(super) fn texture_uuid(index: usize) -> String {
    format!("texture{index}")
}

impl Project {
    pub(super) fn texture(&mut self, name: String, size: Vec2, bytes: Option<Vec<u8>>) -> usize {
        let index = self.textures.len();
        self.textures.push(json!({ "uuid": texture_uuid(index), "name": name, "uv_width": size.x, "uv_height": size.y }));
        self.images.push(bytes);
        index
    }

    pub(super) fn cube(&mut self, mut element: Value) -> Value {
        let uuid = format!("cube{}", self.elements.len());
        element["uuid"] = uuid.clone().into();
        element["type"] = "cube".into();
        self.elements.push(element);
        Value::String(uuid)
    }

    pub(super) fn group_count(&self) -> usize {
        self.groups
    }

    pub(super) fn group_uuid(&mut self) -> String {
        self.groups += 1;
        format!("group{}", self.groups - 1)
    }

    pub(super) fn build(self, format: &str, resolution: Vec2, outliner: Vec<Value>, folder: Option<&Path>) -> Result<File> {
        let model = json!({
            "meta": { "model_format": format, "box_uv": true },
            "resolution": { "width": resolution.x, "height": resolution.y },
            "textures": self.textures,
            "elements": self.elements,
            "outliner": outliner,
        });
        build(&model, folder, self.images)
    }
}

pub fn read(text: &str, folder: Option<&Path>) -> Result<File> {
    if text.trim_start().starts_with("<lz>") {
        bail!("compressed Blockbench backups cannot be opened");
    }
    let model: Value = serde_json::from_str(text).context("the project is not valid JSON")?;
    build(&model, folder, Vec::new())
}

fn build(model: &Value, folder: Option<&Path>, mut images: Vec<Option<Vec<u8>>>) -> Result<File> {
    let meta = model.get("meta").context("this is not a Blockbench project")?;
    let format = meta.get("model_format").and_then(Value::as_str).unwrap_or(if flag(meta, "bone_rig") == Some(true) { "bedrock_old" } else { "java_block" });
    if format == "skin" && model.get("skin_model").is_some() {
        bail!("Minecraft skin projects cannot be opened yet");
    }
    let resolution = model.get("resolution").map_or(Vec2::splat(16.0), |size| Vec2::new(number(size, "width", 16.0), number(size, "height", 16.0)));
    let elements = list(model, "elements").iter().chain(list(model, "cubes")).filter_map(|element| Some((element.get("uuid")?.as_str()?, element))).collect();
    let groups = list(model, "groups").iter().filter_map(|group| Some((group.get("uuid")?.as_str()?, group))).collect();
    let mut load = Load {
        kind: Kind::of(format),
        builder: Builder::new(folder, Mat4::from_rotation_y(std::f32::consts::PI) * Mat4::from_scale(Vec3::splat(1.0 / 16.0))),
        pictures: Vec::new(),
        uuids: HashMap::new(),
        fallback: None,
        resolution,
        box_uv: flag(meta, "box_uv").unwrap_or(false),
        markers: HashMap::new(),
        parts: BTreeMap::new(),
        elements,
        groups,
        seen: HashSet::new(),
        textures: list(model, "textures"),
        folder,
    };
    let textures = load.textures;
    for (index, texture) in textures.iter().enumerate() {
        let picture = load.picture(texture, images.get_mut(index).and_then(Option::take));
        load.pictures.push(picture);
        if let Some(uuid) = texture.get("uuid").and_then(Value::as_str) {
            load.uuids.insert(uuid, index);
        }
    }
    let layered = textures.len() > 1 && textures.iter().any(|texture| texture.get("render_mode").and_then(Value::as_str) == Some("layered"));
    let chosen = if load.kind.single_default { textures.iter().position(|texture| flag(texture, "use_as_default") == Some(true)) } else { None };
    load.fallback = chosen.or(if layered { textures.iter().rposition(|texture| flag(texture, "visible") != Some(false)) } else { (!textures.is_empty()).then_some(0) });
    load.walk(list(model, "outliner"), Mat4::IDENTITY, None, 0)?;
    let missed: Vec<&str> = load.elements.keys().copied().filter(|uuid| !load.seen.contains(uuid)).collect();
    for uuid in missed {
        load.element(uuid, Mat4::IDENTITY, None);
    }
    let parts = std::mem::take(&mut load.parts).into_values().collect();
    load.builder.show(0, parts);
    Ok(load.builder.finish())
}
