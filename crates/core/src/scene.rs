use crate::disk::Input;
use crate::formats;
use crate::geometry::{Geometry, HALF_UV_STRIDE, Indices, Kind, STREAMS, STRIDES, SkinVertex, Span, UV, half_uvs, pack, quantize, unpack};
use crate::gltf::{self, DracoMesh, File, GuiLight, Primitive, TextureInfo};
use crate::image::{Budget, Coverage, Pixels};
use crate::render::{texture_limit, upload_textures};
use crate::rig::{Pose, Rig};
use anyhow::{Context, Result, bail, ensure};
use bytemuck::NoUninit;
use glam::{Mat3, Mat4, Quat, Vec2, Vec3};
use rayon::prelude::*;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11ShaderResourceView};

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
    pub index_count: u32,
    pub spans: Vec<Span>,
    pub center: Vec3,
}

pub struct Morph {
    pub node: usize,
    pub first_vertex: usize,
    positions: Vec<[f32; 3]>,
    normals: Vec<u32>,
    targets: Vec<MorphTarget>,
}

struct MorphTarget {
    moved: Option<Vec<u32>>,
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

pub const UNSURE_ALPHA: &str = "UNSURE";
pub const SHADE: &str = "_SHADE";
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

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Channels {
    All,
    GreenBlue,
    Red,
}

pub struct Texture {
    pub image: usize,
    pub srgb: bool,
    pub sampling: Sampling,
    pub channels: Channels,
}

#[derive(Clone, Copy, Default)]
pub struct Load<'a> {
    pub thumbnail: Option<u32>,
    pub swatches: bool,
    pub device: Option<&'a (dyn Fn() -> Option<ID3D11Device> + Sync)>,
}

struct Loaded {
    pixels: Option<Pixels>,
    coverage: Option<Coverage>,
    views: Vec<(usize, ID3D11ShaderResourceView)>,
}

pub struct Scene {
    pub pieces: Vec<Geometry>,
    pub vertices: usize,
    pub strides: [usize; STREAMS],
    pub index_bytes: usize,
    pub batches: Vec<Batch>,
    pub morphs: Vec<Morph>,
    pub materials: Vec<Material>,
    pub names: Vec<String>,
    pub textures: Vec<Texture>,
    pub images: Vec<Option<Pixels>>,
    pub views: Vec<Option<ID3D11ShaderResourceView>>,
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

#[derive(Clone, Copy, Default)]
struct Needs {
    uv: bool,
    second_uv: bool,
    tangent: bool,
}

impl Needs {
    fn of(material: &Material) -> Self {
        let textures = || material.textures.iter().flatten();
        Self { uv: textures().any(|slot| !slot.second_uv), second_uv: textures().any(|slot| slot.second_uv), tangent: material.textures[NORMAL].is_some() }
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
    geometry: Geometry,
    targets: Vec<MorphTarget>,
    node: usize,
    posed: Vec<[f32; 3]>,
    see_through: bool,
    grounded: bool,
}

impl Piece {
    fn posed(&self) -> &[[f32; 3]] {
        if self.motion == Motion::Still { &self.geometry.positions } else { &self.posed }
    }
}

type ShapeKey = (BTreeMap<String, usize>, Vec<BTreeMap<String, usize>>, Option<u64>);

fn swatch_pieces(file: &File, materials: Vec<Material>, pieces: &[Piece]) -> (Vec<Material>, Vec<Piece>, Vec<String>) {
    let default = materials.len() - 1;
    let mut used: Vec<usize> = pieces.iter().filter(|piece| !piece.geometry.indices.is_empty()).map(|piece| piece.material).collect();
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
    let mut geometry = Geometry::default();
    let mut indices = Vec::new();
    for (normal, across, up) in faces {
        let first = geometry.positions.len() as u32;
        for (u, v) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            let position = Vec3::Y * 0.5 + (normal + across * u + up * v) * 0.5;
            geometry.positions.push(position.to_array());
            geometry.normals.push(pack(normal, Kind::Right));
            geometry.uvs.push([(u + 1.0) / 2.0, (1.0 - v) / 2.0]);
        }
        indices.extend([0, 1, 2, 0, 2, 3].map(|corner| first + corner));
    }
    geometry.second_uvs = geometry.uvs.clone();
    geometry.count = geometry.positions.len();
    geometry.indices = Indices::new(indices, 3, geometry.count);
    Piece { material, topology: Topology::Triangles, motion: Motion::Still, mirrored: false, geometry, targets: Vec::new(), node: 0, posed: Vec::new(), see_through, grounded: false }
}

fn shape_key(primitive: &Primitive) -> ShapeKey {
    let sorted = |map: &HashMap<String, usize>| map.iter().map(|(name, index)| (name.clone(), *index)).collect();
    (sorted(&primitive.attributes), primitive.targets.iter().map(sorted).collect(), primitive.extensions["KHR_draco_mesh_compression"]["bufferView"].as_u64())
}

struct Reader<'a> {
    file: &'a File,
    primitive: &'a Primitive,
    draco: Option<&'a DracoMesh>,
    slots: Option<Vec<u32>>,
    count: usize,
}

