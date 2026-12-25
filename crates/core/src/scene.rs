use crate::formats;
use crate::gltf::{self, DracoMesh, File, GuiLight, Primitive, TextureInfo};
use crate::image::Pixels;
use crate::rig::{Pose, Rig};
use anyhow::{Context, Result, bail, ensure};
use glam::{Mat3, Mat4, Quat, Vec2, Vec3, Vec4};
use rayon::prelude::*;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
    pub uv0: [f32; 2],
    pub uv1: [f32; 2],
    pub color: [u16; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SkinVertex {
    pub joints: [u16; 4],
    pub weights: [u16; 4],
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Topology {
    Triangles,
    Lines,
    Points,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Motion {
    Still,
    Node(usize),
    Skin(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Alpha {
    Opaque,
    Mask,
    Blend,
}

pub struct Batch {
    pub material: usize,
    pub topology: Topology,
    pub motion: Motion,
    pub mirrored: bool,
    pub grounded: bool,
    pub first_index: u32,
    pub index_count: u32,
    pub center: Vec3,
}

pub struct Morph {
    pub node: usize,
    pub first_vertex: usize,
    base: Vec<Vertex>,
    targets: Vec<MorphTarget>,
}

struct MorphTarget {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
}

#[derive(Clone, Copy)]
pub struct TextureRef {
    pub texture: usize,
    pub second_uv: bool,
    pub rows: [[f32; 3]; 2],
}

pub const SLOTS: usize = 5;
pub const BASE: usize = 0;
pub const SURFACE: usize = 1;
pub const NORMAL: usize = 2;
pub const OCCLUSION: usize = 3;
pub const EMISSIVE: usize = 4;

const SOFT_EDGE: usize = 8;
pub const UNSURE_ALPHA: &str = "UNSURE";
pub const SHADE: &str = "_SHADE";
// model.hlsl tells these apart from real tangents, whose w is 1 or -1
const SHADED: f32 = 2.0;
const GROUND_THICKNESS: f32 = 0.005;
const GROUND_WIDTH: f32 = 0.5;
const GROUND_HEIGHT: f32 = 0.15;
const MASS_BINS: usize = 1024;
const MASS_TRIM: f64 = 0.005;

pub struct Material {
    pub base: [f32; 4],
    pub emissive: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
    pub normal_scale: f32,
    pub occlusion: f32,
    pub cutoff: f32,
    pub f0: [f32; 3],
    pub specular: f32,
    pub clearcoat: f32,
    pub clearcoat_roughness: f32,
    pub transmission: f32,
    pub specular_glossiness: bool,
    pub unlit: bool,
    pub unsure_alpha: bool,
    pub double_sided: bool,
    pub sides_given: bool,
    pub alpha: Alpha,
    pub flipbook: Vec<([f32; 2], f32)>,
    pub interpolate: bool,
    pub textures: [Option<TextureRef>; SLOTS],
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Wrap {
    Repeat,
    Mirror,
    Clamp,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sampling {
    pub nearest: bool,
    pub wrap: [Wrap; 2],
}

pub struct Texture {
    pub image: usize,
    pub srgb: bool,
    pub sampling: Sampling,
}

pub struct Scene {
    pub vertices: Vec<Vertex>,
    pub skin: Vec<SkinVertex>,
    pub indices: Vec<u32>,
    pub batches: Vec<Batch>,
    pub morphs: Vec<Morph>,
    pub materials: Vec<Material>,
    pub names: Vec<String>,
    pub textures: Vec<Texture>,
    pub images: Vec<Option<Pixels>>,
    pub rig: Rig,
    pub outline: Vec<Vec3>,
    pub low: Vec3,
    pub high: Vec3,
    pub mass: (Vec3, Vec3),
    pub floor: f32,
    pub triangles: usize,
    pub problems: Vec<String>,
    pub swatches: Vec<String>,
    pub files: Vec<PathBuf>,
    pub gui: Option<GuiLight>,
}

struct Shape {
    vertices: Vec<Vertex>,
    skin: Option<Vec<SkinVertex>>,
    targets: Vec<MorphTarget>,
    draco: Option<Vec<u32>>,
}

fn gather<T: Copy>(from: Cow<[T]>, kept: Option<&[u32]>) -> Vec<T> {
    match kept {
        Some(kept) if !from.is_empty() => kept.iter().map(|index| from[*index as usize]).collect(),
        _ => from.into_owned(),
    }
}

enum Held<'a> {
    Shared(&'a Shape),
    Own(Shape),
}

impl Held<'_> {
    fn shape(&self) -> &Shape {
        match self {
            Held::Shared(shape) => shape,
            Held::Own(shape) => shape,
        }
    }

    fn take(self, kept: Option<&[u32]>) -> (Vec<Vertex>, Vec<SkinVertex>, Vec<MorphTarget>) {
        match self {
            Held::Shared(shape) => (
                gather((&shape.vertices).into(), kept),
                gather(shape.skin.as_deref().unwrap_or_default().into(), kept),
                shape.targets.iter().map(|target| MorphTarget { positions: gather((&target.positions).into(), kept), normals: gather((&target.normals).into(), kept) }).collect(),
            ),
            Held::Own(shape) => (
                gather(shape.vertices.into(), kept),
                gather(shape.skin.unwrap_or_default().into(), kept),
                shape.targets.into_iter().map(|target| MorphTarget { positions: gather(target.positions.into(), kept), normals: gather(target.normals.into(), kept) }).collect(),
            ),
        }
    }
}

struct Instance<'a> {
    node: usize,
    offset: Mat4,
    skin: Option<usize>,
    primitive: &'a Primitive,
    shape: usize,
}

struct Piece {
    material: usize,
    topology: Topology,
    motion: Motion,
    mirrored: bool,
    vertices: Vec<Vertex>,
    skin: Vec<SkinVertex>,
    indices: Vec<u32>,
    targets: Vec<MorphTarget>,
    node: usize,
    posed: Vec<Vec3>,
    see_through: bool,
    grounded: bool,
}

type ShapeKey = (BTreeMap<String, usize>, Vec<BTreeMap<String, usize>>, Option<u64>);

fn swatch_pieces(file: &File, materials: Vec<Material>, pieces: &[Piece]) -> (Vec<Material>, Vec<Piece>, Vec<String>) {
    let default = materials.len() - 1;
    let mut used: Vec<usize> = pieces.iter().filter(|piece| !piece.indices.is_empty()).map(|piece| piece.material).collect();
    used.sort();
    used.dedup();
    let names = used.iter().map(|&material| material_name(file, material, default)).collect();
    let cubes = used.iter().enumerate().map(|(index, &material)| swatch(index, pieces.iter().any(|piece| piece.material == material && piece.see_through))).collect();
    let mut materials: Vec<Option<Material>> = materials.into_iter().map(Some).collect();
    let kept = used.iter().map(|&material| materials[material].take().expect("each material is used once")).collect();
    (kept, cubes, names)
}

fn material_name(file: &File, material: usize, default: usize) -> String {
    match file.document.materials.get(material).and_then(|material| material.name.clone()).filter(|name| !name.trim().is_empty()) {
        Some(name) => name,
        None if material == default => "Default".to_string(),
        None => format!("Material {}", material + 1),
    }
}

fn swatch(material: usize, see_through: bool) -> Piece {
    let faces = [(Vec3::Z, Vec3::X, Vec3::Y), (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y), (Vec3::X, Vec3::NEG_Z, Vec3::Y), (Vec3::NEG_X, Vec3::Z, Vec3::Y), (Vec3::Y, Vec3::X, Vec3::NEG_Z), (Vec3::NEG_Y, Vec3::X, Vec3::Z)];
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for (normal, across, up) in faces {
        let first = vertices.len() as u32;
        for (u, v) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            let position = Vec3::Y * 0.5 + (normal + across * u + up * v) * 0.5;
            let uv = [(u + 1.0) / 2.0, (1.0 - v) / 2.0];
            vertices.push(Vertex { position: position.to_array(), normal: normal.to_array(), uv0: uv, uv1: uv, color: [u16::MAX; 4], ..Default::default() });
        }
        indices.extend([0, 1, 2, 0, 2, 3].map(|corner| first + corner));
    }
    let posed = vertices.iter().map(|vertex| Vec3::from(vertex.position)).collect();
    Piece { material, topology: Topology::Triangles, motion: Motion::Still, mirrored: false, vertices, skin: Vec::new(), indices, targets: Vec::new(), node: 0, posed, see_through, grounded: false }
}

fn quantize(value: f32) -> u16 {
    (value.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16
}

fn shape_key(primitive: &Primitive) -> ShapeKey {
    let sorted = |map: &HashMap<String, usize>| map.iter().map(|(name, index)| (name.clone(), *index)).collect();
    (sorted(&primitive.attributes), primitive.targets.iter().map(sorted).collect(), primitive.extensions["KHR_draco_mesh_compression"]["bufferView"].as_u64())
}

fn load_shape(file: &File, primitive: &Primitive) -> Result<Shape> {
    let draco = file.draco(primitive)?;
    fn read<const N: usize>(file: &File, draco: &Option<DracoMesh>, primitive: &Primitive, name: &str) -> Result<Option<Vec<[f32; N]>>> {
        if let Some(values) = draco.as_ref().and_then(|mesh| mesh.floats::<N>(name)) {
            return Ok(Some(values));
        }
        primitive.attributes.get(name).map(|accessor| file.floats::<N>(*accessor)).transpose()
    }
    let positions = read::<3>(file, &draco, primitive, "POSITION")?.context("a mesh has no positions")?;
    let count = positions.len();
    let mut vertices: Vec<Vertex> = positions.into_iter().map(|position| Vertex { position, color: [u16::MAX; 4], ..Default::default() }).collect();
    if let Some(values) = read::<3>(file, &draco, primitive, "NORMAL")? {
        vertices.iter_mut().zip(values).for_each(|(vertex, value)| vertex.normal = value);
    }
    if let Some(values) = read::<4>(file, &draco, primitive, "TANGENT")? {
        vertices.iter_mut().zip(values).for_each(|(vertex, value)| vertex.tangent = value);
    }
    if let Some(values) = read::<3>(file, &draco, primitive, SHADE)? {
        for (vertex, [x, y, z]) in vertices.iter_mut().zip(values).filter(|(_, value)| *value != [0.0; 3]) {
            vertex.tangent = [x, y, z, SHADED];
        }
    }
    if let Some(values) = read::<2>(file, &draco, primitive, "TEXCOORD_0")? {
        vertices.iter_mut().zip(values).for_each(|(vertex, value)| vertex.uv0 = value);
    }
    if let Some(values) = read::<2>(file, &draco, primitive, "TEXCOORD_1")? {
        vertices.iter_mut().zip(values).for_each(|(vertex, value)| vertex.uv1 = value);
    }
    let colors = match draco.as_ref().and_then(|mesh| mesh.floats::<4>("COLOR_0")) {
        Some(colors) => Some(colors),
        None => primitive.attributes.get("COLOR_0").map(|accessor| file.colors(*accessor)).transpose()?,
    };
    if let Some(values) = colors {
        vertices.iter_mut().zip(values).for_each(|(vertex, value)| vertex.color = value.map(quantize));
    }
    let joints = match draco.as_ref().and_then(|mesh| mesh.floats::<4>("JOINTS_0")) {
        Some(joints) => Some(joints.into_iter().map(|row| row.map(|v| v as u32)).collect()),
        None => primitive.attributes.get("JOINTS_0").map(|accessor| file.uints::<4>(*accessor)).transpose()?,
    };
    let weights = read::<4>(file, &draco, primitive, "WEIGHTS_0")?;
    let skin = joints.zip(weights).map(|(joints, weights): (Vec<[u32; 4]>, _)| {
        let mut skin: Vec<SkinVertex> = joints
            .into_iter()
            .zip(weights)
            .map(|(joints, weights)| {
                let total: f32 = weights.iter().sum();
                let scale = if total > 0.0 { 1.0 / total } else { 0.0 };
                SkinVertex { joints: joints.map(|joint| joint.min(u16::MAX as u32) as u16), weights: weights.map(|weight| quantize(weight * scale)) }
            })
            .collect();
        skin.resize(count, SkinVertex::default());
        skin
    });
    let targets = primitive
        .targets
        .iter()
        .map(|target| {
            let read = |name: &str| -> Result<Vec<[f32; 3]>> {
                let mut values = target.get(name).map(|accessor| file.floats::<3>(*accessor)).transpose()?.unwrap_or_default();
                if !values.is_empty() {
                    values.resize(count, [0.0; 3]);
                }
                Ok(values)
            };
            Ok(MorphTarget { positions: read("POSITION")?, normals: read("NORMAL")? })
        })
        .collect::<Result<_>>()?;
    Ok(Shape { vertices, skin, targets, draco: draco.map(|mesh| mesh.indices()) })
}

fn blend_targets(base: &[Vertex], targets: &[MorphTarget], weights: &[f32], out: &mut [Vertex]) {
    out.copy_from_slice(base);
    for (target, weight) in targets.iter().zip(weights).filter(|(_, weight)| **weight != 0.0) {
        for (vertex, delta) in out.iter_mut().zip(&target.positions) {
            vertex.position = (Vec3::from(vertex.position) + Vec3::from(*delta) * *weight).to_array();
        }
        for (vertex, delta) in out.iter_mut().zip(&target.normals) {
            vertex.normal = (Vec3::from(vertex.normal) + Vec3::from(*delta) * *weight).to_array();
        }
    }
}

impl Morph {
    pub fn vertex_count(&self) -> usize {
        self.base.len()
    }

    pub fn apply(&self, weights: &[f32], out: &mut [Vertex]) {
        blend_targets(&self.base, &self.targets, weights, out);
    }
}

fn transform(vertex: &mut Vertex, matrix: &Mat4, normals: &Mat3) {
    vertex.position = matrix.transform_point3(Vec3::from(vertex.position)).to_array();
    vertex.normal = (*normals * Vec3::from(vertex.normal)).normalize_or_zero().to_array();
    let tangent = Vec4::from(vertex.tangent);
    vertex.tangent = matrix.transform_vector3(tangent.truncate()).normalize_or_zero().extend(tangent.w).to_array();
}

fn cofactor(matrix: &Mat4) -> Mat3 {
    let m = Mat3::from_mat4(*matrix);
    let flip = if m.determinant() < 0.0 { -1.0 } else { 1.0 };
    Mat3::from_cols(m.y_axis.cross(m.z_axis) * flip, m.z_axis.cross(m.x_axis) * flip, m.x_axis.cross(m.y_axis) * flip)
}

fn skin_matrix(skin: &SkinVertex, joints: &[Mat4]) -> Mat4 {
    let mut total = Mat4::ZERO;
    for (joint, weight) in skin.joints.iter().zip(skin.weights).filter(|(_, weight)| *weight > 0) {
        total += joints.get(*joint as usize).copied().unwrap_or(Mat4::IDENTITY) * (weight as f32 / 65535.0);
    }
    if total == Mat4::ZERO { Mat4::IDENTITY } else { total }
}

fn to_list(mode: u32, source: Vec<u32>) -> Result<(Topology, Vec<u32>)> {
    let pairs = |closed: bool| {
        let mut out: Vec<u32> = source.windows(2).flatten().copied().collect();
        if closed && source.len() > 2 {
            out.extend([source[source.len() - 1], source[0]]);
        }
        out
    };
    Ok(match mode {
        0 => (Topology::Points, source),
        1 => (Topology::Lines, source),
        2 => (Topology::Lines, pairs(true)),
        3 => (Topology::Lines, pairs(false)),
        4 => (Topology::Triangles, source),
        5 => (Topology::Triangles, source.windows(3).enumerate().flat_map(|(i, t)| if i % 2 == 0 { [t[0], t[1], t[2]] } else { [t[1], t[0], t[2]] }).collect()),
        6 => (Topology::Triangles, source.windows(2).skip(1).flat_map(|t| [t[0], t[1], source[0]]).collect()),
        other => bail!("unknown primitive mode {other}"),
    })
}

fn build_piece(file: &File, instance: &Instance, held: Held, rig: &Rig, rest: &Pose, moving: &[bool], default_material: usize) -> Result<Piece> {
    let primitive = instance.primitive;
    let shape = held.shape();
    let count = shape.vertices.len();
    let source = match (&shape.draco, primitive.indices) {
        (Some(indices), _) => indices.clone(),
        (None, Some(accessor)) => file.uints::<1>(accessor)?.into_iter().map(|[index]| index).collect(),
        (None, None) => (0..count as u32).collect(),
    };
    let mode = if shape.draco.is_some() { 4 } else { primitive.mode };
    let (topology, mut indices) = to_list(mode, source)?;
    let group = match topology {
        Topology::Triangles => 3,
        Topology::Lines => 2,
        Topology::Points => 1,
    };
    indices.truncate(indices.len() / group * group);
    ensure!(indices.iter().all(|index| (*index as usize) < count), "a mesh uses vertices that do not exist");

    let kept: Option<Vec<u32>> = (indices.len() < count).then(|| {
        let mut slots = vec![u32::MAX; count];
        let mut kept = Vec::new();
        for index in indices.iter_mut() {
            let slot = &mut slots[*index as usize];
            if *slot == u32::MAX {
                *slot = kept.len() as u32;
                kept.push(*index);
            }
            *index = *slot;
        }
        kept
    });
    let skin_index = instance.skin.filter(|_| shape.skin.is_some());
    let (mut vertices, mut skin, mut targets) = held.take(kept.as_deref());
    if skin_index.is_none() {
        skin = Vec::new();
    }

    let morphing = !targets.is_empty() && rig.morphing(instance.node);
    let moves = match skin_index {
        Some(index) => rig.skins[index].joints.iter().any(|joint| moving[*joint]),
        None => moving[instance.node],
    };
    let motion = match skin_index {
        Some(index) if moves || morphing => Motion::Skin(index),
        None if moves || morphing => Motion::Node(instance.node),
        _ => Motion::Still,
    };
    let mut base = Vec::new();
    if !targets.is_empty() {
        base = vertices.clone();
        blend_targets(&base, &targets, &rest.weights[instance.node], &mut vertices);
    }
    let still = motion == Motion::Still;
    let pose = |vertex: &mut Vertex, matrix: &Mat4, normals: &Mat3| {
        let posed = matrix.transform_point3(Vec3::from(vertex.position));
        if still {
            transform(vertex, matrix, normals);
        }
        posed
    };
    let mut mirrored = false;
    let posed: Vec<Vec3> = match skin_index {
        Some(index) => {
            let joints: Vec<Mat4> = rig.skins[index].matrices(&rest.globals).collect();
            let matrices = skin.iter().map(|skin| skin_matrix(skin, &joints));
            vertices.iter_mut().zip(matrices).map(|(vertex, matrix)| pose(vertex, &matrix, &cofactor(&matrix))).collect()
        }
        None => {
            let matrix = rest.globals[instance.node] * instance.offset;
            let normals = cofactor(&matrix);
            mirrored = matrix.determinant() < 0.0;
            vertices.iter_mut().map(|vertex| pose(vertex, &matrix, &normals)).collect()
        }
    };
    if still {
        skin = Vec::new();
        targets = Vec::new();
        if mirrored && topology == Topology::Triangles {
            indices.as_chunks_mut::<3>().0.iter_mut().for_each(|triangle| triangle.swap(1, 2));
        }
        mirrored = false;
    } else {
        if morphing {
            vertices = base;
        } else {
            targets = Vec::new();
        }
        if instance.offset != Mat4::IDENTITY {
            let normals = cofactor(&instance.offset);
            vertices.iter_mut().for_each(|vertex| transform(vertex, &instance.offset, &normals));
            targets.iter_mut().flat_map(|target| &mut target.positions).for_each(|delta| *delta = instance.offset.transform_vector3(Vec3::from(*delta)).to_array());
        }
    }
    let see_through = vertices.iter().any(|vertex| vertex.color[3] < 65000);
    Ok(Piece { material: primitive.material.unwrap_or(default_material), topology, motion, mirrored, vertices, skin, indices, targets, node: instance.node, posed, see_through, grounded: false })
}

fn instance_offsets(file: &File, extensions: &Value) -> Result<Option<Vec<Mat4>>> {
    let attributes = &extensions["EXT_mesh_gpu_instancing"]["attributes"];
    if !attributes.is_object() {
        return Ok(None);
    }
    let index = |name: &str| attributes[name].as_u64().map(|index| index as usize);
    let translations = index("TRANSLATION").map(|i| file.floats::<3>(i)).transpose()?;
    let rotations = index("ROTATION").map(|i| file.floats::<4>(i)).transpose()?;
    let scales = index("SCALE").map(|i| file.floats::<3>(i)).transpose()?;
    let count = [translations.as_ref().map(Vec::len), rotations.as_ref().map(Vec::len), scales.as_ref().map(Vec::len)].into_iter().flatten().min().unwrap_or(0);
    Ok(Some(
        (0..count)
            .map(|i| {
                let translation = translations.as_ref().map_or(Vec3::ZERO, |v| Vec3::from(v[i]));
                let rotation = rotations.as_ref().map_or(Quat::IDENTITY, |v| Quat::from_array(v[i]).normalize());
                let scale = scales.as_ref().map_or(Vec3::ONE, |v| Vec3::from(v[i]));
                Mat4::from_scale_rotation_translation(scale, rotation, translation)
            })
            .collect(),
    ))
}

fn collect_instances<'a>(file: &'a File) -> Result<(Vec<Instance<'a>>, Vec<&'a Primitive>)> {
    let document = &file.document;
    let mut stack: Vec<usize> = match document.scenes.get(document.scene.unwrap_or(0)) {
        Some(scene) => scene.nodes.iter().rev().copied().collect(),
        None => {
            let mut root = vec![true; document.nodes.len()];
            document.nodes.iter().flat_map(|node| &node.children).for_each(|child| root[*child] = false);
            (0..document.nodes.len()).filter(|node| root[*node]).rev().collect()
        }
    };
    let mut shapes: HashMap<ShapeKey, usize> = HashMap::new();
    let mut sources = Vec::new();
    let mut instances = Vec::new();
    let mut seen = vec![false; document.nodes.len()];
    while let Some(index) = stack.pop() {
        let node = document.nodes.get(index).with_context(|| format!("node {index} is missing"))?;
        if std::mem::replace(&mut seen[index], true) {
            continue;
        }
        stack.extend(node.children.iter().rev());
        let Some(mesh) = node.mesh else { continue };
        let mesh = document.meshes.get(mesh).with_context(|| format!("mesh {mesh} is missing"))?;
        ensure!(node.skin.is_none_or(|skin| skin < document.skins.len()), "a node uses a skin that does not exist");
        let offsets = instance_offsets(file, &node.extensions)?.unwrap_or_else(|| vec![Mat4::IDENTITY]);
        for primitive in &mesh.primitives {
            ensure!(primitive.material.is_none_or(|material| material < document.materials.len()), "a mesh uses a material that does not exist");
            let shape = *shapes.entry(shape_key(primitive)).or_insert_with(|| {
                sources.push(primitive);
                sources.len() - 1
            });
            instances.extend(offsets.iter().map(|offset| Instance { node: index, offset: *offset, skin: node.skin, primitive, shape }));
        }
    }
    Ok((instances, sources))
}

fn sampling(sampler: gltf::Sampler) -> Sampling {
    let wrap = |mode| match mode {
        Some(33071) => Wrap::Clamp,
        Some(33648) => Wrap::Mirror,
        _ => Wrap::Repeat,
    };
    Sampling { nearest: sampler.mag_filter == Some(9728), wrap: [wrap(sampler.wrap_s), wrap(sampler.wrap_t)] }
}

fn texture_rows(info: &TextureInfo) -> ([[f32; 3]; 2], u32) {
    let extension = &info.extensions["KHR_texture_transform"];
    let pair = |name: &str, default: f32| [0, 1].map(|i| extension[name][i].as_f64().map_or(default, |v| v as f32));
    let (offset, scale) = (pair("offset", 0.0), pair("scale", 1.0));
    let (sin, cos) = extension["rotation"].as_f64().map_or(0.0, |v| v as f32).sin_cos();
    let set = extension["texCoord"].as_u64().map_or(info.tex_coord, |v| v as u32);
    ([[cos * scale[0], sin * scale[1], offset[0]], [-sin * scale[0], cos * scale[1], offset[1]]], set)
}

struct Textures<'a> {
    file: &'a File,
    list: Vec<Texture>,
    known: HashMap<(usize, bool, Sampling), usize>,
}

impl Textures<'_> {
    fn add(&mut self, info: Option<&TextureInfo>, srgb: bool) -> Result<Option<TextureRef>> {
        let Some(info) = info else { return Ok(None) };
        let document = &self.file.document;
        let source = document.textures.get(info.index).with_context(|| format!("texture {} is missing", info.index))?;
        let Some(image) = source.image() else { return Ok(None) };
        ensure!(image < document.images.len(), "image {image} is missing");
        let sampling = sampling(source.sampler.and_then(|index| document.samplers.get(index)).copied().unwrap_or_default());
        let texture = *self.known.entry((image, srgb, sampling)).or_insert_with(|| {
            self.list.push(Texture { image, srgb, sampling });
            self.list.len() - 1
        });
        let (rows, set) = texture_rows(info);
        Ok(Some(TextureRef { texture, second_uv: set == 1, rows }))
    }
}

pub const FLIPBOOK: &str = "FOCUSVIEWER_flipbook";
pub const TICKS_PER_SECOND: f32 = 20.0;

fn flipbook(extension: &Value) -> Vec<([f32; 2], f32)> {
    let number = |value: &Value| value.as_f64().unwrap_or(0.0) as f32;
    let frames = extension["frames"].as_array().map_or(&[][..], Vec::as_slice);
    frames.iter().map(|frame| ([number(&frame[0]), number(&frame[1])], number(&frame[2]).max(1e-3))).collect()
}

fn load_material(source: &gltf::Material, textures: &mut Textures) -> Result<Material> {
    let pbr = &source.pbr_metallic_roughness;
    let extension = |name: &str| &source.extensions[name];
    let number = |value: &Value, default: f32| value.as_f64().map_or(default, |v| v as f32);
    let triple = |value: &Value, default: f32| [0, 1, 2].map(|i| number(&value[i], default));
    let info = |value: &Value| -> Result<Option<TextureInfo>> { Ok(if value.is_object() { Some(serde::Deserialize::deserialize(value)?) } else { None }) };

    let ior = number(&extension("KHR_materials_ior")["ior"], 1.5);
    let reflectance = if ior > 0.0 { ((ior - 1.0) / (ior + 1.0)).powi(2) } else { 1.0 };
    let specular = extension("KHR_materials_specular");
    let strength = number(&extension("KHR_materials_emissive_strength")["emissiveStrength"], 1.0);
    let clearcoat = extension("KHR_materials_clearcoat");
    let old = extension("KHR_materials_pbrSpecularGlossiness");

    let mut material = Material {
        base: pbr.base_color_factor,
        emissive: source.emissive_factor.map(|v| v * strength),
        metallic: pbr.metallic_factor,
        roughness: pbr.roughness_factor,
        normal_scale: source.normal_texture.as_ref().map_or(1.0, |t| t.scale),
        occlusion: source.occlusion_texture.as_ref().map_or(1.0, |t| t.strength),
        cutoff: source.alpha_cutoff,
        f0: triple(&specular["specularColorFactor"], 1.0).map(|v| (v * reflectance).min(1.0)),
        specular: number(&specular["specularFactor"], 1.0),
        clearcoat: number(&clearcoat["clearcoatFactor"], 0.0),
        clearcoat_roughness: number(&clearcoat["clearcoatRoughnessFactor"], 0.0),
        transmission: number(&extension("KHR_materials_transmission")["transmissionFactor"], 0.0),
        specular_glossiness: false,
        unlit: extension("KHR_materials_unlit").is_object(),
        double_sided: source.double_sided == Some(true),
        sides_given: source.double_sided.is_some(),
        flipbook: flipbook(extension(FLIPBOOK)),
        interpolate: extension(FLIPBOOK)["interpolate"] == true,
        alpha: match source.alpha_mode.as_deref() {
            Some("MASK") => Alpha::Mask,
            Some("BLEND" | UNSURE_ALPHA) => Alpha::Blend,
            _ => Alpha::Opaque,
        },
        unsure_alpha: source.alpha_mode.as_deref() == Some(UNSURE_ALPHA),
        textures: [None; SLOTS],
    };
    if old.is_object() {
        material.specular_glossiness = true;
        material.base = [0, 1, 2, 3].map(|i| number(&old["diffuseFactor"][i], 1.0));
        material.f0 = triple(&old["specularFactor"], 1.0);
        material.roughness = number(&old["glossinessFactor"], 1.0);
        material.metallic = 0.0;
        material.textures[BASE] = textures.add(info(&old["diffuseTexture"])?.as_ref(), true)?;
        material.textures[SURFACE] = textures.add(info(&old["specularGlossinessTexture"])?.as_ref(), true)?;
    } else {
        material.textures[BASE] = textures.add(pbr.base_color_texture.as_ref(), true)?;
        material.textures[SURFACE] = textures.add(pbr.metallic_roughness_texture.as_ref(), false)?;
    }
    material.textures[NORMAL] = textures.add(source.normal_texture.as_ref(), false)?;
    material.textures[OCCLUSION] = textures.add(source.occlusion_texture.as_ref(), false)?;
    material.textures[EMISSIVE] = textures.add(source.emissive_texture.as_ref(), true)?;
    Ok(material)
}

#[derive(Clone, Copy, PartialEq)]
enum Coverage {
    Full,
    Cutout,
    SoftCutout,
    Partial,
}

fn coverage(pixels: &Pixels) -> Coverage {
    let (mut holes, mut soft) = (0usize, 0usize);
    for pixel in pixels.rgba.as_chunks::<4>().0 {
        match pixel[3] {
            255 => {}
            0 => holes += 1,
            _ => soft += 1,
        }
    }
    match (holes, soft) {
        (0, 0) => Coverage::Full,
        (_, 0) => Coverage::Cutout,
        _ if holes > 0 && soft < pixels.rgba.len() / 4 / SOFT_EDGE => Coverage::SoftCutout,
        _ => Coverage::Partial,
    }
}

fn settle_alpha(scene: &mut Scene, see_through: &[bool]) {
    let mut known: HashMap<usize, Coverage> = HashMap::new();
    for (material, see_through) in scene.materials.iter_mut().zip(see_through) {
        if material.transmission > 0.0 {
            material.alpha = Alpha::Blend;
            continue;
        }
        if material.alpha != Alpha::Blend || *see_through || material.base[3] < 1.0 {
            continue;
        }
        let image = material.textures[BASE].map(|slot| scene.textures[slot.texture].image);
        let coverage = match image.and_then(|image| scene.images[image].as_ref().map(|pixels| (image, pixels))) {
            Some((image, pixels)) => *known.entry(image).or_insert_with(|| coverage(pixels)),
            None => Coverage::Full,
        };
        match coverage {
            Coverage::Full => material.alpha = Alpha::Opaque,
            Coverage::Cutout => {
                material.alpha = Alpha::Mask;
                material.cutoff = 0.5;
            }
            Coverage::SoftCutout if material.unsure_alpha => {
                material.alpha = Alpha::Mask;
                material.cutoff = 0.5;
            }
            Coverage::Partial if material.unsure_alpha => material.alpha = Alpha::Opaque,
            Coverage::SoftCutout | Coverage::Partial => {}
        }
    }
}

fn sphere_directions(count: usize) -> Vec<Vec3> {
    let golden = std::f32::consts::PI * (3.0 - 5.0f32.sqrt());
    (0..count)
        .map(|i| {
            let y = 1.0 - 2.0 * (i as f32 + 0.5) / count as f32;
            let around = Vec2::from_angle(golden * i as f32) * (1.0 - y * y).sqrt();
            Vec3::new(around.x, y, around.y)
        })
        .collect()
}

fn outline(pieces: &[Piece]) -> Vec<Vec3> {
    let directions = sphere_directions(256);
    let chunks: Vec<&[Vec3]> = pieces.iter().flat_map(|piece| piece.posed.chunks(16384)).collect();
    let empty = || vec![(f32::NEG_INFINITY, Vec3::ZERO); directions.len()];
    let best = chunks
        .par_iter()
        .map(|chunk| {
            let mut best = empty();
            for point in chunk.iter().filter(|point| point.is_finite()) {
                for (slot, direction) in best.iter_mut().zip(&directions) {
                    let reach = direction.dot(*point);
                    if reach > slot.0 {
                        *slot = (reach, *point);
                    }
                }
            }
            best
        })
        .reduce(empty, |a, b| a.into_iter().zip(b).map(|(a, b)| if a.0 >= b.0 { a } else { b }).collect());
    best.into_iter().filter(|(reach, _)| reach.is_finite()).map(|(_, point)| point).collect()
}

fn mass(pieces: &[Piece], low: Vec3, high: Vec3) -> (Vec3, Vec3) {
    let standing: Vec<&Piece> = pieces.iter().filter(|piece| !piece.grounded && !piece.indices.is_empty()).collect();
    let chosen: Vec<&Piece> = if standing.is_empty() { pieces.iter().collect() } else { standing };
    let by_area = chosen.iter().any(|piece| piece.topology == Topology::Triangles);
    let size = (high - low).max(Vec3::splat(f32::MIN_POSITIVE));
    let bin = |point: Vec3, axis: usize| (((point[axis] - low[axis]) / size[axis] * MASS_BINS as f32) as usize).min(MASS_BINS - 1);
    let empty = || vec![[0.0f64; 3]; MASS_BINS];
    let add = |mut bins: Vec<[f64; 3]>, point: Vec3, weight: f64| {
        if point.is_finite() {
            for axis in 0..3 {
                bins[bin(point, axis)][axis] += weight;
            }
        }
        bins
    };
    let bins = chosen
        .par_iter()
        .map(|piece| {
            if !by_area {
                return piece.posed.iter().fold(empty(), |bins, point| add(bins, *point, 1.0));
            }
            if piece.topology != Topology::Triangles {
                return empty();
            }
            piece.indices.as_chunks::<3>().0.iter().fold(empty(), |bins, triangle| {
                let [a, b, c] = triangle.map(|index| piece.posed[index as usize]);
                let weight = (b - a).cross(c - a).length() as f64 / 6.0;
                [a, b, c].into_iter().fold(bins, |bins, point| add(bins, point, weight))
            })
        })
        .reduce(empty, |a, b| a.into_iter().zip(b).map(|(a, b)| [a[0] + b[0], a[1] + b[1], a[2] + b[2]]).collect());
    let mut found = (low, high);
    for axis in 0..3 {
        let total: f64 = bins.iter().map(|weights| weights[axis]).sum();
        if total.is_nan() || total <= 0.0 {
            return (low, high);
        }
        let edge = |at: usize| low[axis] + size[axis] * at as f32 / MASS_BINS as f32;
        let mut sum = 0.0;
        let first = bins.iter().position(|weights| {
            sum += weights[axis];
            sum > total * MASS_TRIM
        });
        let mut sum = 0.0;
        let last = bins.iter().rposition(|weights| {
            sum += weights[axis];
            sum > total * MASS_TRIM
        });
        let (Some(first), Some(last)) = (first, last) else { return (low, high) };
        found.0[axis] = edge(first).max(low[axis]);
        found.1[axis] = edge(last + 1).min(high[axis]);
    }
    found
}

fn bounds(pieces: &[Piece]) -> (Vec3, Vec3) {
    pieces.par_iter().flat_map_iter(|piece| piece.posed.iter().filter(|point| point.is_finite())).fold(|| (Vec3::MAX, Vec3::MIN), |(low, high), point| (low.min(*point), high.max(*point))).reduce(|| (Vec3::MAX, Vec3::MIN), |a, b| (a.0.min(b.0), a.1.max(b.1)))
}

fn read_file(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).with_context(|| format!("{} could not be read", path.display()))
}

impl Scene {
    pub fn open(path: &Path) -> Result<Self> {
        Self::parse(read_file(path)?, Some(path))
    }

    pub fn parse(bytes: Vec<u8>, path: Option<&Path>) -> Result<Self> {
        Self::load(bytes, path, false, false)
    }

    pub fn open_swatches(path: &Path) -> Result<Self> {
        Self::parse_swatches(read_file(path)?, Some(path))
    }

    pub fn parse_swatches(bytes: Vec<u8>, path: Option<&Path>) -> Result<Self> {
        Self::load(bytes, path, false, true)
    }

    pub fn open_thumbnail(path: &Path) -> Result<Self> {
        Self::parse_thumbnail(read_file(path)?, Some(path))
    }

    pub fn parse_thumbnail(bytes: Vec<u8>, path: Option<&Path>) -> Result<Self> {
        Self::load(bytes, path, true, false)
    }

    fn load(bytes: Vec<u8>, path: Option<&Path>, thumbnail: bool, swatches: bool) -> Result<Self> {
        crate::disk::take();
        let mut file = formats::read(bytes, path)?;
        let gui = file.gui.filter(|_| thumbnail).map(|(scene, light)| {
            file.document.scene = Some(scene);
            light
        });
        let mut files: Vec<PathBuf> = path.map(Path::to_path_buf).into_iter().chain(crate::disk::take()).chain(file.sources()).collect();
        files.sort();
        files.dedup();
        let mut problems = std::mem::take(&mut file.problems);
        let mut rig = Rig::load(&file, &mut problems)?;
        let mut textures = Textures { file: &file, list: Vec::new(), known: HashMap::new() };
        let mut materials = file.document.materials.iter().map(|material| load_material(material, &mut textures)).collect::<Result<Vec<_>>>()?;
        materials.push(load_material(&gltf::Material::default(), &mut textures)?);
        let textures = textures.list;

        let (pieces, images) = rayon::join(|| Self::load_pieces(&file, &rig, materials.len() - 1), || Self::load_images(&file, &textures));
        let mut pieces = pieces?;
        file.release();
        let images: Vec<Option<Pixels>> = images
            .into_iter()
            .enumerate()
            .map(|(index, image)| match image {
                Some(Ok(pixels)) => Some(pixels),
                Some(Err(error)) => {
                    problems.push(format!("Texture {} is missing: {error:#}", index + 1));
                    None
                }
                None => None,
            })
            .collect();
        for slot in materials.iter_mut().flat_map(|material| &mut material.textures) {
            *slot = slot.filter(|slot| images[textures[slot.texture].image].is_some());
        }
        ensure!(pieces.iter().any(|piece| !piece.indices.is_empty()), "the model has nothing in it to show");
        let mut names: Vec<String> = (0..materials.len()).map(|material| material_name(&file, material, materials.len() - 1)).collect();
        if swatches && file.swatches.is_empty() {
            (materials, pieces, file.swatches) = swatch_pieces(&file, materials, &pieces);
            names = file.swatches.clone();
        }

        let mut see_through = vec![false; materials.len()];
        for piece in &pieces {
            see_through[piece.material] |= piece.see_through;
        }
        if pieces.iter().all(|piece| piece.motion == Motion::Still) {
            rig.clips.clear();
        }
        let (low, high) = bounds(&pieces);
        ensure!(low.is_finite() && high.is_finite() && low.cmple(high).all(), "the model's size is not valid");
        let size = high - low;
        let mut floor = None;
        for piece in pieces.iter_mut().filter(|piece| piece.motion == Motion::Still) {
            let (under, over) = bounds(std::slice::from_ref(piece));
            let wide = over - under;
            piece.grounded = wide.y <= size.max_element() * GROUND_THICKNESS && wide.x >= size.x * GROUND_WIDTH && wide.z >= size.z * GROUND_WIDTH && over.y <= low.y + size.y * GROUND_HEIGHT;
            if piece.grounded {
                floor = Some(floor.map_or(under.y, |floor: f32| floor.min(under.y)));
            }
        }
        let mut scene = Scene { vertices: Vec::new(), skin: Vec::new(), indices: Vec::new(), batches: Vec::new(), morphs: Vec::new(), materials, names, textures, images, rig, outline: outline(&pieces), low, high, mass: mass(&pieces, low, high), floor: floor.unwrap_or(low.y), triangles: 0, problems, swatches: std::mem::take(&mut file.swatches), files, gui };
        settle_alpha(&mut scene, &see_through);
        pieces.retain(|piece| !piece.indices.is_empty());
        pieces.sort_by_key(|piece| (scene.materials[piece.material].alpha, piece.motion, piece.mirrored, piece.material, piece.topology, piece.grounded));
        scene.join(pieces)?;
        Ok(scene)
    }

    pub fn unload(&mut self) {
        self.vertices = Vec::new();
        self.skin = Vec::new();
        self.indices = Vec::new();
        self.images = Vec::new();
    }

    fn load_pieces(file: &File, rig: &Rig, default_material: usize) -> Result<Vec<Piece>> {
        let (instances, sources) = collect_instances(file)?;
        let rest = rig.pose(None);
        let moving = rig.moving();
        let mut users = vec![Vec::new(); sources.len()];
        instances.iter().enumerate().for_each(|(at, instance)| users[instance.shape].push(at));
        let pieces = sources.par_iter().zip(users).map(|(primitive, users)| {
            let build = |at: usize, held: Held| Ok((at, build_piece(file, &instances[at], held, rig, &rest, &moving, default_material)?));
            let shape = load_shape(file, primitive)?;
            let Some((last, others)) = users.split_last() else { return Ok(Vec::new()) };
            let mut pieces = others.par_iter().map(|at| build(*at, Held::Shared(&shape))).collect::<Result<Vec<_>>>()?;
            pieces.push(build(*last, Held::Own(shape))?);
            Ok(pieces)
        });
        let mut pieces = pieces.collect::<Result<Vec<_>>>()?.into_iter().flatten().collect::<Vec<_>>();
        pieces.sort_by_key(|(at, _)| *at);
        Ok(pieces.into_iter().map(|(_, piece)| piece).collect())
    }

    fn load_images(file: &File, textures: &[Texture]) -> Vec<Option<Result<Pixels>>> {
        let mut used = vec![false; file.document.images.len()];
        textures.iter().for_each(|texture| used[texture.image] = true);
        used.into_par_iter().enumerate().map(|(index, used)| used.then(|| file.image(index))).collect()
    }

    fn join(&mut self, pieces: Vec<Piece>) -> Result<()> {
        let vertex_count: usize = pieces.iter().map(|piece| piece.vertices.len()).sum();
        let index_count: usize = pieces.iter().map(|piece| piece.indices.len()).sum();
        ensure!(vertex_count < u32::MAX as usize && index_count < u32::MAX as usize, "the model is too large");
        self.vertices.reserve_exact(vertex_count);
        self.indices.reserve_exact(index_count);
        let skinned = pieces.iter().any(|piece| !piece.skin.is_empty());
        for piece in pieces {
            let first_vertex = self.vertices.len();
            let first_index = self.indices.len() as u32;
            let index_count = piece.indices.len() as u32;
            self.vertices.extend_from_slice(&piece.vertices);
            if skinned {
                self.skin.extend_from_slice(&piece.skin);
                self.skin.resize(self.vertices.len(), SkinVertex::default());
            }
            self.indices.extend(piece.indices.iter().map(|index| index + first_vertex as u32));
            if piece.topology == Topology::Triangles {
                self.triangles += index_count as usize / 3;
            }
            let center = match piece.motion {
                Motion::Node(_) => piece.vertices.iter().map(|vertex| Vec3::from(vertex.position)).sum::<Vec3>(),
                _ => piece.posed.iter().sum(),
            } / piece.posed.len().max(1) as f32;
            if !piece.targets.is_empty() {
                self.morphs.push(Morph { node: piece.node, first_vertex, base: piece.vertices, targets: piece.targets });
            }
            let key = (piece.material, piece.topology, piece.motion, piece.mirrored, piece.grounded);
            match self.batches.last_mut().filter(|batch| (batch.material, batch.topology, batch.motion, batch.mirrored, batch.grounded) == key) {
                Some(batch) => batch.index_count += index_count,
                None => self.batches.push(Batch { material: piece.material, topology: piece.topology, motion: piece.motion, mirrored: piece.mirrored, grounded: piece.grounded, first_index, index_count, center }),
            }
        }
        Ok(())
    }
}
