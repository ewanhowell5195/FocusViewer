use super::builder::{Builder, Edge, Look, Part, Shape, Shift, Track, colored, extend, guess_cutout, linear_color, moved, plain, shift_uv, surface};
use super::mesh::Corners;
use crate::gltf::{File, TextureInfo};
use crate::image::Feed;
use anyhow::{Result, anyhow, bail};
use glam::{Mat4, Quat, Vec3};
use serde_json::json;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use ufbx::{ElementType, Exporter, FileFormat, ShaderType};

const COLLISION: [&str; 4] = ["UCX_", "UBX_", "USP_", "UCP_"];

fn vector(value: ufbx::Vec3) -> Vec3 {
    Vec3::new(value.x as f32, value.y as f32, value.z as f32)
}

fn turn(value: ufbx::Quat) -> Quat {
    Quat::from_xyzw(value.x as f32, value.y as f32, value.z as f32, value.w as f32)
}

fn matrix(m: &ufbx::Matrix) -> Mat4 {
    Mat4::from_cols_array(&[m.m00, m.m10, m.m20, 0.0, m.m01, m.m11, m.m21, 0.0, m.m02, m.m12, m.m22, 0.0, m.m03, m.m13, m.m23, 1.0].map(|value| value as f32))
}

fn tint(color: ufbx::Vec4) -> [f32; 4] {
    let [r, g, b] = linear_color([color.x as f32, color.y as f32, color.z as f32]);
    [r, g, b, 1.0]
}

fn libraries(bytes: &[u8], builder: &mut Builder) -> Vec<u8> {
    let mut out = Vec::new();
    for line in bytes.split(|byte| *byte == b'\n') {
        let Some(rest) = line.trim_ascii_start().strip_prefix(b"mtllib") else { continue };
        let rest = String::from_utf8_lossy(rest).trim().to_string();
        let names = if builder.find(&rest).is_some() { vec![rest.as_str()] } else { rest.split_ascii_whitespace().collect() };
        for name in names {
            match builder.find(name).map(crate::disk::read) {
                Some(Ok(library)) => {
                    out.extend(library);
                    out.push(b'\n');
                }
                _ => builder.missing("The materials file", name),
            }
        }
    }
    out
}

struct Import<'a> {
    scene: &'a ufbx::Scene,
    builder: Builder,
    obj: bool,
    linear: bool,
    images: HashMap<u32, usize>,
    materials: HashMap<(u32, bool), usize>,
    meshes: HashMap<(u32, Vec<u32>), usize>,
    nodes: HashMap<u32, usize>,
}

fn picture(texture: &ufbx::Texture) -> Option<&ufbx::Texture> {
    if texture.type_ == ufbx::TextureType::File { Some(texture) } else { texture.file_textures.iter().next().map(|file| &**file).or_else(|| texture.layers.iter().next().and_then(|layer| picture(&layer.texture))) }
}

fn used(map: &ufbx::MaterialMap) -> Option<&ufbx::Texture> {
    map.texture.as_ref().filter(|_| map.texture_enabled).and_then(|texture| picture(texture))
}