impl Reader<'_> {
    fn has(&self, name: &str) -> bool {
        self.draco.is_some_and(|mesh| mesh.has(name)) || self.primitive.attributes.contains_key(name)
    }

    fn slot(&self, index: usize) -> Option<usize> {
        match &self.slots {
            Some(slots) => slots.get(index).filter(|slot| **slot != u32::MAX).map(|slot| *slot as usize),
            None => (index < self.count).then_some(index),
        }
    }

    fn each<const N: usize>(&self, name: &str, fill: [f32; N], mut each: impl FnMut(usize, [f32; N])) -> Result<()> {
        let keep = |index: usize, row: [f32; N]| {
            if let Some(slot) = self.slot(index) {
                each(slot, row);
            }
        };
        let accessor = self.primitive.attributes.get(name).copied();
        match (self.draco.filter(|mesh| mesh.has(name)), accessor) {
            (Some(mesh), _) => mesh.each(name, fill, keep),
            (None, Some(accessor)) => self.file.each_float(accessor, fill, keep)?,
            (None, None) => {}
        }
        accessor.into_iter().for_each(|accessor| self.file.finish(accessor));
        Ok(())
    }

    fn read<const N: usize, T: Clone>(&self, name: &str, blank: T, mut make: impl FnMut(usize, [f32; N]) -> T) -> Result<Vec<T>> {
        if !self.has(name) {
            return Ok(Vec::new());
        }
        let mut out = vec![blank; self.count];
        self.each(name, [1.0; N], |slot, row| out[slot] = make(slot, row))?;
        Ok(out)
    }

    fn own<T: NoUninit + Send + Sync>(&self, name: &str) -> Option<Vec<T>> {
        let accessor = self.primitive.attributes.get(name).filter(|_| self.slots.is_none() && self.draco.is_none())?;
        self.file.own(*accessor)
    }

    fn refit<const N: usize>(&self, name: &str, blank: [f32; N], mut make: impl FnMut(usize, [f32; N]) -> [f32; N]) -> Result<Vec<[f32; N]>> {
        let Some(mut rows) = self.own::<[f32; N]>(name) else { return self.read(name, blank, make) };
        rows.resize(self.count, blank);
        rows.iter_mut().enumerate().for_each(|(at, row)| *row = make(at, *row));
        Ok(rows)
    }

    fn skip(&self, name: &str) {
        self.primitive.attributes.get(name).into_iter().for_each(|accessor| self.file.finish(*accessor));
    }

    fn deltas(&self, accessor: Option<&usize>) -> Result<Vec<[f32; 3]>> {
        let Some(accessor) = accessor else { return Ok(Vec::new()) };
        let mut out = vec![[0.0; 3]; if self.file.count(*accessor)? > 0 { self.count } else { 0 }];
        self.file.each_float(*accessor, [0.0; 3], |index, row| {
            if let Some(slot) = self.slot(index) {
                out[slot] = row;
            }
        })?;
        self.file.finish(*accessor);
        Ok(out)
    }

    fn skin(&self) -> Result<Vec<SkinVertex>> {
        let mut skin = self.read::<4, _>("WEIGHTS_0", SkinVertex::default(), |_, weights| {
            let total: f32 = weights.iter().sum();
            let scale = if total > 0.0 { 1.0 / total } else { 0.0 };
            SkinVertex { joints: [0; 4], weights: weights.map(|weight| quantize(weight * scale)) }
        })?;
        let narrow = |joints: [u32; 4]| joints.map(|joint| joint.min(u16::MAX as u32) as u16);
        match (self.draco.filter(|mesh| mesh.has("JOINTS_0")), self.primitive.attributes.get("JOINTS_0")) {
            (None, Some(accessor)) => {
                self.file.each_uint::<4>(*accessor, |index, row| {
                    if let Some(slot) = self.slot(index) {
                        skin[slot].joints = narrow(row);
                    }
                })?;
                self.file.finish(*accessor);
            }
            _ => self.each::<4>("JOINTS_0", [0.0; 4], |slot, row| skin[slot].joints = narrow(row.map(|joint| joint as u32)))?,
        }
        Ok(skin)
    }
}

