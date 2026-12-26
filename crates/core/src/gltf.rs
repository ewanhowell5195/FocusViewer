use crate::disk::Input;
use crate::geometry::{unpack, whole};
use crate::image::{self, Coverage, Pixels, Share, Source};
use anyhow::{Context, Result, anyhow, bail, ensure};
use bytemuck::{NoUninit, cast_slice};
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::Value;
use std::any::Any;
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::{Deref, Range};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

const GLB_MAGIC: &[u8] = b"glTF";
const CHUNK_JSON: u32 = 0x4e4f534a;
const CHUNK_BIN: u32 = 0x004e4942;
const MAX_DECODED_BYTES: usize = 1 << 31;
const WINDOW: usize = 1 << 20;

const SUPPORTED: [&str; 23] = [
    "EXT_mesh_gpu_instancing",
    "EXT_meshopt_compression",
    "EXT_texture_webp",
    "KHR_animation_pointer",
    "KHR_draco_mesh_compression",
    "KHR_lights_punctual",
    "KHR_materials_anisotropy",
    "KHR_materials_clearcoat",
    "KHR_materials_dispersion",
    "KHR_materials_emissive_strength",
    "KHR_materials_ior",
    "KHR_materials_iridescence",
    "KHR_materials_pbrSpecularGlossiness",
    "KHR_materials_sheen",
    "KHR_materials_specular",
    "KHR_materials_transmission",
    "KHR_materials_unlit",
    "KHR_materials_variants",
    "KHR_materials_volume",
    "KHR_mesh_quantization",
    "KHR_meshopt_compression",
    "KHR_texture_basisu",
    "KHR_texture_transform",
];

fn one() -> f32 {
    1.0
}

fn white() -> [f32; 4] {
    [1.0; 4]
}

fn half() -> f32 {
    0.5
}