impl Import<'_> {
    fn image(&mut self, texture: &ufbx::Texture) -> usize {
        let id = texture.element.element_id;
        if let Some(known) = self.images.get(&id) {
            return *known;
        }
        let image = if texture.content.is_empty() {
            self.builder.file(&[&texture.relative_filename, &texture.filename, &texture.absolute_filename])
        } else {
            self.builder.embedded(texture.content.to_vec())
        };
        self.images.insert(id, image);
        image
    }

    fn placed(&mut self, image: usize, texture: &ufbx::Texture) -> TextureInfo {
        let wrap = |mode| if mode == ufbx::WrapMode::Clamp { Edge::Clamp } else { Edge::Repeat };
        let mut info = self.builder.texture(image, Look { nearest: false, wrap: [wrap(texture.wrap_u), wrap(texture.wrap_v)] });
        if texture.has_uv_transform {
            let m = &texture.uv_to_texture;
            shift_uv(&mut info, [[m.m00, m.m01, m.m03], [m.m10, m.m11, m.m13]].map(|row| row.map(|value| value as f32)));
        }
        info
    }

    fn material(&mut self, source: &ufbx::Material, painted: bool) -> usize {
        let key = (source.element.element_id, painted);
        if let Some(known) = self.materials.get(&key) {
            return *known;
        }
        let pbr = &source.pbr;
        let simple = matches!(source.shader_type, ShaderType::Unknown | ShaderType::FbxLambert | ShaderType::FbxPhong);
        let color = |map: &ufbx::MaterialMap| {
            let value = [map.value_vec4.x, map.value_vec4.y, map.value_vec4.z].map(|value| value.max(0.0) as f32);
            if self.linear || !(simple || self.obj) { value } else { linear_color(value) }
        };
        let number = |map: &ufbx::MaterialMap, default: f32| if map.has_value { map.value_vec4.x as f32 } else { default };

        let base_texture = used(&pbr.base_color);
        let base = if base_texture.is_some() || painted {
            [1.0; 3]
        } else if pbr.base_color.has_value {
            color(&pbr.base_color).map(|value| value * number(&pbr.base_factor, 1.0))
        } else {
            [0.55; 3]
        };
        let mut opacity_texture = used(&pbr.opacity);
        let mut opacity = number(&pbr.opacity, 1.0);
        if simple {
            opacity_texture = used(&source.fbx.transparency_color).or_else(|| used(&source.fbx.transparency_factor));
            let cover = &source.fbx.transparency_color;
            let through = if cover.has_value { [cover.value_vec4.x, cover.value_vec4.y, cover.value_vec4.z].iter().sum::<f64>() / 3.0 } else { 1.0 };
            let written = source.element.props.props.iter().find(|prop| &*prop.name == "Opacity").map(|prop| prop.value_vec4.x as f32);
            opacity = written.unwrap_or(1.0 - through as f32 * number(&source.fbx.transparency_factor, 0.0));
        }
        if opacity < 0.01 || opacity_texture.is_some() {
            opacity = 1.0;
        }
        let glossy = source.features.roughness_as_glossiness.enabled;
        let roughness = if glossy { 1.0 - number(&pbr.glossiness, 0.4) } else { number(&pbr.roughness, 0.6) };
        let metallic = number(&pbr.metalness, 0.0);
        let mut material = surface(base, opacity.clamp(0.0, 1.0), metallic.clamp(0.0, 1.0), roughness.clamp(0.08, 1.0));

        let rough_texture = used(if glossy { &pbr.glossiness } else { &pbr.roughness });
        let metal_texture = used(&pbr.metalness);
        let shade_texture = used(&pbr.ambient_occlusion);
        let emissive_texture = used(&pbr.emission_color);
        let emission = number(&pbr.emission_factor, 1.0);
        let glow = if emissive_texture.is_some() { [1.0; 3] } else { color(&pbr.emission_color) };
        if pbr.emission_color.has_value || emissive_texture.is_some() {
            material.emissive_factor = glow;
            extend(&mut material, "KHR_materials_emissive_strength", json!({ "emissiveStrength": emission.max(0.0) }));
        }
        if !simple && !self.obj && pbr.transmission_factor.has_value && source.features.transmission.enabled {
            extend(&mut material, "KHR_materials_transmission", json!({ "transmissionFactor": pbr.transmission_factor.value_vec4.x }));
        }

        if let Some(texture) = base_texture {
            let mut image = self.image(texture);
            match opacity_texture.map(|other| (self.image(other), other)) {
                Some((other, _)) if other != image && !self.builder.is_missing(image) => {
                    image = self.builder.with_alpha(image, Feed::Opacity(other));
                    material.alpha_mode = Some("BLEND".into());
                }
                Some(_) => material.alpha_mode = Some("BLEND".into()),
                None => guess_cutout(&mut material),
            }
            material.pbr_metallic_roughness.base_color_texture = Some(self.placed(image, texture));
        } else if let Some(texture) = opacity_texture {
            let other = self.image(texture);
            let image = self.builder.mix([Feed::Value(255), Feed::Value(255), Feed::Value(255), Feed::Opacity(other)]);
            material.alpha_mode = Some("BLEND".into());
            material.pbr_metallic_roughness.base_color_texture = Some(self.placed(image, texture));
        }

        if let Some(first) = rough_texture.or(metal_texture).or(shade_texture) {
            let shiny = glossy || source.shader_type == ShaderType::FbxPhong || (self.obj && used(&source.fbx.specular_exponent).is_some_and(|other| rough_texture.is_some_and(|rough| rough.element.element_id == other.element.element_id)));
            let images = [shade_texture, rough_texture, metal_texture].map(|texture| texture.map(|texture| self.image(texture)));
            let packed = images[1].is_some() && images[1] == images[2];
            let feed = |slot: usize| match images[slot] {
                None => Feed::Value(255),
                Some(image) => Feed::From { image, channel: if packed { slot } else { 0 }, invert: slot == 1 && shiny },
            };
            let image = self.builder.mix([feed(0), feed(1), feed(2), Feed::Value(255)]);
            let info = self.placed(image, first);
            if images[1].is_some() {
                material.pbr_metallic_roughness.roughness_factor = 1.0;
            }
            if images[2].is_some() {
                material.pbr_metallic_roughness.metallic_factor = 1.0;
            }
            if images[0].is_some() {
                material.occlusion_texture = Some(info.clone());
            }
            material.pbr_metallic_roughness.metallic_roughness_texture = Some(info);
        }
        if let Some(texture) = used(&pbr.normal_map).or_else(|| used(&source.fbx.normal_map)).or_else(|| used(&source.fbx.bump)) {
            let image = self.image(texture);
            let image = self.builder.bump(image);
            material.normal_texture = Some(self.placed(image, texture));
        }
        if let Some(texture) = emissive_texture {
            let image = self.image(texture);
            material.emissive_texture = Some(self.placed(image, texture));
        }
        material.name = Some(source.element.name.to_string());
        let index = self.builder.material(material);
        self.materials.insert(key, index);
        index
    }

    fn default_material(&mut self, painted: bool) -> usize {
        if let Some(known) = self.materials.get(&(u32::MAX, painted)) {
            return *known;
        }
        let index = self.builder.material(if painted { colored() } else { plain() });
        self.materials.insert((u32::MAX, painted), index);
        index
    }

    fn parts(&mut self, mesh: &ufbx::Mesh, materials: &[&ufbx::Material]) -> Vec<Part> {
        let skin = mesh.skin_deformers.iter().next();
        let spare = skin.map_or(0, |skin| skin.clusters.len() as u16);
        let bind = |vertex: usize| -> ([u16; 4], [f32; 4]) {
            let Some(skin) = skin else { return Default::default() };
            let Some(from) = skin.vertices.get(vertex) else { return ([spare, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]) };
            let (start, count) = (from.weight_begin as usize, from.num_weights as usize);
            let (mut joints, mut weights) = ([0; 4], [0.0; 4]);
            for (slot, weight) in skin.weights.iter().skip(start).take(count.min(4)).enumerate() {
                (joints[slot], weights[slot]) = (weight.cluster_index as u16, weight.weight as f32);
            }
            let total: f32 = weights.iter().sum();
            if total <= 0.0 { ([spare, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]) } else { (joints, weights.map(|weight| weight / total)) }
        };
        let shapes: Vec<Vec<Vec3>> = channels(mesh)
            .map(|channel| {
                let mut moved = vec![Vec3::ZERO; mesh.num_vertices];
                if let Some(shape) = &channel.target_shape {
                    for (vertex, offset) in shape.offset_vertices.iter().zip(&shape.position_offsets) {
                        if let Some(slot) = moved.get_mut(*vertex as usize) {
                            *slot = vector(*offset);
                        }
                    }
                }
                moved
            })
            .collect();
        let colors = &mesh.vertex_color;
        let has_colors = colors.exists && colors.values.iter().any(|color| color.x + color.y + color.z > 0.0);
        let creased = mesh.generated_normals && mesh.face_smoothing.is_empty() && mesh.edge_smoothing.is_empty();
        let points: Vec<[f32; 3]> = mesh.vertices.iter().map(|vertex| vector(*vertex).to_array()).collect();

        let mut parts = Vec::new();
        let mut room = vec![0u32; mesh.max_face_triangles * 3];
        for part in &mesh.material_parts {
            let source = materials.get(part.index as usize).copied();
            let textured = source.is_some_and(|material| used(&material.pbr.base_color).is_some());
            let painted = has_colors && !textured;
            let material = match source {
                Some(source) => self.material(source, painted),
                None => self.default_material(painted),
            };
            let mut corners: Vec<u32> = Vec::with_capacity(part.num_triangles * 3);
            let mut lines: Vec<u32> = Vec::new();
            for index in &part.face_indices {
                let face = mesh.faces[*index as usize];
                if mesh.face_hole.get(*index as usize).copied().unwrap_or(false) {
                    continue;
                }
                match face.num_indices {
                    0 | 1 => {}
                    2 => lines.extend([face.index_begin, face.index_begin + 1]),
                    _ => {
                        let count = mesh.triangulate_face(&mut room, face) as usize * 3;
                        corners.extend(&room[..count]);
                    }
                }
            }
            let vertex = |corner: &u32| mesh.vertex_indices[*corner as usize];
            let source = Corners {
                vertex: corners.iter().map(vertex).collect(),
                normals: if mesh.vertex_normal.exists && !creased { corners.iter().map(|corner| vector(mesh.vertex_normal[*corner as usize]).to_array()).collect() } else { Vec::new() },
                uvs: if mesh.vertex_uv.exists { corners.iter().map(|corner| mesh.vertex_uv[*corner as usize]).map(|uv| [uv.x as f32, 1.0 - uv.y as f32]).collect() } else { Vec::new() },
                colors: if painted { corners.iter().map(|corner| tint(colors[*corner as usize])).collect() } else { Vec::new() },
            };
            let (mut out, from) = source.part(&points, material);
            out.targets = shapes.iter().map(|shape| Shift { positions: from.iter().map(|vertex| shape[*vertex as usize].to_array()).collect(), normals: Vec::new() }).collect();
            if skin.is_some() {
                (out.joints, out.weights) = from.iter().map(|vertex| bind(*vertex as usize)).unzip();
            }
            parts.push(out);
            if !lines.is_empty() && skin.is_none() && shapes.is_empty() {
                parts.push(Part { positions: lines.iter().map(|corner| points[vertex(corner) as usize]).collect(), indices: (0..lines.len() as u32).collect(), shape: Shape::Lines, material: Some(material), ..Default::default() });
            }
        }
        parts
    }

    fn attach(&mut self, node: &ufbx::Node, mesh: &ufbx::Mesh) {
        let materials: Vec<&ufbx::Material> = if node.materials.is_empty() { mesh.materials.iter().map(|material| &**material).collect() } else { node.materials.iter().map(|material| &**material).collect() };
        let key = (mesh.element.typed_id, materials.iter().map(|material| material.element.element_id).collect::<Vec<_>>());
        let index = match self.meshes.get(&key) {
            Some(known) => *known,
            None => {
                let parts = self.parts(mesh, &materials);
                let Some(index) = self.builder.mesh(parts) else { return };
                self.meshes.insert(key, index);
                index
            }
        };
        let at = self.nodes[&node.element.typed_id];
        let skin = mesh.skin_deformers.iter().next().map(|skin| {
            let mut joints: Vec<usize> = skin.clusters.iter().map(|cluster| cluster.bone_node.as_ref().and_then(|bone| self.nodes.get(&bone.element.typed_id)).copied().unwrap_or(at)).collect();
            let mut inverse: Vec<Mat4> = skin.clusters.iter().map(|cluster| if cluster.bone_node.is_some() { matrix(&cluster.geometry_to_bone) } else { Mat4::IDENTITY }).collect();
            joints.push(at);
            inverse.push(Mat4::IDENTITY);
            self.builder.skin(joints, &inverse)
        });
        let weights = channels(mesh).map(|channel| channel.weight as f32).collect();
        let target = self.builder.node_mut(at);
        target.mesh = Some(index);
        target.skin = skin;
        target.weights = weights;
    }

    fn clip(&mut self, stack: &ufbx::AnimStack) -> Result<Clip> {
        let baked = ufbx::bake_anim(self.scene, &stack.anim, ufbx::BakeOpts { trim_start_time: true, ..Default::default() }).map_err(|error| anyhow!("{error:?}"))?;
        let mut tracks = Vec::new();
        for from in &baked.nodes {
            let Some(node) = self.nodes.get(&from.typed_id).copied() else { continue };
            let rest = &self.scene.nodes[from.typed_id as usize].local_transform;
            for (path, keys, still, rest) in [("translation", &from.translation_keys, from.constant_translation, vector(rest.translation)), ("scale", &from.scale_keys, from.constant_scale, vector(rest.scale))] {
                let count = if still { 1.min(keys.len()) } else { keys.len() };
                let keys = &keys.as_ref()[..count];
                if still && keys.iter().all(|key| vector(key.value).abs_diff_eq(rest, 1e-6)) {
                    continue;
                }
                tracks.push(Track { node, path, step: false, times: keys.iter().map(|key| key.time as f32).collect(), values: keys.iter().flat_map(|key| vector(key.value).to_array()).collect() });
            }
            let count = if from.constant_rotation { 1.min(from.rotation_keys.len()) } else { from.rotation_keys.len() };
            let keys = &from.rotation_keys.as_ref()[..count];
            if from.constant_rotation && keys.iter().all(|key| turn(key.value).dot(turn(rest.rotation)).abs() > 1.0 - 1e-6) {
                continue;
            }
            tracks.push(Track { node, path: "rotation", step: false, times: keys.iter().map(|key| key.time as f32).collect(), values: keys.iter().flat_map(|key| turn(key.value).to_array()).collect() });
        }
        let percents: HashMap<u32, &[ufbx::BakedVec3]> = baked.elements.iter().filter_map(|element| Some((element.element_id, element.props.iter().find(|prop| &*prop.name == "DeformPercent").map(|prop| prop.keys.as_ref())?))).collect();
        for node in &self.scene.nodes {
            let (Some(mesh), Some(index)) = (&node.mesh, self.nodes.get(&node.element.typed_id)) else { continue };
            let mut times: Vec<f64> = channels(mesh).filter_map(|channel| percents.get(&channel.element.element_id)).flat_map(|keys| keys.iter().map(|key| key.time)).collect();
            if times.is_empty() || self.builder.node_mut(*index).mesh.is_none() {
                continue;
            }
            times.sort_by(f64::total_cmp);
            times.dedup();
            let value = |channel: &ufbx::BlendChannel, time: f64| percents.get(&channel.element.element_id).map_or(channel.weight, |keys| ufbx::evaluate_baked_vec3(keys, time).x / 100.0) as f32;
            let values = times.iter().flat_map(|time| channels(mesh).map(move |channel| value(channel, *time))).collect();
            tracks.push(Track { node: *index, path: "weights", step: false, times: times.iter().map(|time| *time as f32).collect(), values });
        }
        let (object, action) = stack.element.name.rsplit_once('|').unwrap_or(("", &stack.element.name));
        Ok(Clip { object: object.into(), action: action.into(), tracks })
    }
}