impl MorphTarget {
    fn new(positions: Vec<[f32; 3]>, normals: Vec<[f32; 3]>) -> Self {
        let count = positions.len().max(normals.len());
        let still = |list: &[[f32; 3]], at: usize| list.get(at).is_none_or(|delta| *delta == [0.0; 3]);
        let moved: Vec<u32> = (0..count).filter(|at| !still(&positions, *at) || !still(&normals, *at)).map(|at| at as u32).collect();
        let row = [&positions, &normals].iter().filter(|list| !list.is_empty()).count() * 12;
        if moved.len() * (row + 4) >= count * row {
            return Self { moved: None, positions, normals };
        }
        let pick = |list: Vec<[f32; 3]>| if list.is_empty() { list } else { moved.iter().map(|at| list[*at as usize]).collect() };
        Self { positions: pick(positions), normals: pick(normals), moved: Some(moved) }
    }

    fn add(&self, deltas: &[[f32; 3]], weight: f32, mut to: impl FnMut(usize, Vec3)) {
        match &self.moved {
            Some(moved) => moved.iter().zip(deltas).for_each(|(at, delta)| to(*at as usize, Vec3::from(*delta) * weight)),
            None => deltas.iter().enumerate().for_each(|(at, delta)| to(at, Vec3::from(*delta) * weight)),
        }
    }
}

impl Morph {
    pub fn vertex_count(&self) -> usize {
        self.positions.len()
    }

    pub fn has_normals(&self) -> bool {
        !self.normals.is_empty()
    }

    pub fn apply(&self, weights: &[f32]) -> (Vec<[f32; 3]>, Vec<u32>) {
        let mut positions = self.positions.clone();
        let active = || self.targets.iter().zip(weights).filter(|(_, weight)| **weight != 0.0);
        for (target, weight) in active() {
            target.add(&target.positions, *weight, |at, delta| positions[at] = (Vec3::from(positions[at]) + delta).to_array());
        }
        if active().all(|(target, _)| target.normals.is_empty()) {
            return (positions, self.normals.clone());
        }
        let mut normals: Vec<Vec3> = self.normals.iter().map(|normal| unpack(*normal).0).collect();
        for (target, weight) in active() {
            target.add(&target.normals, *weight, |at, delta| normals[at] += delta);
        }
        (positions, normals.into_iter().map(|normal| pack(normal, Kind::Right)).collect())
    }
}

