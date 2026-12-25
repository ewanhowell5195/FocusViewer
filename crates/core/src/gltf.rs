use crate::image::{self, Pixels, Source};
use anyhow::{Context, Result, anyhow, bail, ensure};
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

const GLB_MAGIC: &[u8] = b"glTF";
const CHUNK_JSON: u32 = 0x4e4f534a;
const CHUNK_BIN: u32 = 0x004e4942;
const MAX_DECODED_BYTES: usize = 1 << 31;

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

pub struct File {
    pub document: Document,
    folder: Option<PathBuf>,
    bytes: Vec<u8>,
    glb_binary: Option<(usize, usize)>,
    buffers: Vec<Option<Vec<u8>>>,
    unpacked: HashMap<usize, Vec<u8>>,
    made: Vec<Source>,
    pub problems: Vec<String>,
    pub swatches: Vec<String>,
    pub gui: Option<(usize, GuiLight)>,
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn slice(bytes: &[u8], offset: usize, length: usize) -> Option<&[u8]> {
    bytes.get(offset..offset.checked_add(length)?)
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
        5122 | 5123 => 2,
        5125 | 5126 => 4,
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
    pub fn parse(bytes: Vec<u8>, folder: Option<&Path>) -> Result<Self> {
        let mut glb_binary = None;
        let mut document = None;
        if bytes.starts_with(GLB_MAGIC) {
            let version = u32_at(&bytes, 4).context("the file is cut short")?;
            ensure!(version == 2, "glTF version {version} files are not supported");
            let mut at = 12;
            while let (Some(length), Some(kind)) = (u32_at(&bytes, at), u32_at(&bytes, at + 4)) {
                let body = slice(&bytes, at + 8, length as usize).context("the file is cut short")?;
                match kind {
                    CHUNK_JSON if document.is_none() => document = Some(serde_json::from_slice(body).context("the glTF JSON could not be read")?),
                    CHUNK_BIN if glb_binary.is_none() => glb_binary = Some((at + 8, length as usize)),
                    _ => {}
                }
                at += 8 + (length as usize).next_multiple_of(4);
            }
        } else {
            let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
            document = Some(serde_json::from_slice(text).context("the glTF JSON could not be read")?);
        }
        let document: Document = document.context("the file has no glTF JSON")?;
        let unsupported: Vec<&str> = document.extensions_required.iter().map(String::as_str).filter(|name| !SUPPORTED.contains(name)).collect();
        ensure!(unsupported.is_empty(), "this model needs glTF features that are not supported: {}", unsupported.join(", "));
        let mut file = Self { document, folder: folder.map(Path::to_path_buf), bytes, glb_binary, buffers: Vec::new(), unpacked: HashMap::new(), made: Vec::new(), problems: Vec::new(), swatches: Vec::new(), gui: None };
        file.buffers = file.document.buffers.par_iter().map(|buffer| buffer.uri.as_deref().map(|uri| file.load_uri(uri)).transpose()).collect::<Result<_>>()?;
        file.unpacked = file.unpack_meshopt()?;
        Ok(file)
    }

    pub fn made(document: Document, buffers: Vec<Option<Vec<u8>>>, made: Vec<Source>, problems: Vec<String>) -> Self {
        Self { document, folder: None, bytes: Vec::new(), glb_binary: None, buffers, unpacked: HashMap::new(), made, problems, swatches: Vec::new(), gui: None }
    }

    pub fn release(&mut self) {
        self.bytes = Vec::new();
        self.buffers = Vec::new();
        self.unpacked = HashMap::new();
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

    fn load_uri(&self, uri: &str) -> Result<Vec<u8>> {
        if let Some(data) = uri.strip_prefix("data:") {
            let (kind, body) = data.split_once(',').context("a data URI has no data")?;
            return if kind.ends_with(";base64") { decode_base64(body) } else { Ok(percent_bytes(body)) };
        }
        let name = percent_decode(uri);
        let path = Path::new(&name);
        ensure!(path.components().all(|part| matches!(part, Component::Normal(_) | Component::CurDir | Component::ParentDir)) && !name.contains(':'), "\"{name}\" is not a relative path");
        let folder = self.folder.as_ref().with_context(|| format!("\"{name}\" is a separate file, which cannot be read from here"))?;
        crate::disk::read(folder.join(path)).with_context(|| format!("\"{name}\" could not be read"))
    }

    fn buffer(&self, index: usize) -> Result<&[u8]> {
        match self.buffers.get(index) {
            Some(Some(data)) => Ok(data),
            Some(None) if index == 0 => {
                let (offset, length) = self.glb_binary.context("the model's binary data is missing")?;
                Ok(&self.bytes[offset..offset + length])
            }
            _ => Err(anyhow!("buffer {index} is missing")),
        }
    }

    pub fn view(&self, index: usize) -> Result<&[u8]> {
        if let Some(data) = self.unpacked.get(&index) {
            return Ok(data);
        }
        let view = self.document.buffer_views.get(index).with_context(|| format!("buffer view {index} is missing"))?;
        slice(self.buffer(view.buffer)?, view.byte_offset, view.byte_length).with_context(|| format!("buffer view {index} is out of range"))
    }

    fn unpack_meshopt(&self) -> Result<HashMap<usize, Vec<u8>>> {
        self.document
            .buffer_views
            .par_iter()
            .enumerate()
            .filter_map(|(index, view)| {
                let packed = ["EXT_meshopt_compression", "KHR_meshopt_compression"].iter().map(|name| &view.extensions[*name]).find(|value| value.is_object())?;
                Some(self.unpack_view(packed).with_context(|| format!("buffer view {index} could not be unpacked")).map(|data| (index, data)))
            })
            .collect()
    }

    fn unpack_view(&self, packed: &Value) -> Result<Vec<u8>> {
        let packed = Meshopt::deserialize(packed)?;
        let source = slice(self.buffer(packed.buffer)?, packed.byte_offset, packed.byte_length).context("the packed data is out of range")?;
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
            let data = self.view(view)?;
            let stride = self.document.buffer_views[view].byte_stride.filter(|stride| *stride > 0).unwrap_or(size);
            if accessor.count > 0 {
                let end = (accessor.count - 1).checked_mul(stride).and_then(|last| last.checked_add(accessor.byte_offset)?.checked_add(size));
                ensure!(end.is_some_and(|end| end <= data.len()), "accessor {index} is out of range");
            }
            for i in 0..accessor.count {
                let at = accessor.byte_offset + i * stride;
                each(i, &data[at..at + size]);
            }
        }
        if let Some(sparse) = &accessor.sparse {
            let index_size = component_size(sparse.indices.component_type)?;
            let indices = self.view(sparse.indices.buffer_view)?.get(sparse.indices.byte_offset..).context("sparse indices are out of range")?;
            let values = self.view(sparse.values.buffer_view)?.get(sparse.values.byte_offset..).context("sparse values are out of range")?;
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

    pub fn floats<const N: usize>(&self, index: usize) -> Result<Vec<[f32; N]>> {
        let accessor = self.accessor(index)?;
        let (component, normalized) = (accessor.component_type, accessor.normalized);
        let step = component_size(component)?;
        let present = component_count(&accessor.shape)?.min(N);
        let mut out = vec![[0.0; N]; self.checked_count(index)?];
        self.visit(index, |i, bytes| {
            for c in 0..present {
                out[i][c] = read_float(&bytes[c * step..], component, normalized);
            }
        })?;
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

    pub fn colors(&self, index: usize) -> Result<Vec<[f32; 4]>> {
        let opaque = component_count(&self.accessor(index)?.shape)? < 4;
        let mut colors = self.floats::<4>(index)?;
        if opaque {
            colors.iter_mut().for_each(|color| color[3] = 1.0);
        }
        Ok(colors)
    }

    pub fn uints<const N: usize>(&self, index: usize) -> Result<Vec<[u32; N]>> {
        let accessor = self.accessor(index)?;
        let component = accessor.component_type;
        ensure!(component != 5126, "accessor {index} should hold whole numbers");
        let step = component_size(component)?;
        let present = component_count(&accessor.shape)?.min(N);
        let mut out = vec![[0; N]; self.checked_count(index)?];
        self.visit(index, |i, bytes| {
            for c in 0..present {
                out[i][c] = read_uint(&bytes[c * step..], component);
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
        let mut buffer = draco_core::DecoderBuffer::new(self.view(info.buffer_view)?);
        let mut mesh = draco_core::Mesh::new();
        draco_core::MeshDecoder::new().decode(&mut buffer, &mut mesh).map_err(|error| anyhow!("the Draco geometry could not be read: {error}"))?;
        Ok(Some(DracoMesh { mesh, ids: info.attributes }))
    }

    pub fn image(&self, index: usize) -> Result<Pixels> {
        if self.made.is_empty() { image::decode(&self.image_bytes(&self.document.images[index])?) } else { image::produce(&self.made, index) }
    }

    fn image_bytes(&self, image: &Image) -> Result<std::borrow::Cow<'_, [u8]>> {
        match (image.buffer_view, &image.uri) {
            (Some(view), _) => Ok(self.view(view)?.into()),
            (None, Some(uri)) => Ok(self.load_uri(uri)?.into()),
            _ => Err(anyhow!("an image has no data")),
        }
    }
}

impl DracoMesh {
    pub fn floats<const N: usize>(&self, name: &str) -> Option<Vec<[f32; N]>> {
        let attribute = self.mesh.attribute_by_unique_id(*self.ids.get(name)?)?;
        let present = (attribute.num_components() as usize).min(N);
        if present == 0 {
            return None;
        }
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
        let fill = if name.starts_with("COLOR") { 1.0 } else { 0.0 };
        let values = attribute.read_f32s(self.mesh.num_points(), present);
        Some(values.chunks_exact(present).map(|row| std::array::from_fn(|c| row.get(c).map_or(fill, |value| value / scale))).collect())
    }

    pub fn indices(&self) -> Vec<u32> {
        self.mesh.faces().iter().flat_map(|face| face.iter().map(|point| point.0)).collect()
    }
}