struct Clip {
    object: String,
    action: String,
    tracks: Vec<Track>,
}

impl Clip {
    fn replays(&self, other: &Clip) -> bool {
        self.tracks.iter().filter(|track| track.times.len() > 1).all(|track| other.tracks.iter().any(|known| known.path == track.path && known.values == track.values))
    }

    fn absorb(&mut self, other: Clip) {
        for track in other.tracks {
            match self.tracks.iter_mut().find(|known| known.node == track.node && known.path == track.path) {
                Some(known) if known.times.len() < 2 => *known = track,
                Some(_) => {}
                None => self.tracks.push(track),
            }
        }
    }
}

// Blender writes one animation per object, named "object|action", and also plays actions on objects they were not made for.
fn joined(clips: Vec<Clip>) -> Vec<Clip> {
    let actions: HashMap<String, BTreeSet<String>> = clips.iter().fold(HashMap::new(), |mut all, clip| {
        all.entry(clip.object.clone()).or_insert_with(BTreeSet::new).insert(clip.action.clone());
        all
    });
    let fits = |known: &Clip, clip: &Clip| {
        let shared = &actions[&clip.object];
        !clip.object.is_empty() && known.object != clip.object && known.action == clip.action && actions[&known.object] == *shared && (shared.len() == 1 || !clip.replays(known))
    };
    let mut out: Vec<Clip> = Vec::new();
    for clip in clips {
        match out.iter_mut().find(|known| fits(known, &clip)) {
            Some(known) => known.absorb(clip),
            None => out.push(clip),
        }
    }
    out
}