fn hand(w: f32) -> Kind {
    match w {
        w if w > 0.0 => Kind::Right,
        w if w < 0.0 => Kind::Left,
        _ => Kind::None,
    }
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

fn build_piece(file: &File, instance: &Instance, draco: Option<&DracoMesh>, rig: &Rig, rest: &Pose, moving: &[bool], needs: &[Needs]) -> Result<Piece> {
    let primitive = instance.primitive;
    let count = match (draco.filter(|mesh| mesh.has("POSITION")), primitive.attributes.get("POSITION")) {
        (Some(mesh), _) => mesh.points(),
        (None, Some(accessor)) => file.count(*accessor)?,
        (None, None) => bail!("a mesh has no positions"),
    };
    let source = match (draco, primitive.indices) {
        (Some(mesh), _) => mesh.indices(),
        (None, Some(accessor)) => {
            if let Some(indices) = file.own(accessor) {
                indices
            } else {
                let mut indices = vec![0; file.count(accessor)?];
                file.each_uint::<1>(accessor, |at, [index]| indices[at] = index)?;
                file.finish(accessor);
                indices
            }
        }
        (None, None) => (0..count as u32).collect(),
    };
    let mode = if draco.is_some() { 4 } else { primitive.mode };
    let (topology, mut indices) = to_list(mode, source)?;
    let group = match topology {
        Topology::Triangles => 3,
        Topology::Lines => 2,
        Topology::Points => 1,
    };
    indices.truncate(indices.len() / group * group);
    ensure!(indices.iter().all(|index| (*index as usize) < count), "a mesh uses vertices that do not exist");

    let mut reader = Reader { file, primitive, draco, slots: None, count };
    if indices.len() < count {
        let mut slots = vec![u32::MAX; count];
        let mut kept = 0;
        for index in indices.iter_mut() {
            let slot = &mut slots[*index as usize];
            if *slot == u32::MAX {
                *slot = kept;
                kept += 1;
            }
            *index = *slot;
        }
        (reader.slots, reader.count) = (Some(slots), kept as usize);
    }
    let count = reader.count;
    let material = primitive.material.unwrap_or(needs.len() - 1);
    let needs = needs[material];
    let skin_index = instance.skin.filter(|_| reader.has("JOINTS_0") && reader.has("WEIGHTS_0"));
    let skinned = skin_index.is_some();
    for (name, _) in [("TANGENT", needs.tangent), ("TEXCOORD_0", needs.uv), ("TEXCOORD_1", needs.second_uv), ("JOINTS_0", skinned), ("WEIGHTS_0", skinned)].iter().filter(|(_, needed)| !needed) {
        reader.skip(name);
    }

    let targets = primitive.targets.iter().map(|target| Ok((reader.deltas(target.get("POSITION"))?, reader.deltas(target.get("NORMAL"))?))).collect::<Result<Vec<_>>>()?;
    let skin = if skinned { reader.skin()? } else { Vec::new() };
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
    let still = motion == Motion::Still;

    let weights = &rest.weights[instance.node];
    let blend = |value: [f32; 3], at: usize, normal: bool| {
        targets.iter().zip(weights).filter(|(_, weight)| **weight != 0.0).fold(Vec3::from(value), |value, ((positions, normals), weight)| {
            let deltas = if normal { normals } else { positions };
            deltas.get(at).map_or(value, |delta| value + Vec3::from(*delta) * *weight)
        })
    };
    let joints: Vec<Mat4> = skin_index.map_or(Vec::new(), |index| rig.skins[index].matrices(&rest.globals).collect());
    let whole = rest.globals[instance.node] * instance.offset;
    let posing = |at: usize| skin.get(at).map_or(whole, |skin| skin_matrix(skin, &joints));
    let baking = |at: usize| if still { posing(at) } else { instance.offset };
    let steady = cofactor(&baking(0));
    let turning = |at: usize| if still && !skin.is_empty() { cofactor(&posing(at)) } else { steady };

    let turned = skin_index.is_none() && whole.determinant() < 0.0;
    if turned && still && topology == Topology::Triangles {
        indices.as_chunks_mut::<3>().0.iter_mut().for_each(|triangle| triangle.swap(1, 2));
    }
    let indices = Indices::new(indices, group, count);

    let mut posed = vec![[0.0; 3]; if still { 0 } else { count }];
    let positions = reader.refit::<3>("POSITION", [0.0; 3], |at, row| {
        let blended = blend(row, at, false);
        if still {
            return posing(at).transform_point3(blended).to_array();
        }
        posed[at] = posing(at).transform_point3(blended).to_array();
        instance.offset.transform_point3(if morphing { row.into() } else { blended }).to_array()
    })?;
    let mut normals = reader.read::<3, _>("NORMAL", 0, |at, row| pack(turning(at) * if morphing { row.into() } else { blend(row, at, true) }, Kind::Right))?;
    let mut tangents = Vec::new();
    if needs.tangent {
        tangents = reader.read::<4, _>("TANGENT", 0, |at, [x, y, z, w]| pack(baking(at).transform_vector3(Vec3::new(x, y, z)), hand(w)))?;
    }
    if reader.has(SHADE) {
        tangents.resize(count, 0);
        reader.each::<3>(SHADE, [0.0; 3], |at, row| {
            if row != [0.0; 3] {
                tangents[at] = pack(baking(at).transform_vector3(row.into()), Kind::Shade);
            }
        })?;
    }
    let mut halves = reader.own::<[u16; 2]>("TEXCOORD_0").filter(|_| needs.uv).unwrap_or_default();
    halves.resize(if halves.is_empty() { 0 } else { count }, [0; 2]);
    let mut uvs = if needs.uv && halves.is_empty() { reader.refit::<2>("TEXCOORD_0", [0.0; 2], |_, uv| uv)? } else { Vec::new() };
    if let Some(exact) = half_uvs(&uvs).filter(|exact| !exact.is_empty()) {
        (halves, uvs) = (exact, Vec::new());
    }
    let second_uvs = if needs.second_uv { reader.refit::<2>("TEXCOORD_1", [0.0; 2], |_, uv| uv)? } else { Vec::new() };
    let mut colors = reader.read::<4, _>("COLOR_0", [u16::MAX; 4], |_, color| color.map(quantize))?;
    let see_through = colors.iter().any(|color| color[3] < 65000);
    if colors.iter().all(|color| *color == [u16::MAX; 4]) {
        colors = Vec::new();
    }

    let mut kept = Vec::new();
    if morphing {
        if normals.is_empty() && targets.iter().any(|(_, normals)| !normals.is_empty()) {
            normals = vec![0; count];
        }
        for (mut positions, normals) in targets {
            if instance.offset != Mat4::IDENTITY {
                positions.iter_mut().for_each(|delta| *delta = instance.offset.transform_vector3(Vec3::from(*delta)).to_array());
            }
            kept.push(MorphTarget::new(positions, normals));
        }
    }
    let skin = if still { Vec::new() } else { skin };
    let geometry = Geometry { count, positions, normals, tangents, uvs, half_uvs: halves, second_uvs, colors, skin, indices, ..Default::default() };
    Ok(Piece { material, topology, motion, mirrored: turned && !still, geometry, targets: kept, node: instance.node, posed, see_through, grounded: false })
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
            self.list.push(Texture { image, srgb, sampling, channels: Channels::All });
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

fn settle_channels(textures: &mut [Texture], materials: &[Material]) {
    let mut read: Vec<Vec<Channels>> = vec![Vec::new(); textures.len()];
    for material in materials {
        for (slot, texture) in material.textures.iter().enumerate().filter_map(|(slot, texture)| Some((slot, texture.as_ref()?))) {
            read[texture.texture].push(match slot {
                SURFACE if !material.specular_glossiness => Channels::GreenBlue,
                OCCLUSION => Channels::Red,
                _ => Channels::All,
            });
        }
    }
    for (texture, read) in textures.iter_mut().zip(read) {
        texture.channels = read.first().copied().filter(|first| read.iter().all(|channels| channels == first)).unwrap_or(Channels::All);
    }
}

fn unsettled(material: &Material) -> bool {
    material.transmission <= 0.0 && material.alpha == Alpha::Blend && material.base[3] >= 1.0
}

fn settle_alpha(scene: &mut Scene, see_through: &[bool], coverages: &[Option<Coverage>]) {
    for (material, see_through) in scene.materials.iter_mut().zip(see_through) {
        if material.transmission > 0.0 {
            material.alpha = Alpha::Blend;
            continue;
        }
        if !unsettled(material) || *see_through {
            continue;
        }
        let coverage = material.textures[BASE].and_then(|slot| coverages[scene.textures[slot.texture].image]).unwrap_or(Coverage::Full);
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
    let chunks: Vec<&[[f32; 3]]> = pieces.iter().flat_map(|piece| piece.posed().chunks(16384)).collect();
    let empty = || vec![(f32::NEG_INFINITY, Vec3::ZERO); directions.len()];
    let best = chunks
        .par_iter()
        .map(|chunk| {
            let mut best = empty();
            for point in chunk.iter().map(|point| Vec3::from(*point)).filter(|point| point.is_finite()) {
                for (slot, direction) in best.iter_mut().zip(&directions) {
                    let reach = direction.dot(point);
                    if reach > slot.0 {
                        *slot = (reach, point);
                    }
                }
            }
            best
        })
        .reduce(empty, |a, b| a.into_iter().zip(b).map(|(a, b)| if a.0 >= b.0 { a } else { b }).collect());
    best.into_iter().filter(|(reach, _)| reach.is_finite()).map(|(_, point)| point).collect()
}

fn mass(pieces: &[Piece], low: Vec3, high: Vec3) -> (Vec3, Vec3) {
    let standing: Vec<&Piece> = pieces.iter().filter(|piece| !piece.grounded && !piece.geometry.indices.is_empty()).collect();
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
                return piece.posed().iter().fold(empty(), |bins, point| add(bins, Vec3::from(*point), 1.0));
            }
            if piece.topology != Topology::Triangles {
                return empty();
            }
            let points = piece.posed();
            piece.geometry.indices.triangles().fold(empty(), |bins, triangle| {
                let [a, b, c] = triangle.map(|index| Vec3::from(points[index as usize]));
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
    pieces.par_iter().flat_map_iter(|piece| piece.posed().iter().map(|point| Vec3::from(*point)).filter(|point| point.is_finite())).fold(|| (Vec3::MAX, Vec3::MIN), |(low, high), point| (low.min(point), high.max(point))).reduce(|| (Vec3::MAX, Vec3::MIN), |a, b| (a.0.min(b.0), a.1.max(b.1)))
}

fn open_file(path: &Path) -> Result<Input> {
    Input::open(path).with_context(|| format!("{} could not be read", path.display()))
}

impl Scene {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_as(path, Load::default())
    }

    pub fn open_as(path: &Path, load: Load) -> Result<Self> {
        Self::load(open_file(path)?, Some(path), load)
    }

    pub fn parse(bytes: Vec<u8>, path: Option<&Path>) -> Result<Self> {
        Self::load(Input::Memory(bytes), path, Load::default())
    }

    pub fn open_swatches(path: &Path) -> Result<Self> {
        Self::open_as(path, Load { swatches: true, ..Default::default() })
    }

    pub fn open_thumbnail(path: &Path, size: u32) -> Result<Self> {
        Self::open_as(path, Load { thumbnail: Some(size), ..Default::default() })
    }

    pub fn load(input: Input, path: Option<&Path>, load: Load) -> Result<Self> {
        crate::disk::take();
        let mut file = formats::read(input, path)?;
        let gui = file.gui.filter(|_| load.thumbnail.is_some()).map(|(scene, light)| {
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
        let mut textures = textures.list;
        settle_channels(&mut textures, &materials);

        let needs: Vec<Needs> = materials.iter().map(Needs::of).collect();
        let (pieces, images) = rayon::join(|| Self::load_pieces(&file, &rig, &needs), || Self::load_images(&file, &textures, &materials, &load));
        let mut pieces = pieces?;
        file.release();
        let mut views: Vec<Option<ID3D11ShaderResourceView>> = textures.iter().map(|_| None).collect();
        let mut coverages = vec![None; images.len()];
        let mut present = vec![false; images.len()];
        let mut pictures = Vec::new();
        for (index, image) in images.into_iter().enumerate() {
            pictures.push(match image {
                Some(Ok(loaded)) => {
                    present[index] = true;
                    coverages[index] = loaded.coverage;
                    loaded.views.into_iter().for_each(|(texture, view)| views[texture] = Some(view));
                    loaded.pixels
                }
                Some(Err(error)) => {
                    problems.push(format!("Texture {} is missing: {error:#}", index + 1));
                    None
                }
                None => None,
            });
        }
        for slot in materials.iter_mut().flat_map(|material| &mut material.textures) {
            *slot = slot.filter(|slot| present[textures[slot.texture].image]);
        }
        ensure!(pieces.iter().any(|piece| !piece.geometry.indices.is_empty()), "the model has nothing in it to show");
        let mut names: Vec<String> = (0..materials.len()).map(|material| material_name(&file, material, materials.len() - 1)).collect();
        if load.swatches && file.swatches.is_empty() {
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
        let mut scene = Scene { pieces: Vec::new(), vertices: 0, strides: STRIDES, index_bytes: 0, batches: Vec::new(), morphs: Vec::new(), materials, names, textures, images: pictures, views, rig, outline: outline(&pieces), low, high, mass: mass(&pieces, low, high), floor: floor.unwrap_or(low.y), triangles: 0, problems, swatches: std::mem::take(&mut file.swatches), files, gui };
        settle_alpha(&mut scene, &see_through, &coverages);
        pieces.retain(|piece| !piece.geometry.indices.is_empty());
        pieces.sort_by_key(|piece| (scene.materials[piece.material].alpha, piece.motion, piece.mirrored, piece.material, piece.topology, piece.grounded));
        scene.join(pieces)?;
        Ok(scene)
    }

    pub fn unload(&mut self) {
        self.pieces = Vec::new();
        self.images = Vec::new();
        self.views = Vec::new();
    }

    fn load_pieces(file: &File, rig: &Rig, needs: &[Needs]) -> Result<Vec<Piece>> {
        let (instances, sources) = collect_instances(file)?;
        let rest = rig.pose(None);
        let moving = rig.moving();
        let mut users = vec![Vec::new(); sources.len()];
        for (at, instance) in instances.iter().enumerate() {
            users[instance.shape].push(at);
            let primitive = instance.primitive;
            primitive.attributes.values().chain(primitive.targets.iter().flat_map(HashMap::values)).chain(&primitive.indices).for_each(|accessor| file.expect(*accessor));
        }
        let pieces = sources.par_iter().zip(users).map(|(primitive, users)| {
            let draco = file.draco(primitive)?;
            users.into_par_iter().map(|at| Ok((at, build_piece(file, &instances[at], draco.as_ref(), rig, &rest, &moving, needs)?))).collect::<Result<Vec<_>>>()
        });
        let mut pieces = pieces.collect::<Result<Vec<_>>>()?.into_iter().flatten().collect::<Vec<_>>();
        pieces.sort_by_key(|(at, _)| *at);
        Ok(pieces.into_iter().map(|(_, piece)| piece).collect())
    }

    fn load_images(file: &File, textures: &[Texture], materials: &[Material], load: &Load) -> Vec<Option<Result<Loaded>>> {
        let mut uses = vec![Vec::new(); file.document.images.len()];
        for (index, texture) in textures.iter().enumerate() {
            uses[texture.image].push((index, texture));
        }
        let mut unsure = vec![false; uses.len()];
        materials.iter().filter(|material| unsettled(material)).filter_map(|material| material.textures[BASE]).for_each(|slot| unsure[textures[slot.texture].image] = true);
        let budget = Budget::default();
        let one = |index: usize| -> Result<Loaded> {
            let share = budget.share();
            let limit = load.thumbnail.map(texture_limit).filter(|_| uses[index].iter().all(|(_, texture)| !texture.sampling.nearest));
            let (pixels, coverage) = file.image(index, limit, &share)?;
            let coverage = coverage.or_else(|| unsure[index].then(|| pixels.coverage()));
            let device = load.device.filter(|_| !pixels.small()).and_then(|device| device());
            let views = device.and_then(|device| uses[index].iter().map(|(texture, used)| Ok((*texture, upload_textures(&device, &[&pixels], used)?.remove(0)))).collect::<Result<Vec<_>>>().ok());
            let pixels = if views.is_some() { None } else { Some(pixels) };
            Ok(Loaded { pixels, coverage, views: views.unwrap_or_default() })
        };
        let used: Vec<usize> = (0..uses.len()).filter(|index| !uses[*index].is_empty()).collect();
        let next = AtomicUsize::new(0);
        let work = || std::iter::from_fn(|| used.get(next.fetch_add(1, Ordering::Relaxed))).map(|index| (*index, one(*index))).collect::<Vec<_>>();
        let mut images: Vec<Option<Result<Loaded>>> = uses.iter().map(|_| None).collect();
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..used.len().min(rayon::current_num_threads())).map(|_| scope.spawn(work)).collect();
            for worker in workers {
                let loaded = worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic));
                loaded.into_iter().for_each(|(index, image)| images[index] = Some(image));
            }
        });
        images
    }

    fn join(&mut self, pieces: Vec<Piece>) -> Result<()> {
        ensure!(pieces.iter().map(|piece| piece.geometry.count).sum::<usize>() < u32::MAX as usize && pieces.iter().map(|piece| piece.geometry.indices.len()).sum::<usize>() < u32::MAX as usize, "the model is too large");
        let mut shared = None;
        let exact = pieces.iter().all(|piece| piece.geometry.uvs.is_empty());
        if exact {
            self.strides[UV] = HALF_UV_STRIDE;
        }
        for piece in pieces {
            let mut geometry = piece.geometry;
            if !exact {
                geometry.widen_uvs();
            }
            let first_vertex = self.vertices as u32;
            let index_count = geometry.indices.len() as u32;
            self.vertices += geometry.count;
            geometry.first = first_vertex;
            geometry.index_start = geometry.indices.place(first_vertex, geometry.count, self.index_bytes, &mut shared);
            self.index_bytes = geometry.index_start + geometry.indices.size();
            let spans = geometry.indices.spans(geometry.index_start);
            if piece.topology == Topology::Triangles {
                self.triangles += index_count as usize / 3;
            }
            let middle = if matches!(piece.motion, Motion::Skin(_)) { &piece.posed } else { &geometry.positions };
            let center = middle.iter().map(|point| Vec3::from(*point)).sum::<Vec3>() / middle.len().max(1) as f32;
            if !piece.targets.is_empty() {
                self.morphs.push(Morph { node: piece.node, first_vertex: first_vertex as usize, positions: std::mem::take(&mut geometry.positions), normals: std::mem::take(&mut geometry.normals), targets: piece.targets });
            }
            let key = (piece.material, piece.topology, piece.motion, piece.mirrored, piece.grounded);
            match self.batches.last_mut().filter(|batch| (batch.material, batch.topology, batch.motion, batch.mirrored, batch.grounded) == key) {
                Some(batch) => {
                    batch.index_count += index_count;
                    spans.into_iter().for_each(|span| span.add_to(&mut batch.spans));
                }
                None => self.batches.push(Batch { material: piece.material, topology: piece.topology, motion: piece.motion, mirrored: piece.mirrored, grounded: piece.grounded, index_count, spans, center }),
            }
            geometry.batch = self.batches.len() - 1;
            self.pieces.push(geometry);
        }
        Ok(())
    }
}