fn triangles() -> u32 {
    4
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Document {
    pub extensions_required: Vec<String>,
    pub scene: Option<usize>,
    pub scenes: Vec<Scene>,
    pub nodes: Vec<Node>,
    pub meshes: Vec<Mesh>,
    pub materials: Vec<Material>,
    pub textures: Vec<Texture>,
    pub images: Vec<Image>,
    pub samplers: Vec<Sampler>,
    pub skins: Vec<Skin>,
    pub animations: Vec<Animation>,
    pub accessors: Vec<Accessor>,
    pub buffer_views: Vec<BufferView>,
    pub buffers: Vec<Buffer>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Scene {
    pub nodes: Vec<usize>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Node {
    pub children: Vec<usize>,
    pub mesh: Option<usize>,
    pub skin: Option<usize>,
    pub matrix: Option<[f32; 16]>,
    pub translation: Option<[f32; 3]>,
    pub rotation: Option<[f32; 4]>,
    pub scale: Option<[f32; 3]>,
    pub weights: Vec<f32>,
    pub extensions: Value,
}

#[derive(Deserialize)]
pub struct Mesh {
    pub primitives: Vec<Primitive>,
    #[serde(default)]
    pub weights: Vec<f32>,
}

#[derive(Deserialize, Default)]
pub struct Primitive {
    pub attributes: HashMap<String, usize>,
    pub indices: Option<usize>,
    pub material: Option<usize>,
    #[serde(default = "triangles")]
    pub mode: u32,
    #[serde(default)]
    pub targets: Vec<HashMap<String, usize>>,
    #[serde(default)]
    pub extensions: Value,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TextureInfo {
    pub index: usize,
    #[serde(default)]
    pub tex_coord: u32,
    #[serde(default = "one")]
    pub scale: f32,
    #[serde(default = "one")]
    pub strength: f32,
    #[serde(default)]
    pub extensions: Value,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Material {
    pub name: Option<String>,
    pub pbr_metallic_roughness: PbrMetallicRoughness,
    pub normal_texture: Option<TextureInfo>,
    pub occlusion_texture: Option<TextureInfo>,
    pub emissive_texture: Option<TextureInfo>,
    pub emissive_factor: [f32; 3],
    pub alpha_mode: Option<String>,
    #[serde(default = "half")]
    pub alpha_cutoff: f32,
    pub double_sided: Option<bool>,
    pub extensions: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PbrMetallicRoughness {
    #[serde(default = "white")]
    pub base_color_factor: [f32; 4],
    pub base_color_texture: Option<TextureInfo>,
    #[serde(default = "one")]
    pub metallic_factor: f32,
    #[serde(default = "one")]
    pub roughness_factor: f32,
    pub metallic_roughness_texture: Option<TextureInfo>,
}

impl Default for PbrMetallicRoughness {
    fn default() -> Self {
        Self { base_color_factor: [1.0; 4], base_color_texture: None, metallic_factor: 1.0, roughness_factor: 1.0, metallic_roughness_texture: None }
    }
}

#[derive(Deserialize)]
pub struct Texture {
    pub sampler: Option<usize>,
    pub source: Option<usize>,
    #[serde(default)]
    pub extensions: Value,
}

impl Texture {
    pub fn image(&self) -> Option<usize> {
        let extended = |name: &str| self.extensions[name]["source"].as_u64().map(|index| index as usize);
        extended("KHR_texture_basisu").or_else(|| extended("EXT_texture_webp")).or(self.source)
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Image {
    pub uri: Option<String>,
    pub buffer_view: Option<usize>,
}

#[derive(Deserialize, Default, Clone, Copy)]
#[serde(rename_all = "camelCase", default)]
pub struct Sampler {
    pub mag_filter: Option<u32>,
    pub min_filter: Option<u32>,
    pub wrap_s: Option<u32>,
    pub wrap_t: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Skin {
    pub joints: Vec<usize>,
    pub inverse_bind_matrices: Option<usize>,
}

#[derive(Deserialize, Default)]
pub struct Animation {
    pub name: Option<String>,
    pub channels: Vec<Channel>,
    pub samplers: Vec<AnimationSampler>,
}

#[derive(Deserialize)]
pub struct Channel {
    pub sampler: usize,
    pub target: Target,
}

#[derive(Deserialize)]
pub struct Target {
    pub node: Option<usize>,
    pub path: String,
}

#[derive(Deserialize)]
pub struct AnimationSampler {
    pub input: usize,
    pub output: usize,
    pub interpolation: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Accessor {
    pub buffer_view: Option<usize>,
    #[serde(default)]
    pub byte_offset: usize,
    pub component_type: u32,
    pub count: usize,
    #[serde(rename = "type")]
    pub shape: String,
    #[serde(default)]
    pub normalized: bool,
    pub sparse: Option<Sparse>,
}

#[derive(Deserialize)]
pub struct Sparse {
    pub count: usize,
    pub indices: SparseIndices,
    pub values: SparseValues,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SparseIndices {
    pub buffer_view: usize,
    #[serde(default)]
    pub byte_offset: usize,
    pub component_type: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SparseValues {
    pub buffer_view: usize,
    #[serde(default)]
    pub byte_offset: usize,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BufferView {
    pub buffer: usize,
    #[serde(default)]
    pub byte_offset: usize,
    pub byte_length: usize,
    pub byte_stride: Option<usize>,
    #[serde(default)]
    pub extensions: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Buffer {
    pub uri: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meshopt {
    buffer: usize,
    #[serde(default)]
    byte_offset: usize,
    byte_length: usize,
    byte_stride: usize,
    count: usize,
    mode: String,
    filter: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Draco {
    buffer_view: usize,
    attributes: HashMap<String, u32>,
}

pub struct DracoMesh {
    mesh: draco_core::Mesh,
    ids: HashMap<String, u32>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum GuiLight {
    Front,
    Side,
    World,
}

pub const PACKED: u32 = u32::MAX;
pub const HALF: u32 = u32::MAX - 1;

pub trait Rows: Send + Sync {
    fn any(self: Arc<Self>) -> Arc<dyn Any + Send + Sync>;
    fn bytes(&self) -> &[u8];
}

impl<T: NoUninit + Send + Sync> Rows for Vec<T> {
    fn any(self: Arc<Self>) -> Arc<dyn Any + Send + Sync> {
        self
    }

    fn bytes(&self) -> &[u8] {
        cast_slice(self)
    }
}

enum Bytes<'a> {
    Part(Cow<'a, [u8]>),
    Shared(Arc<dyn Rows>, Range<usize>),
}

impl Deref for Bytes<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::Part(bytes) => bytes,
            Self::Shared(rows, range) => &rows.bytes()[range.clone()],
        }
    }
}

#[derive(Default)]
struct Held {
    rows: Mutex<Option<Arc<dyn Rows>>>,
    users: AtomicUsize,
}

pub struct File {
    pub document: Document,
    folder: Option<PathBuf>,
    input: Input,
    glb_binary: Option<(usize, usize)>,
    buffers: Vec<Option<Input>>,
    held: Vec<Held>,
    made: Vec<Source>,
    pub problems: Vec<String>,
    pub swatches: Vec<String>,
    pub gui: Option<(usize, GuiLight)>,
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

pub fn decode_base64(text: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut bits = 0u32;
    let mut held = 0;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b if b.is_ascii_whitespace() => continue,
            _ => bail!("invalid base64 data"),
        };
        bits = bits << 6 | value as u32;
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    Ok(out)
}

fn percent_bytes(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let code = (bytes[i] == b'%').then(|| text.get(i + 1..i + 3)).flatten().and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(code.unwrap_or(bytes[i]));
        i += if code.is_some() { 3 } else { 1 };
    }
    out
}

pub fn percent_decode(text: &str) -> String {
    String::from_utf8_lossy(&percent_bytes(text)).into_owned()
}

fn component_size(component: u32) -> Result<usize> {
    Ok(match component {
        5120 | 5121 => 1,
        5122 | 5123 | HALF => 2,
        5125 | 5126 | PACKED => 4,
        other => bail!("unknown component type {other}"),
    })
}

fn component_count(shape: &str) -> Result<usize> {
    Ok(match shape {
        "SCALAR" => 1,
        "VEC2" => 2,
        "VEC3" => 3,
        "VEC4" | "MAT2" => 4,
        "MAT3" => 9,
        "MAT4" => 16,
        other => bail!("unknown accessor type {other}"),
    })
}

fn read_float(bytes: &[u8], component: u32, normalized: bool) -> f32 {
    match (component, normalized) {
        (5120, false) => bytes[0] as i8 as f32,
        (5120, true) => (bytes[0] as i8 as f32 / 127.0).max(-1.0),
        (5121, false) => bytes[0] as f32,
        (5121, true) => bytes[0] as f32 / 255.0,
        (5122, false) => i16::from_le_bytes([bytes[0], bytes[1]]) as f32,
        (5122, true) => (i16::from_le_bytes([bytes[0], bytes[1]]) as f32 / 32767.0).max(-1.0),
        (5123, false) => u16::from_le_bytes([bytes[0], bytes[1]]) as f32,
        (5123, true) => u16::from_le_bytes([bytes[0], bytes[1]]) as f32 / 65535.0,
        (HALF, _) => whole(u16::from_le_bytes([bytes[0], bytes[1]])),
        (5125, _) => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32,
        _ => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
    }
}

fn read_uint(bytes: &[u8], component: u32) -> u32 {
    match component {
        5120 | 5121 => bytes[0] as u32,
        5122 | 5123 => u16::from_le_bytes([bytes[0], bytes[1]]) as u32,
        _ => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
    }
}

impl File {
    pub fn parse(mut input: Input, folder: Option<&Path>) -> Result<Self> {
        let mut glb_binary = None;
        let mut document = None;
        let head = input.head(12)?;
        if head.starts_with(GLB_MAGIC) {
            let version = u32_at(&head, 4).context("the file is cut short")?;
            ensure!(version == 2, "glTF version {version} files are not supported");
            let mut at = 12;
            while let Ok(chunk) = input.part(at, 8) {
                let (length, kind) = (u32_at(&chunk, 0).unwrap_or(0), u32_at(&chunk, 4).unwrap_or(0));
                ensure!(at + 8 + length as usize <= input.len(), "the file is cut short");
                match kind {
                    CHUNK_JSON if document.is_none() => document = Some(serde_json::from_slice(&input.part(at + 8, length as usize)?).context("the glTF JSON could not be read")?),
                    CHUNK_BIN if glb_binary.is_none() => glb_binary = Some((at + 8, length as usize)),
                    _ => {}
                }
                at += 8 + (length as usize).next_multiple_of(4);
            }
        } else {
            let bytes = std::mem::replace(&mut input, Input::Memory(Vec::new())).all()?;
            let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
            document = Some(serde_json::from_slice(text).context("the glTF JSON could not be read")?);
        }
        let document: Document = document.context("the file has no glTF JSON")?;
        let unsupported: Vec<&str> = document.extensions_required.iter().map(String::as_str).filter(|name| !SUPPORTED.contains(name)).collect();
        ensure!(unsupported.is_empty(), "this model needs glTF features that are not supported: {}", unsupported.join(", "));
        let held = document.buffer_views.iter().map(|_| Held::default()).collect();
        let mut file = Self { document, folder: folder.map(Path::to_path_buf), input, glb_binary, buffers: Vec::new(), held, made: Vec::new(), problems: Vec::new(), swatches: Vec::new(), gui: None };
        file.buffers = file.document.buffers.par_iter().map(|buffer| buffer.uri.as_deref().map(|uri| file.open_uri(uri)).transpose()).collect::<Result<_>>()?;
        Ok(file)
    }

    pub fn made(document: Document, views: Vec<Arc<dyn Rows>>, made: Vec<Source>, problems: Vec<String>) -> Self {
        let held = views.into_iter().map(|rows| Held { rows: Mutex::new(Some(rows)), users: AtomicUsize::new(0) }).collect();
        Self { document, folder: None, input: Input::Memory(Vec::new()), glb_binary: None, buffers: Vec::new(), held, made, problems, swatches: Vec::new(), gui: None }
    }

    pub fn release(&mut self) {
        self.input = Input::Memory(Vec::new());
        self.buffers = Vec::new();
        self.held = Vec::new();
    }

    pub fn sources(&self) -> Vec<PathBuf> {
        let uris = self.document.buffers.iter().map(|buffer| buffer.uri.as_deref()).chain(self.document.images.iter().map(|image| image.uri.as_deref()));
        let linked = uris.flatten().filter(|uri| !uri.starts_with("data:")).filter_map(|uri| Some(self.folder.as_ref()?.join(percent_decode(uri))));
        let made = self.made.iter().filter_map(|source| match source {
            Source::File(path) => Some(path.clone()),
            _ => None,
        });
        linked.chain(made).collect()
    }

    fn embedded(uri: &str) -> Result<Option<Vec<u8>>> {
        let Some(data) = uri.strip_prefix("data:") else { return Ok(None) };
        let (kind, body) = data.split_once(',').context("a data URI has no data")?;
        if kind.ends_with(";base64") { decode_base64(body).map(Some) } else { Ok(Some(percent_bytes(body))) }
    }

    fn linked<T>(&self, uri: &str, open: impl Fn(&Path) -> std::io::Result<T>) -> Result<T> {
        let name = percent_decode(uri);
        let path = Path::new(&name);
        ensure!(path.components().all(|part| matches!(part, Component::Normal(_) | Component::CurDir | Component::ParentDir)) && !name.contains(':'), "\"{name}\" is not a relative path");
        let folder = self.folder.as_ref().with_context(|| format!("\"{name}\" is a separate file, which cannot be read from here"))?;
        open(&folder.join(path)).with_context(|| format!("\"{name}\" could not be read"))
    }

    fn open_uri(&self, uri: &str) -> Result<Input> {
        match Self::embedded(uri)? {
            Some(bytes) => Ok(Input::Memory(bytes)),
            None => self.linked(uri, Input::open),
        }
    }

    fn part(&self, buffer: usize, offset: usize, length: usize) -> Result<Cow<'_, [u8]>> {
        let (input, start) = self.place(buffer, offset, length)?;
        Ok(input.part(start, length)?)
    }

    fn place(&self, buffer: usize, offset: usize, length: usize) -> Result<(&Input, usize)> {
        match self.buffers.get(buffer) {
            Some(Some(input)) => Ok((input, offset)),
            Some(None) if buffer == 0 => {
                let (start, size) = self.glb_binary.context("the model's binary data is missing")?;
                ensure!(offset.checked_add(length).is_some_and(|end| end <= size), "the binary data is cut short");
                Ok((&self.input, start + offset))
            }
            _ => Err(anyhow!("buffer {buffer} is missing")),
        }
    }

    fn view(&self, index: usize, range: Option<Range<usize>>) -> Result<Bytes<'_>> {
        let view = self.document.buffer_views.get(index).with_context(|| format!("buffer view {index} is missing"))?;
        let outside = || format!("buffer view {index} is out of range");
        let packed = ["EXT_meshopt_compression", "KHR_meshopt_compression"].iter().map(|name| &view.extensions[*name]).find(|value| value.is_object());
        let mut rows = self.held[index].rows.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(packed) = packed
            && rows.is_none()
        {
            *rows = Some(Arc::new(self.unpack_view(packed).with_context(|| format!("buffer view {index} could not be unpacked"))?));
        }
        match &*rows {
            Some(rows) => {
                let length = rows.bytes().len();
                let range = range.unwrap_or(0..length);
                ensure!(range.start <= range.end && range.end <= length, outside());
                Ok(Bytes::Shared(rows.clone(), range))
            }
            None => {
                let range = range.unwrap_or(0..view.byte_length);
                ensure!(range.start <= range.end && range.end <= view.byte_length, outside());
                Ok(Bytes::Part(self.part(view.buffer, view.byte_offset.saturating_add(range.start), range.len()).with_context(outside)?))
            }
        }
    }

    fn view_of(&self, accessor: usize) -> Option<&Held> {
        self.held.get(self.document.accessors.get(accessor)?.buffer_view?)
    }

    pub fn expect(&self, accessor: usize) {
        if let Some(held) = self.view_of(accessor) {
            held.users.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn finish(&self, accessor: usize) {
        if let Some(held) = self.view_of(accessor)
            && held.users.fetch_sub(1, Ordering::AcqRel) == 1
        {
            held.rows.lock().unwrap_or_else(PoisonError::into_inner).take();
        }
    }

    pub fn own<T: NoUninit + Send + Sync>(&self, accessor: usize) -> Option<Vec<T>> {
        let known = self.document.accessors.get(accessor).filter(|accessor| accessor.byte_offset == 0 && accessor.sparse.is_none())?;
        let held = self.view_of(accessor).filter(|held| held.users.load(Ordering::Acquire) == 1)?;
        let mut rows = held.rows.lock().unwrap_or_else(PoisonError::into_inner);
        let list = rows.as_ref()?.clone().any().downcast::<Vec<T>>().ok().filter(|list| list.len() == known.count)?;
        *rows = None;
        match Arc::try_unwrap(list) {
            Ok(list) => {
                held.users.store(0, Ordering::Release);
                Some(list)
            }
            Err(list) => {
                *rows = Some(list);
                None
            }
        }
    }

    fn unpack_view(&self, packed: &Value) -> Result<Vec<u8>> {
        let packed = Meshopt::deserialize(packed)?;
        let source = self.part(packed.buffer, packed.byte_offset, packed.byte_length).context("the packed data is out of range")?;
        let (count, stride) = (packed.count, packed.byte_stride);
        let size = count.checked_mul(stride).filter(|size| *size <= MAX_DECODED_BYTES).context("the packed data is too large")?;
        let mut out = vec![0u8; size];
        let target = out.as_mut_ptr() as *mut std::ffi::c_void;
        let status = match packed.mode.as_str() {
            "ATTRIBUTES" => {
                ensure!(stride > 0 && stride <= 256 && stride % 4 == 0, "invalid stride {stride}");
                unsafe { meshopt::ffi::meshopt_decodeVertexBuffer(target, count, stride, source.as_ptr(), source.len()) }
            }
            "TRIANGLES" => {
                ensure!((stride == 2 || stride == 4) && count % 3 == 0, "invalid index data");
                unsafe { meshopt::ffi::meshopt_decodeIndexBuffer(target, count, stride, source.as_ptr(), source.len()) }
            }
            "INDICES" => {
                ensure!(stride == 2 || stride == 4, "invalid index data");
                unsafe { meshopt::ffi::meshopt_decodeIndexSequence(target, count, stride, source.as_ptr(), source.len()) }
            }
            other => bail!("unknown mode {other}"),
        };
        ensure!(status == 0, "the packed data is damaged");
        match packed.filter.as_deref() {
            None | Some("NONE") => {}
            Some("OCTAHEDRAL") if stride == 4 || stride == 8 => unsafe { meshopt::ffi::meshopt_decodeFilterOct(target, count, stride) },
            Some("QUATERNION") if stride == 8 => unsafe { meshopt::ffi::meshopt_decodeFilterQuat(target, count, stride) },
            Some("EXPONENTIAL") if stride % 4 == 0 => unsafe { meshopt::ffi::meshopt_decodeFilterExp(target, count, stride) },
            Some("COLOR") if stride == 4 || stride == 8 => unsafe { meshopt::ffi::meshopt_decodeFilterColor(target, count, stride) },
            Some(other) => bail!("unknown filter {other}"),
        }
        Ok(out)
    }

    fn accessor(&self, index: usize) -> Result<&Accessor> {
        self.document.accessors.get(index).with_context(|| format!("accessor {index} is missing"))
    }

    fn visit(&self, index: usize, mut each: impl FnMut(usize, &[u8])) -> Result<()> {
        let accessor = self.accessor(index)?;
        let size = component_size(accessor.component_type)? * component_count(&accessor.shape)?;
        if let Some(view) = accessor.buffer_view {
            let stride = self.document.buffer_views.get(view).with_context(|| format!("buffer view {view} is missing"))?.byte_stride.filter(|stride| *stride > 0).unwrap_or(size);
            let window = (WINDOW / stride).max(1);
            for first in (0..accessor.count).step_by(window) {
                let rows = window.min(accessor.count - first);
                let place = || Some(((first + rows - 1).checked_mul(stride)?.checked_add(accessor.byte_offset)?.checked_add(size)?, accessor.byte_offset + first * stride));
                let (end, start) = place().with_context(|| format!("accessor {index} is out of range"))?;
                let data = self.view(view, Some(start..end)).with_context(|| format!("accessor {index} is out of range"))?;
                for i in 0..rows {
                    each(first + i, &data[i * stride..i * stride + size]);
                }
            }
        }
        if let Some(sparse) = &accessor.sparse {
            let index_size = component_size(sparse.indices.component_type)?;
            let (indices, values) = (self.view(sparse.indices.buffer_view, None)?, self.view(sparse.values.buffer_view, None)?);
            let indices = indices.get(sparse.indices.byte_offset..).context("sparse indices are out of range")?;
            let values = values.get(sparse.values.byte_offset..).context("sparse values are out of range")?;
            ensure!(sparse.count <= indices.len() / index_size && sparse.count <= values.len() / size, "accessor {index} has too few sparse values");
            for i in 0..sparse.count {
                let target = read_uint(&indices[i * index_size..], sparse.indices.component_type) as usize;
                ensure!(target < accessor.count, "accessor {index} has a sparse index out of range");
                each(target, &values[i * size..(i + 1) * size]);
            }
        }
        Ok(())
    }

    fn checked_count(&self, index: usize) -> Result<usize> {
        let count = self.accessor(index)?.count;
        ensure!(count <= MAX_DECODED_BYTES / 64, "accessor {index} is too large");
        Ok(count)
    }

    pub fn count(&self, index: usize) -> Result<usize> {
        self.checked_count(index)
    }

    pub fn each_float<const N: usize>(&self, index: usize, fill: [f32; N], mut each: impl FnMut(usize, [f32; N])) -> Result<()> {
        let accessor = self.accessor(index)?;
        let (component, normalized) = (accessor.component_type, accessor.normalized);
        let step = component_size(component)?;
        let present = component_count(&accessor.shape)?.min(N);
        if accessor.buffer_view.is_none() {
            (0..self.checked_count(index)?).for_each(|i| each(i, std::array::from_fn(|c| if c < present { 0.0 } else { fill[c] })));
        }
        if component == PACKED {
            return self.visit(index, |i, bytes| {
                let direction = unpack(read_uint(bytes, component)).0.to_array();
                each(i, std::array::from_fn(|c| direction.get(c).copied().unwrap_or(fill[c])));
            });
        }
        self.visit(index, |i, bytes| {
            let mut row = fill;
            for c in 0..present {
                row[c] = read_float(&bytes[c * step..], component, normalized);
            }
            each(i, row);
        })
    }

    pub fn each_uint<const N: usize>(&self, index: usize, mut each: impl FnMut(usize, [u32; N])) -> Result<()> {
        let accessor = self.accessor(index)?;
        let component = accessor.component_type;
        ensure!(component != 5126, "accessor {index} should hold whole numbers");
        let step = component_size(component)?;
        let present = component_count(&accessor.shape)?.min(N);
        if accessor.buffer_view.is_none() {
            (0..self.checked_count(index)?).for_each(|i| each(i, [0; N]));
        }
        self.visit(index, |i, bytes| {
            let mut row = [0; N];
            for c in 0..present {
                row[c] = read_uint(&bytes[c * step..], component);
            }
            each(i, row);
        })
    }

    pub fn floats<const N: usize>(&self, index: usize) -> Result<Vec<[f32; N]>> {
        let mut out = vec![[0.0; N]; self.checked_count(index)?];
        self.each_float(index, [0.0; N], |i, row| out[i] = row)?;
        Ok(out)
    }

    pub fn scalars(&self, index: usize) -> Result<Vec<f32>> {
        let accessor = self.accessor(index)?;
        let (component, normalized) = (accessor.component_type, accessor.normalized);
        let step = component_size(component)?;
        let width = component_count(&accessor.shape)?;
        let mut out = vec![0.0; self.checked_count(index)? * width];
        self.visit(index, |i, bytes| {
            for c in 0..width {
                out[i * width + c] = read_float(&bytes[c * step..], component, normalized);
            }
        })?;
        Ok(out)
    }

    pub fn draco(&self, primitive: &Primitive) -> Result<Option<DracoMesh>> {
        let extension = &primitive.extensions["KHR_draco_mesh_compression"];
        if !extension.is_object() {
            return Ok(None);
        }
        let info = Draco::deserialize(extension)?;
        let packed = self.view(info.buffer_view, None)?;
        let mut buffer = draco_core::DecoderBuffer::new(&packed);
        let mut mesh = draco_core::Mesh::new();
        draco_core::MeshDecoder::new().decode(&mut buffer, &mut mesh).map_err(|error| anyhow!("the Draco geometry could not be read: {error}"))?;
        Ok(Some(DracoMesh { mesh, ids: info.attributes }))
    }

    pub fn image(&self, index: usize, limit: Option<u32>, share: &Share) -> Result<(Pixels, Option<Coverage>)> {
        if !self.made.is_empty() {
            return image::produce_within(&self.made, index, limit, share);
        }
        let image = &self.document.images[index];
        match (image.buffer_view, &image.uri) {
            (Some(index), _) => {
                let view = self.document.buffer_views.get(index).with_context(|| format!("buffer view {index} is missing"))?;
                let (input, start) = self.place(view.buffer, view.byte_offset, view.byte_length)?;
                image::decode_from(input.window(start, view.byte_length)?, limit, share)
            }
            (None, Some(uri)) => match Self::embedded(uri)? {
                Some(bytes) => image::decode_within(&bytes, limit, share),
                None => image::decode_from(self.linked(uri, Input::disk)?.into(), limit, share),
            },
            _ => Err(anyhow!("an image has no data")),
        }
    }
}

impl DracoMesh {
    pub fn points(&self) -> usize {
        self.mesh.num_points()
    }

    pub fn has(&self, name: &str) -> bool {
        self.ids.get(name).and_then(|id| self.mesh.attribute_by_unique_id(*id)).is_some_and(|attribute| attribute.num_components() > 0)
    }

    pub fn each<const N: usize>(&self, name: &str, fill: [f32; N], mut each: impl FnMut(usize, [f32; N])) {
        let Some(attribute) = self.ids.get(name).and_then(|id| self.mesh.attribute_by_unique_id(*id)) else { return };
        let present = (attribute.num_components() as usize).min(N);
        let scale = if attribute.normalized() || name.starts_with("COLOR") {
            match attribute.data_type() {
                draco_core::DataType::Int8 => 127.0,
                draco_core::DataType::Uint8 => 255.0,
                draco_core::DataType::Int16 => 32767.0,
                draco_core::DataType::Uint16 => 65535.0,
                _ => 1.0,
            }
        } else {
            1.0
        };
        let values = attribute.read_f32s(self.mesh.num_points(), present);
        values.chunks_exact(present).enumerate().for_each(|(at, row)| each(at, std::array::from_fn(|c| row.get(c).map_or(fill[c], |value| value / scale))));
    }

    pub fn indices(&self) -> Vec<u32> {
        self.mesh.faces().iter().flat_map(|face| face.iter().map(|point| point.0)).collect()
    }
}