fn channels(mesh: &ufbx::Mesh) -> impl Iterator<Item = &ufbx::BlendChannel> {
    mesh.blend_deformers.iter().flat_map(|deformer| deformer.channels.iter()).map(|channel| &**channel)
}

fn lower_detail(name: &str) -> Option<String> {
    let at = name.to_ascii_lowercase().rfind("_lod")?;
    let level: u32 = name.get(at + 4..)?.parse().ok()?;
    (level > 0).then(|| format!("{}_lod0", name[..at].to_ascii_lowercase()))
}

fn swatches(names: &[String]) -> String {
    let faces = [(Vec3::Z, Vec3::X, Vec3::Y), (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y), (Vec3::X, Vec3::NEG_Z, Vec3::Y), (Vec3::NEG_X, Vec3::Z, Vec3::Y), (Vec3::Y, Vec3::X, Vec3::NEG_Z), (Vec3::NEG_Y, Vec3::X, Vec3::Z)];
    let mut text = String::from("vt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\n");
    for (normal, ..) in faces {
        text += &format!("vn {} {} {}\n", normal.x, normal.y, normal.z);
    }
    for (index, name) in names.iter().enumerate() {
        let center = Vec3::Y * 0.5;
        text += &format!("o {name}\nusemtl {name}\n");
        for (normal, across, up) in faces {
            for (u, v) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let point = center + (normal + across * u + up * v) * 0.5;
                text += &format!("v {} {} {}\n", point.x, point.y, point.z);
            }
        }
        for (face, _) in faces.iter().enumerate() {
            let corners: Vec<String> = (0..4).map(|corner| format!("{}/{}/{}", (index * 6 + face) * 4 + corner + 1, corner + 1, face + 1)).collect();
            text += &format!("f {}\n", corners.join(" "));
        }
    }
    text
}

pub fn read_library(bytes: &[u8], folder: Option<&Path>) -> Result<File> {
    let mut names: Vec<String> = String::from_utf8_lossy(bytes).lines().filter_map(|line| line.trim().strip_prefix("newmtl")).map(|name| name.trim().to_string()).filter(|name| !name.is_empty()).collect();
    let mut seen = HashSet::new();
    names.retain(|name| seen.insert(name.clone()));
    if names.is_empty() {
        bail!("this materials file has no materials in it");
    }
    let mut file = load(swatches(&names).as_bytes(), bytes.to_vec(), Builder::new(folder, Mat4::IDENTITY), true)?;
    file.swatches = names;
    Ok(file)
}

pub fn read(bytes: &[u8], folder: Option<&Path>, obj: bool) -> Result<File> {
    let mut builder = Builder::new(folder, Mat4::IDENTITY);
    let library = if obj { libraries(bytes, &mut builder) } else { Vec::new() };
    load(bytes, library, builder, obj)
}

fn load(bytes: &[u8], library: Vec<u8>, builder: Builder, obj: bool) -> Result<File> {
    let blender = obj && [bytes, &library].iter().any(|text| text[..text.len().min(200)].windows(7).any(|word| word == b"Blender"));
    let options = ufbx::LoadOpts {
        clean_skin_weights: true,
        use_blender_pbr_material: true,
        generate_missing_normals: true,
        geometry_transform_handling: ufbx::GeometryTransformHandling::HelperNodes,
        inherit_mode_handling: ufbx::InheritModeHandling::Compensate,
        handedness_conversion_axis: ufbx::MirrorAxis::X,
        target_axes: ufbx::CoordinateAxes::right_handed_y_up(),
        target_unit_meters: 1.0,
        file_format: if obj { FileFormat::Obj } else { FileFormat::Fbx },
        obj_mtl_data: library.as_slice().into(),
        ..Default::default()
    };
    let root = ufbx::load_memory(bytes, options).map_err(|error| anyhow!("{}", error.description))?;
    let scene: &ufbx::Scene = &root;
    let linear = blender || matches!(scene.metadata.exporter, Exporter::BlenderBinary | Exporter::BlenderAscii);
    let mut import = Import { scene, builder, obj, linear, images: HashMap::new(), materials: HashMap::new(), meshes: HashMap::new(), nodes: HashMap::new() };

    let mut skipped: HashSet<u32> = HashSet::new();
    for node in &scene.nodes {
        let parent = node.parent.as_ref().map(|parent| parent.element.typed_id);
        let at = parent.and_then(|parent| import.nodes.get(&parent)).copied().unwrap_or(0);
        let local = &node.local_transform;
        let index = import.builder.node(at, moved(vector(local.translation), turn(local.rotation), vector(local.scale)));
        import.nodes.insert(node.element.typed_id, index);
        if node.attrib_type == ElementType::LodGroup {
            skipped.extend(node.children.iter().skip(1).map(|child| child.element.typed_id));
        }
        if parent.is_some_and(|parent| skipped.contains(&parent)) {
            skipped.insert(node.element.typed_id);
        }
    }
    let names: HashSet<String> = scene.nodes.iter().filter(|node| node.mesh.is_some()).map(|node| node.element.name.to_ascii_lowercase()).collect();
    let wanted = |node: &ufbx::Node| node.visible && !skipped.contains(&node.element.typed_id) && !COLLISION.iter().any(|prefix| node.element.name.starts_with(prefix)) && lower_detail(&node.element.name).is_none_or(|best| !names.contains(&best));
    let choosy = scene.nodes.iter().any(|node| node.mesh.is_some() && wanted(node));
    for node in &scene.nodes {
        if let Some(mesh) = node.mesh.as_ref().filter(|_| !choosy || wanted(node)) {
            import.attach(node, mesh);
        }
    }
    let mut clips = Vec::new();
    for stack in &scene.anim_stacks {
        match import.clip(stack) {
            Ok(clip) => clips.push(clip),
            Err(error) => import.builder.problems.push(format!("Animation \"{}\" was skipped: {error}", &*stack.element.name)),
        }
    }
    for clip in joined(clips) {
        import.builder.clip(Some(clip.action).filter(|name| !name.is_empty()), clip.tracks);
    }
    Ok(import.builder.finish())
}
