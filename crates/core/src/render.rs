use crate::camera::{Camera, View};
use crate::gltf::GuiLight;
use crate::formats::linear_color;
use crate::geometry::{COLORS, Geometry, Indices, NORMAL, POSITION, SECOND_UV, SKIN, STREAMS, STRIDES, Span, TANGENT, UV};
use crate::gpu::{Gpu, bytes_of, made};
use crate::image::Pixels;
use crate::picture::Shot;
use crate::scene::{Alpha, Batch, Channels, Material, Morph, Motion, SLOTS, SURFACE, Sampling, Scene, TICKS_PER_SECOND, Texture, Topology, Wrap};
use anyhow::{Context, Result};
use glam::{Mat4, Vec2, Vec3, Vec4};
use rayon::prelude::*;
use std::borrow::Cow;
use std::cell;
use std::collections::{BTreeMap, HashMap};
use std::collections::hash_map::Entry;
use std::ffi::c_void;
use std::f32::consts::TAU;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Interface, PCSTR, s};

mod studio {
    include!(concat!(env!("OUT_DIR"), "/studio.rs"));
    pub static CUBEMAP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/studio.bin"));
    pub static TABLE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/lights.bin"));
}

macro_rules! shader {
    ($name:literal) => {
        include_bytes!(concat!(env!("OUT_DIR"), "/", $name, ".cso"))
    };
}

const COLOR: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;
const SAMPLES: u32 = 4;
const LOOSE_MIP_LIMIT: f32 = 2.0;
const SORT_LIMIT: usize = 400_000;
const SORT_STEP: usize = 16_384;
const THUMBNAIL_SAMPLES: u32 = 8;
const GUI_FRONT: ([[f32; 4]; 2], f32) = ([[-0.2006, 0.9749, 0.0969, 0.6422], [-0.2209, 0.1706, 0.9603, 0.5997]], 0.3968);
const GUI_SIDE: ([[f32; 4]; 2], f32) = ([[-0.1046, 0.9761, 0.1904, 0.5943], [-0.9317, 0.2644, -0.2488, 0.5992]], 0.4001);
const GROUND: u32 = 256;
const GROUND_SPREAD: f32 = 0.5;
const GROUND_REACH: f32 = 3.0;
const PLAIN: Options = Options { floor: 0.0, wireframe: None, label: 0.0, invert: false };

const FLAG_UNLIT: u32 = 32;
const FLAG_SPECULAR_GLOSSINESS: u32 = 64;
const FLAG_MASK: u32 = 128;
const FLAG_BLEND: u32 = 256;
const FLAG_PAIRED: u32 = 512;
const SOLID_FROM: f32 = 0.98;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct LightRow {
    rows: [[f32; 4]; 3],
    towards: [f32; 4],
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Frame {
    view_projection: Mat4,
    eye: Vec3,
    light_count: u32,
    center: Vec3,
    radius: f32,
    shadow_spin: Vec2,
    shadow_texel: f32,
    environment_mips: f32,
    floor_height: f32,
    floor_strength: f32,
    occluder_count: u32,
    ground_span: f32,
    wire_color: [f32; 4],
    gui_lights: [[f32; 4]; 2],
    gui_ambient: f32,
    gui: u32,
    gui_padding: [f32; 2],
    lights: [LightRow; studio::LIGHTS],
    occluders: [LightRow; studio::LIGHTS],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GroundRow {
    step: [f32; 2],
    height: f32,
    texel: f32,
    spread: f32,
    pad: [f32; 3],
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Whole,
    Solid,
    Clear,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Object {
    world: Mat4,
    normal: Mat4,
    first_joint: u32,
    flat_lines: u32,
    part: Part,
    grounded: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MaterialRow {
    base: [f32; 4],
    emissive: [f32; 3],
    metallic: f32,
    f0: [f32; 3],
    roughness: f32,
    normal_scale: f32,
    occlusion: f32,
    cutoff: f32,
    specular: f32,
    clearcoat: f32,
    clearcoat_roughness: f32,
    transmission: f32,
    flags: u32,
    second_uv: [u32; 8],
    uv_rows: [[f32; 4]; 10],
    next_frame: [f32; 2],
    frame_blend: f32,
    pad: f32,
}

pub struct Quality {
    pub directions: usize,
    pub shadow_size: u32,
    pub texture_limit: u32,
}

impl Quality {
    pub fn viewer(triangles: usize) -> Self {
        let directions = match triangles {
            0..=2_000_000 => 64,
            2_000_001..=6_000_000 => 32,
            _ => 16,
        };
        Self { directions, shadow_size: 512, texture_limit: crate::image::MAX_SIZE }
    }

    pub fn thumbnail(triangles: usize, size: u32) -> Self {
        let directions = match triangles {
            0..=100_000 => 32,
            100_001..=1_000_000 => 16,
            _ => 8,
        };
        Self { directions, shadow_size: 256, texture_limit: texture_limit(size) }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct Background {
    pub inner: [f32; 3],
    pub outer: [f32; 3],
}

impl Background {
    pub fn flat(color: [u8; 3]) -> Self {
        let color = linear_color(color.map(|channel| channel as f32 / 255.0));
        Self { inner: color, outer: color }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wire {
    Through,
    Front,
    Alone,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Wireframe {
    pub color: [f32; 3],
    pub wire: Wire,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Options {
    pub floor: f32,
    pub wireframe: Option<Wireframe>,
    pub label: f32,
    pub invert: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Cell {
    pub left: f32,
    pub top: f32,
    pub side: f32,
}

pub fn cells(count: usize, size: (u32, u32), label: f32) -> Vec<Cell> {
    let (width, height) = (size.0 as f32, size.1 as f32);
    let fit = |columns: usize| (width / columns as f32).min(height / count.div_ceil(columns) as f32 - label).max(1.0);
    let columns = (1..=count.max(1)).max_by(|a, b| fit(*a).total_cmp(&fit(*b)).then(a.cmp(b))).unwrap_or(1);
    let side = fit(columns).floor();
    let rows = count.div_ceil(columns);
    let top = ((height - (side + label) * rows as f32) / 2.0).floor();
    (0..count)
        .map(|index| {
            let row = index / columns;
            let left = ((width - side * columns.min(count - row * columns) as f32) / 2.0).floor();
            Cell { left: left + (index % columns) as f32 * side, top: top + row as f32 * (side + label), side }
        })
        .collect()
}

struct Surface {
    constants: ID3D11Buffer,
    flipbook: Vec<([f32; 2], f32)>,
    interpolate: bool,
    row: MaterialRow,
    frame: Option<(usize, f32)>,
    maps: [Option<ID3D11ShaderResourceView>; SLOTS],
    samplers: [Option<ID3D11SamplerState>; SLOTS],
    alpha: Alpha,
    double_sided: bool,
    casts: bool,
    solid: bool,
    hidden: bool,
}

struct Sorted {
    pieces: Vec<SortedPiece>,
    centers: Vec<Vec3>,
    buffer: Option<ID3D11Buffer>,
    runs: Vec<(u32, u32)>,
    from: Option<Vec3>,
}

struct SortedPiece {
    end: u32,
    material: u32,
    indices: Indices,
}

pub struct Model {
    strides: [usize; STREAMS],
    streams: [Option<ID3D11Buffer>; STREAMS],
    indices: ID3D11Buffer,
    joints: Option<(ID3D11Buffer, ID3D11ShaderResourceView)>,
    joint_starts: Vec<u32>,
    surfaces: Vec<Surface>,
    batches: Vec<Batch>,
    sorted: Option<Sorted>,
    globals: Vec<Mat4>,
    shadows: ID3D11ShaderResourceView,
    shadow_slices: Vec<ID3D11DepthStencilView>,
    shadow_size: u32,
    directions: Vec<LightRow>,
    ground: Ground,
    shadow_cursor: usize,
    shadows_stale: usize,
    shadows_drawn: usize,
    triangles: usize,
    floor: f32,
    pub cells: usize,
    pub center: Vec3,
    pub radius: f32,
    pub gui: Option<GuiLight>,
}

struct Ground {
    low: ID3D11DepthStencilView,
    low_view: ID3D11ShaderResourceView,
    high: ID3D11DepthStencilView,
    high_view: ID3D11ShaderResourceView,
    bands: [ID3D11RenderTargetView; 4],
    band_views: [ID3D11ShaderResourceView; 4],
    stale: bool,
}

impl Ground {
    fn new(gpu: &Gpu) -> Result<Self> {
        let depth = || -> Result<(ID3D11DepthStencilView, ID3D11ShaderResourceView)> {
            let texture = gpu.target(GROUND, GROUND, DXGI_FORMAT_R32_TYPELESS, 1, D3D11_BIND_DEPTH_STENCIL | D3D11_BIND_SHADER_RESOURCE)?;
            let target = D3D11_DEPTH_STENCIL_VIEW_DESC { Format: DXGI_FORMAT_D32_FLOAT, ViewDimension: D3D11_DSV_DIMENSION_TEXTURE2D, ..Default::default() };
            let read = D3D11_SHADER_RESOURCE_VIEW_DESC { Format: DXGI_FORMAT_R32_FLOAT, ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D, Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 } } };
            Ok((gpu.depth_view(&texture, Some(&target))?, gpu.view(&texture.cast()?, Some(&read))?))
        };
        let ((low, low_view), (high, high_view)) = (depth()?, depth()?);
        let mut bands = Vec::new();
        let mut band_views = Vec::new();
        for _ in 0..4 {
            let texture = gpu.target(GROUND, GROUND, DXGI_FORMAT_R16G16B16A16_FLOAT, 1, D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE)?;
            bands.push(gpu.render_view(&texture)?);
            band_views.push(gpu.view(&texture.cast()?, None)?);
        }
        fn four<T>(list: Vec<T>) -> Result<[T; 4]> {
            list.try_into().map_err(|_| anyhow::anyhow!("the floor shadow could not be set up"))
        }
        Ok(Self { low, low_view, high, high_view, bands: four(bands)?, band_views: four(band_views)?, stale: true })
    }
}

struct Drawing {
    view: ID3D11RenderTargetView,
    image: ID3D11ShaderResourceView,
    depth: ID3D11DepthStencilView,
}

struct Targets {
    size: (u32, u32),
    drawing: Option<Drawing>,
    total_view: ID3D11RenderTargetView,
    total_image: ID3D11ShaderResourceView,
}

pub struct Renderer {
    pub gpu: Gpu,
    blank: ID3D11Buffer,
    wide: cell::Cell<bool>,
    vs_model: ID3D11VertexShader,
    vs_model_skinned: ID3D11VertexShader,
    vs_shadow: ID3D11VertexShader,
    vs_shadow_skinned: ID3D11VertexShader,
    vs_floor: ID3D11VertexShader,
    vs_screen: ID3D11VertexShader,
    ps_model: ID3D11PixelShader,
    ps_cutout: ID3D11PixelShader,
    gs_wire: ID3D11GeometryShader,
    ps_wire: ID3D11PixelShader,
    ps_shadow: ID3D11PixelShader,
    ps_floor: ID3D11PixelShader,
    ps_bands: ID3D11PixelShader,
    ps_blur: ID3D11PixelShader,
    ps_average: ID3D11PixelShader,
    ps_picture: ID3D11PixelShader,
    ps_present: ID3D11PixelShader,
    ps_raw: ID3D11PixelShader,
    layouts: [ID3D11InputLayout; 2],
    half_layouts: [ID3D11InputLayout; 2],
    cull: ID3D11RasterizerState,
    cull_mirrored: ID3D11RasterizerState,
    cull_none: ID3D11RasterizerState,
    cull_none_mirrored: ID3D11RasterizerState,
    raster_shadow: ID3D11RasterizerState,
    raster_ground: ID3D11RasterizerState,
    invert: bool,
    depth_write: ID3D11DepthStencilState,
    depth_test: ID3D11DepthStencilState,
    depth_shadow: ID3D11DepthStencilState,
    depth_none: ID3D11DepthStencilState,
    blend_over: ID3D11BlendState,
    blend_average: ID3D11BlendState,
    frame: ID3D11Buffer,
    object: ID3D11Buffer,
    shadow: ID3D11Buffer,
    screen: ID3D11Buffer,
    painting: ID3D11Buffer,
    ground: ID3D11Buffer,
    lights: [LightRow; studio::LIGHTS],
    environment: ID3D11ShaderResourceView,
    smooth: ID3D11SamplerState,
    targets: Option<Targets>,
}

fn layout_element(name: PCSTR, index: u32, format: DXGI_FORMAT, slot: usize) -> D3D11_INPUT_ELEMENT_DESC {
    D3D11_INPUT_ELEMENT_DESC { SemanticName: name, SemanticIndex: index, Format: format, InputSlot: slot as u32, AlignedByteOffset: D3D11_APPEND_ALIGNED_ELEMENT, InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA, InstanceDataStepRate: 0 }
}

fn halton(index: u32, base: u32) -> f32 {
    let (mut result, mut fraction, mut i) = (0.0, 1.0, index);
    while i > 0 {
        fraction /= base as f32;
        result += fraction * (i % base) as f32;
        i /= base;
    }
    result
}

fn light_rows() -> [LightRow; studio::LIGHTS] {
    let table: Vec<f32> = studio::TABLE.as_chunks::<4>().0.iter().map(|bytes| f32::from_le_bytes(*bytes)).collect();
    let mut lights = [LightRow::default(); studio::LIGHTS];
    for (light, row) in lights.iter_mut().zip(table.as_chunks::<6>().0) {
        let color = Vec3::new(row[3], row[4], row[5]) / studio::LIGHTS as f32;
        *light = LightRow { rows: [[0.0; 4]; 3], towards: [row[0], row[1], row[2], 0.0], color: color.extend(0.0).to_array() };
    }
    lights
}

fn view_row(towards: Vec3, spread: f32, center: Vec3, reach: f32) -> LightRow {
    let side = if towards.y.abs() > 0.99 { Vec3::X } else { Vec3::Y.cross(towards).normalize() };
    let above = towards.cross(side);
    let axis = |axis: Vec3, scale: f32| (axis * scale).extend(0.5 - axis.dot(center) * scale).to_array();
    let half = 0.5 / reach;
    LightRow { rows: [axis(side, half), axis(above, -half), axis(towards, -half)], towards: towards.extend(spread).to_array(), color: [0.0; 4] }
}

fn direction_rows(count: usize, center: Vec3, radius: f32) -> Vec<LightRow> {
    let cos = 1.0 - 2.0 / count as f32;
    let spread = (1.0 - cos * cos).sqrt() / cos;
    (0..count)
        .map(|step| {
            let i = step * 37 % count;
            let up = 1.0 - 2.0 * (i as f32 + 0.5) / count as f32;
            let around = Vec2::from_angle(i as f32 * 2.399_963) * (1.0 - up * up).sqrt();
            view_row(Vec3::new(around.x, up, around.y), spread, center, radius)
        })
        .collect()
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PaintingRow {
    place: [f32; 4],
    from: [u32; 4],
    to: [u32; 4],
    blend: f32,
    pad: [f32; 3],
}

pub struct Canvas {
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
}

impl Canvas {
    pub fn new(gpu: &Gpu, pixels: &Pixels) -> Result<Self> {
        let texture = gpu.target(pixels.width, pixels.height, DXGI_FORMAT_R8G8B8A8_UNORM, 1, D3D11_BIND_SHADER_RESOURCE)?;
        let view = gpu.view(&texture.cast()?, None)?;
        let canvas = Self { texture, view };
        canvas.replace(gpu, pixels);
        Ok(canvas)
    }

    pub fn replace(&self, gpu: &Gpu, pixels: &Pixels) {
        unsafe { gpu.context.UpdateSubresource(&self.texture, 0, None, pixels.rgba.as_ptr() as *const c_void, pixels.width * 4, 0) };
    }
}

pub fn texture_limit(size: u32) -> u32 {
    (size * 4).next_power_of_two().max(1024)
}

pub fn upload_textures(device: &ID3D11Device, pictures: &[&Pixels], texture: &Texture) -> Result<Vec<ID3D11ShaderResourceView>> {
    let Pixels { width, height, .. } = *pictures[0];
    let levels = 32 - width.max(height).leading_zeros();
    let texels = |from: usize, count: usize| pictures.iter().map(|pixels| pixels.rgba.as_chunks::<4>().0.iter().flat_map(|texel| &texel[from..from + count]).copied().collect::<Vec<u8>>().into()).collect();
    let (format, size, bytes): (_, u32, Vec<Cow<[u8]>>) = match texture.channels {
        Channels::All => (if texture.srgb { DXGI_FORMAT_R8G8B8A8_UNORM_SRGB } else { DXGI_FORMAT_R8G8B8A8_UNORM }, 4, pictures.iter().map(|pixels| pixels.rgba.as_slice().into()).collect()),
        Channels::GreenBlue => (DXGI_FORMAT_R8G8_UNORM, 2, texels(1, 2)),
        Channels::Red => (DXGI_FORMAT_R8_UNORM, 1, texels(0, 1)),
    };
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: levels,
        ArraySize: pictures.len() as u32,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
        ..Default::default()
    };
    // every level needs data, and GenerateMips replaces all but the first
    let data: Vec<D3D11_SUBRESOURCE_DATA> = bytes.iter().flat_map(|bytes| (0..levels).map(|_| D3D11_SUBRESOURCE_DATA { pSysMem: bytes.as_ptr() as *const c_void, SysMemPitch: width * size, SysMemSlicePitch: 0 })).collect();
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, Some(data.as_ptr()), Some(&mut texture))? };
    let texture = made(texture)?;
    let slice = |slice: u32| {
        let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: format,
            ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2DARRAY,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 { Texture2DArray: D3D11_TEX2D_ARRAY_SRV { MostDetailedMip: 0, MipLevels: levels, FirstArraySlice: slice, ArraySize: 1 } },
        };
        let mut view = None;
        unsafe { device.CreateShaderResourceView(&texture, Some(&desc), Some(&mut view))? };
        made(view)
    };
    (0..desc.ArraySize).map(slice).collect()
}

fn texture_views(gpu: &Gpu, scene: &mut Scene, limit: u32) -> Result<Vec<Option<ID3D11ShaderResourceView>>> {
    let mut views = std::mem::take(&mut scene.views);
    let mut alike: BTreeMap<_, Vec<(usize, &Pixels)>> = BTreeMap::new();
    let upload = |pictures: &[&Pixels], texture: &Texture| upload_textures(&gpu.device, pictures, texture).context("the model's textures do not fit on the graphics card");
    for (index, (texture, view)) in scene.textures.iter().zip(&mut views).enumerate() {
        let Some(pixels) = scene.images[texture.image].as_ref().filter(|_| view.is_none()) else { continue };
        if pixels.small() {
            alike.entry((pixels.width, pixels.height, texture.srgb, texture.channels)).or_default().push((index, pixels));
        } else {
            let less = if texture.sampling.nearest { None } else { pixels.shrunk(limit) };
            *view = Some(upload(&[less.as_ref().unwrap_or(pixels)], texture)?.remove(0));
        }
    }
    for group in alike.values().flat_map(|group| group.chunks(D3D11_REQ_TEXTURE2D_ARRAY_AXIS_DIMENSION as usize)) {
        let pictures: Vec<&Pixels> = group.iter().map(|(_, pixels)| *pixels).collect();
        let made = upload(&pictures, &scene.textures[group[0].0])?;
        group.iter().zip(made).for_each(|((index, _), view)| views[*index] = Some(view));
    }
    views.iter().flatten().for_each(|view| unsafe { gpu.context.GenerateMips(view) });
    scene.images = Vec::new();
    Ok(views)
}

fn surfaces(gpu: &Gpu, scene: &Scene, views: &[Option<ID3D11ShaderResourceView>]) -> Result<Vec<Surface>> {
    let mut samplers: HashMap<Sampling, ID3D11SamplerState> = HashMap::new();
    for texture in &scene.textures {
        if let Entry::Vacant(slot) = samplers.entry(texture.sampling) {
            slot.insert(sampler(gpu, &texture.sampling)?);
        }
    }
    scene
        .materials
        .iter()
        .map(|material| {
            let texture = |slot: usize| material.textures[slot].map(|slot| slot.texture);
            let mut row = material_row(material);
            if material.textures[SURFACE].is_some_and(|slot| scene.textures[slot.texture].channels == Channels::GreenBlue) {
                row.flags |= FLAG_PAIRED;
            }
            let constants = if material.flipbook.is_empty() {
                gpu.buffer(bytes_of(&[row]), D3D11_BIND_CONSTANT_BUFFER, D3D11_USAGE_IMMUTABLE)?
            } else {
                let buffer = gpu.dynamic(size_of::<MaterialRow>(), D3D11_BIND_CONSTANT_BUFFER, 0)?;
                gpu.write(&buffer, &[row])?;
                buffer
            };
            Ok(Surface {
                constants,
                flipbook: material.flipbook.clone(),
                interpolate: material.interpolate,
                row,
                frame: None,
                maps: std::array::from_fn(|slot| texture(slot).and_then(|index| views[index].clone())),
                samplers: std::array::from_fn(|slot| texture(slot).map(|index| samplers[&scene.textures[index].sampling].clone())),
                alpha: material.alpha,
                double_sided: material.double_sided || (!material.sides_given && material.alpha == Alpha::Mask),
                casts: material.transmission < 0.5,
                solid: material.alpha != Alpha::Blend || (material.transmission == 0.0 && material.base[3] >= SOLID_FROM),
                hidden: false,
            })
        })
        .collect()
}

fn upload_geometry(gpu: &Gpu, scene: &mut Scene, mut sorted: Option<&mut Sorted>) -> Result<([Option<ID3D11Buffer>; STREAMS], ID3D11Buffer)> {
    let mut pieces = std::mem::take(&mut scene.pieces);
    let mut streams = [const { None }; STREAMS];
    let mut uploads = gpu.uploads()?;
    for (stream, buffer) in streams.iter_mut().enumerate() {
        let morphs = stream == POSITION || (stream == NORMAL && scene.morphs.iter().any(Morph::has_normals));
        if !morphs && pieces.iter().all(|piece| piece.stream(stream).is_empty()) {
            continue;
        }
        let buffer = buffer.insert(gpu.empty(scene.vertices * scene.strides[stream], D3D11_BIND_VERTEX_BUFFER)?);
        for piece in &mut pieces {
            let (start, size) = (piece.first as usize * scene.strides[stream], piece.count * scene.strides[stream]);
            let fill = if piece.stream(stream).is_empty() { vec![if stream == COLORS { u8::MAX } else { 0 }; size] } else { Vec::new() };
            uploads.place(buffer, start, if fill.is_empty() { piece.stream(stream) } else { &fill })?;
            piece.free(stream);
        }
    }
    let indices = gpu.empty(scene.index_bytes, D3D11_BIND_INDEX_BUFFER)?;
    for piece in pieces {
        uploads.place(&indices, piece.index_start, piece.indices.bytes())?;
        if let Some(sorted) = &mut sorted
            && sorts(scene, &piece)
        {
            let start = sorted.pieces.last().map_or(0, |piece| piece.end);
            sorted.pieces.push(SortedPiece { end: start + piece.indices.len() as u32 / 3, material: scene.batches[piece.batch].material as u32, indices: piece.indices });
        }
    }
    Ok((streams, indices))
}

fn shadow_maps(gpu: &Gpu, size: u32, slices: u32) -> Result<(ID3D11ShaderResourceView, Vec<ID3D11DepthStencilView>)> {
    let shadow_texture = gpu.texture(
        &D3D11_TEXTURE2D_DESC {
            Width: size,
            Height: size,
            MipLevels: 1,
            ArraySize: slices,
            Format: DXGI_FORMAT_R16_TYPELESS,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_DEPTH_STENCIL.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        },
        None,
    )?;
    let shadow_slices = (0..slices)
        .map(|slice| {
            let desc = D3D11_DEPTH_STENCIL_VIEW_DESC {
                Format: DXGI_FORMAT_D16_UNORM,
                ViewDimension: D3D11_DSV_DIMENSION_TEXTURE2DARRAY,
                Flags: 0,
                Anonymous: D3D11_DEPTH_STENCIL_VIEW_DESC_0 { Texture2DArray: D3D11_TEX2D_ARRAY_DSV { MipSlice: 0, FirstArraySlice: slice, ArraySize: 1 } },
            };
            gpu.depth_view(&shadow_texture, Some(&desc))
        })
        .collect::<Result<_>>()?;
    let shadows = gpu.view(
        &shadow_texture.cast()?,
        Some(&D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R16_UNORM,
            ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2DARRAY,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 { Texture2DArray: D3D11_TEX2D_ARRAY_SRV { MostDetailedMip: 0, MipLevels: 1, FirstArraySlice: 0, ArraySize: slices } },
        }),
    )?;
    Ok((shadows, shadow_slices))
}

impl Model {
    pub fn upload(gpu: &Gpu, scene: &mut Scene, quality: &Quality) -> Result<Self> {
        let center = (scene.low + scene.high) / 2.0;
        let still = scene.outline.iter().map(|point| point.distance(center)).fold(0.0, f32::max).max(1e-5);
        let radius = (still + scene.rig.reach().min(still * 4.0)) * 1.02;

        let views = texture_views(gpu, scene, quality.texture_limit)?;
        let surfaces = surfaces(gpu, scene, &views)?;

        let mut sorted = Sorted::new(scene);
        let (streams, indices) = upload_geometry(gpu, scene, sorted.as_mut())?;

        let mut joint_starts = Vec::new();
        let mut joint_count = 0u32;
        for skin in &scene.rig.skins {
            joint_starts.push(joint_count);
            joint_count += skin.joints.len() as u32;
        }
        let joints = (streams[SKIN].is_some() && joint_count > 0)
            .then(|| -> Result<_> {
                let buffer = gpu.dynamic(joint_count as usize * 64, D3D11_BIND_SHADER_RESOURCE, 64)?;
                let view = gpu.view(&buffer.cast()?, None)?;
                Ok((buffer, view))
            })
            .transpose()?;

        let (shadows, shadow_slices) = shadow_maps(gpu, quality.shadow_size, quality.directions as u32)?;

        let batches = std::mem::take(&mut scene.batches);
        let mut model = Self {
            strides: scene.strides,
            streams,
            indices,
            joints,
            joint_starts,
            surfaces,
            batches,
            sorted,
            globals: Vec::new(),
            shadows,
            shadow_slices,
            shadow_size: quality.shadow_size,
            directions: direction_rows(quality.directions, center, radius),
            ground: Ground::new(gpu)?,
            shadow_cursor: 0,
            shadows_stale: quality.directions,
            shadows_drawn: 0,
            triangles: scene.triangles,
            floor: scene.floor,
            cells: scene.swatches.len(),
            center,
            radius,
            gui: scene.gui,
        };
        model.pose(gpu, scene, None)?;
        model.flip(gpu, 0.0)?;
        Ok(model)
    }

    pub fn pose(&mut self, gpu: &Gpu, scene: &Scene, at: Option<(usize, f32)>) -> Result<()> {
        let pose = scene.rig.pose(at);
        if let Some((buffer, _)) = &self.joints {
            let matrices: Vec<Mat4> = scene.rig.skins.iter().flat_map(|skin| skin.matrices(&pose.globals)).collect();
            gpu.write(buffer, &matrices)?;
        }
        for morph in &scene.morphs {
            let (positions, normals) = morph.apply(&pose.weights[morph.node]);
            for (stream, data) in [(POSITION, bytes_of(&positions)), (NORMAL, bytes_of(&normals))] {
                if let Some(buffer) = &self.streams[stream] {
                    gpu.place(buffer, morph.first_vertex * STRIDES[stream], data);
                }
            }
        }
        self.globals = pose.globals;
        Ok(())
    }

    pub fn flips(&self) -> bool {
        self.surfaces.iter().any(|surface| surface.flipbook.len() > 1)
    }

    pub fn flip(&mut self, gpu: &Gpu, time: f32) -> Result<bool> {
        let mut changed = false;
        for surface in self.surfaces.iter_mut().filter(|surface| !surface.flipbook.is_empty()) {
            let total: f32 = surface.flipbook.iter().map(|(_, seconds)| seconds).sum();
            let mut left = time % total;
            let frame = surface.flipbook.iter().position(|(_, seconds)| {
                left -= seconds;
                left < 0.0
            });
            let frame = frame.unwrap_or(surface.flipbook.len() - 1);
            let ([u, v], seconds) = surface.flipbook[frame];
            let blend = if surface.interpolate { tick_blend(left + seconds, seconds) } else { 0.0 };
            if surface.frame == Some((frame, blend)) {
                continue;
            }
            surface.frame = Some((frame, blend));
            let [next_u, next_v] = surface.flipbook[(frame + 1) % surface.flipbook.len()].0;
            let mut row = MaterialRow { next_frame: [next_u - u, next_v - v], frame_blend: blend, ..surface.row };
            for slot in 0..SLOTS {
                if row.flags & (1 << slot) != 0 {
                    row.uv_rows[slot * 2][2] += u;
                    row.uv_rows[slot * 2 + 1][2] += v;
                }
            }
            gpu.write(&surface.constants, &[row])?;
            changed = true;
        }
        Ok(changed)
    }

    pub fn shadows_ready(&self) -> bool {
        self.shadows_stale == 0 && !self.ground.stale
    }

    pub fn refresh_shadows(&mut self) {
        self.shadows_stale = self.directions.len();
        self.ground.stale = true;
    }

    pub fn layout(&self, size: (u32, u32), label: f32) -> Vec<Option<Cell>> {
        let slots = &self.surfaces[..self.cells.min(self.surfaces.len())];
        let mut placed = cells(slots.iter().filter(|surface| !surface.hidden).count(), size, label).into_iter();
        slots.iter().map(|surface| if surface.hidden { None } else { placed.next() }).collect()
    }

    pub fn hide(&mut self, hidden: &[bool]) {
        let mut changed = false;
        for (surface, &hide) in self.surfaces.iter_mut().zip(hidden) {
            changed |= surface.hidden != hide;
            surface.hidden = hide;
        }
        if changed {
            self.refresh_shadows();
        }
    }

    fn center_of(&self, batch: &Batch) -> Vec3 {
        match batch.motion {
            Motion::Node(node) => self.globals[node].transform_point3(batch.center),
            _ => batch.center,
        }
    }

    fn object(&self, motion: Motion, topology: Topology, part: Part, grounded: bool) -> Object {
        let flat_lines = (topology != Topology::Triangles) as u32;
        let grounded = grounded as u32;
        match motion {
            Motion::Node(node) => {
                let world = self.globals[node];
                Object { world, normal: world.inverse().transpose(), first_joint: 0, flat_lines, part, grounded }
            }
            Motion::Skin(skin) => Object { world: Mat4::IDENTITY, normal: Mat4::IDENTITY, first_joint: self.joint_starts[skin], flat_lines, part, grounded },
            Motion::Still => Object { world: Mat4::IDENTITY, normal: Mat4::IDENTITY, first_joint: 0, flat_lines, part, grounded },
        }
    }
}

impl Sorted {
    fn new(scene: &Scene) -> Option<Self> {
        let pieces = || scene.pieces.iter().filter(|piece| sorts(scene, piece));
        let mut centers = Vec::with_capacity(pieces().map(|piece| piece.indices.len() / 3).sum());
        for piece in pieces() {
            let point = |index: &u32| Vec3::from(piece.positions[(index - piece.first) as usize]);
            centers.extend(piece.indices.triangles().map(|triangle| triangle.iter().map(point).sum::<Vec3>() / 3.0));
        }
        if centers.is_empty() {
            return None;
        }
        Some(Self { pieces: Vec::new(), centers, buffer: None, runs: Vec::new(), from: None })
    }

    fn piece(&self, triangle: u32) -> (&SortedPiece, usize) {
        let at = self.pieces.partition_point(|piece| piece.end <= triangle);
        let start = if at == 0 { 0 } else { self.pieces[at - 1].end };
        (&self.pieces[at], (triangle - start) as usize)
    }

    fn sort(&mut self, gpu: &Gpu, eye: Vec3, settled: bool) -> Result<()> {
        if self.from == Some(eye) || (self.from.is_some() && !settled && self.centers.len() > SORT_LIMIT) {
            return Ok(());
        }
        let mut order: Vec<(u32, u32)> = self.centers.par_iter().enumerate().map(|(index, center)| (!center.distance_squared(eye).to_bits(), index as u32)).collect();
        order.par_sort_unstable();
        let mut runs = std::mem::take(&mut self.runs);
        runs.clear();
        let buffer = match self.buffer.take() {
            Some(buffer) => buffer,
            None => gpu.empty(order.len() * 12, D3D11_BIND_INDEX_BUFFER)?,
        };
        let mut uploads = gpu.uploads()?;
        let mut triangles = Vec::with_capacity(SORT_STEP);
        for (step, part) in order.chunks(SORT_STEP).enumerate() {
            triangles.clear();
            for (_, index) in part {
                let (piece, at) = self.piece(*index);
                triangles.push(piece.indices.triangle(at));
                let end = ((step * SORT_STEP + triangles.len()) * 3) as u32;
                match runs.last_mut().filter(|(_, material)| *material == piece.material) {
                    Some(run) => run.0 = end,
                    None => runs.push((end, piece.material)),
                }
            }
            let (at, bytes) = (step * SORT_STEP * 12, bytes_of(&triangles));
            if settled {
                uploads.place(&buffer, at, bytes)?;
            } else {
                gpu.place(&buffer, at, bytes);
            }
        }
        self.buffer = Some(buffer);
        self.runs = runs;
        self.from = Some(eye);
        Ok(())
    }
}

fn sorts(scene: &Scene, piece: &Geometry) -> bool {
    let batch = &scene.batches[piece.batch];
    batch_sorts(batch, scene.materials[batch.material].alpha)
}

fn batch_sorts(batch: &Batch, alpha: Alpha) -> bool {
    alpha == Alpha::Blend && batch.motion == Motion::Still && batch.topology == Topology::Triangles
}

fn material_row(material: &Material) -> MaterialRow {
    let mut flags = 0;
    let mut second_uv = [0; 8];
    let mut uv_rows = [[0.0; 4]; 10];
    for (slot, texture) in material.textures.iter().enumerate() {
        if let Some(texture) = texture {
            flags |= 1 << slot;
            second_uv[slot] = texture.second_uv as u32;
            for row in 0..2 {
                uv_rows[slot * 2 + row][..3].copy_from_slice(&texture.rows[row]);
            }
        }
    }
    flags |= if material.unlit { FLAG_UNLIT } else { 0 };
    flags |= if material.specular_glossiness { FLAG_SPECULAR_GLOSSINESS } else { 0 };
    flags |= match material.alpha {
        Alpha::Opaque => 0,
        Alpha::Mask => FLAG_MASK,
        Alpha::Blend => FLAG_BLEND,
    };
    MaterialRow {
        base: material.base,
        emissive: material.emissive,
        metallic: material.metallic,
        f0: material.f0,
        roughness: material.roughness,
        normal_scale: material.normal_scale,
        occlusion: material.occlusion,
        cutoff: if material.alpha == Alpha::Blend { SOLID_FROM } else { material.cutoff },
        specular: material.specular,
        clearcoat: material.clearcoat,
        clearcoat_roughness: material.clearcoat_roughness,
        transmission: material.transmission,
        flags,
        second_uv,
        uv_rows,
        next_frame: [0.0; 2],
        frame_blend: 0.0,
        pad: 0.0,
    }
}

pub(crate) fn tick_blend(elapsed: f32, seconds: f32) -> f32 {
    let ticks = (seconds * TICKS_PER_SECOND).round().max(1.0);
    (elapsed * TICKS_PER_SECOND + 1e-3).floor().clamp(0.0, ticks - 1.0) / ticks
}

fn sampler(gpu: &Gpu, sampling: &Sampling) -> Result<ID3D11SamplerState> {
    let wrap = sampling.wrap.map(|wrap| match wrap {
        Wrap::Repeat => D3D11_TEXTURE_ADDRESS_WRAP,
        Wrap::Mirror => D3D11_TEXTURE_ADDRESS_MIRROR,
        Wrap::Clamp => D3D11_TEXTURE_ADDRESS_CLAMP,
    });
    let (filter, max) = if sampling.nearest { (D3D11_FILTER_MIN_MAG_POINT_MIP_LINEAR, LOOSE_MIP_LIMIT) } else { (D3D11_FILTER_ANISOTROPIC, f32::MAX) };
    make_sampler(gpu, &D3D11_SAMPLER_DESC { Filter: filter, AddressU: wrap[0], AddressV: wrap[1], AddressW: D3D11_TEXTURE_ADDRESS_CLAMP, MaxAnisotropy: 8, ComparisonFunc: D3D11_COMPARISON_NEVER, MinLOD: 0.0, MaxLOD: max, ..Default::default() })
}

fn make_sampler(gpu: &Gpu, desc: &D3D11_SAMPLER_DESC) -> Result<ID3D11SamplerState> {
    let mut state = None;
    unsafe { gpu.device.CreateSamplerState(desc, Some(&mut state))? };
    made(state)
}

impl Renderer {
    pub fn new(gpu: Gpu) -> Result<Self> {
        let device = &gpu.device;
        let vertex = |code: &[u8]| -> Result<ID3D11VertexShader> {
            let mut shader = None;
            unsafe { device.CreateVertexShader(code, None, Some(&mut shader))? };
            made(shader)
        };
        let pixel = |code: &[u8]| -> Result<ID3D11PixelShader> {
            let mut shader = None;
            unsafe { device.CreatePixelShader(code, None, Some(&mut shader))? };
            made(shader)
        };
        let elements = |uv: DXGI_FORMAT| [
            layout_element(s!("POSITION"), 0, DXGI_FORMAT_R32G32B32_FLOAT, POSITION),
            layout_element(s!("NORMAL"), 0, DXGI_FORMAT_R32_UINT, NORMAL),
            layout_element(s!("TANGENT"), 0, DXGI_FORMAT_R32_UINT, TANGENT),
            layout_element(s!("TEXCOORD"), 0, uv, UV),
            layout_element(s!("TEXCOORD"), 1, DXGI_FORMAT_R32G32_FLOAT, SECOND_UV),
            layout_element(s!("COLOR"), 0, DXGI_FORMAT_R16G16B16A16_UNORM, COLORS),
            layout_element(s!("JOINTS"), 0, DXGI_FORMAT_R16G16B16A16_UINT, SKIN),
            layout_element(s!("WEIGHTS"), 0, DXGI_FORMAT_R16G16B16A16_UNORM, SKIN),
        ];
        let layout = |elements: &[D3D11_INPUT_ELEMENT_DESC], code: &[u8]| -> Result<ID3D11InputLayout> {
            let mut layout = None;
            unsafe { device.CreateInputLayout(elements, code, Some(&mut layout))? };
            made(layout)
        };
        let layouts = |uv: DXGI_FORMAT| -> Result<_> { Ok([layout(&elements(uv)[..6], shader!("vs_model"))?, layout(&elements(uv), shader!("vs_model_skinned"))?]) };
        let raster = |fill, cull, mirrored: bool, bias: i32, slope: f32, clip: bool| -> Result<ID3D11RasterizerState> {
            let mut state = None;
            let desc = D3D11_RASTERIZER_DESC { FillMode: fill, CullMode: cull, FrontCounterClockwise: (!mirrored).into(), DepthBias: bias, SlopeScaledDepthBias: slope, DepthClipEnable: clip.into(), MultisampleEnable: true.into(), ..Default::default() };
            unsafe { device.CreateRasterizerState(&desc, Some(&mut state))? };
            made(state)
        };
        let depth = |test: bool, write: bool, compare| -> Result<ID3D11DepthStencilState> {
            let mut state = None;
            let desc = D3D11_DEPTH_STENCIL_DESC { DepthEnable: test.into(), DepthWriteMask: if write { D3D11_DEPTH_WRITE_MASK_ALL } else { D3D11_DEPTH_WRITE_MASK_ZERO }, DepthFunc: compare, ..Default::default() };
            unsafe { device.CreateDepthStencilState(&desc, Some(&mut state))? };
            made(state)
        };
        let blend = |source, target| -> Result<ID3D11BlendState> {
            let mut desc = D3D11_BLEND_DESC::default();
            desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC { BlendEnable: true.into(), SrcBlend: source, DestBlend: target, BlendOp: D3D11_BLEND_OP_ADD, SrcBlendAlpha: source, DestBlendAlpha: target, BlendOpAlpha: D3D11_BLEND_OP_ADD, RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8 };
            let mut state = None;
            unsafe { device.CreateBlendState(&desc, Some(&mut state))? };
            made(state)
        };
        let constants = |size: usize| gpu.dynamic(size.next_multiple_of(16), D3D11_BIND_CONSTANT_BUFFER, 0);
        let edge = |filter, address, compare| make_sampler(&gpu, &D3D11_SAMPLER_DESC { Filter: filter, AddressU: address, AddressV: address, AddressW: address, MaxAnisotropy: 1, ComparisonFunc: compare, BorderColor: [1.0; 4], MinLOD: 0.0, MaxLOD: f32::MAX, ..Default::default() });

        Ok(Self {
            blank: gpu.buffer(&[[u8::MAX; 8], [0; 8], [0; 8]].concat(), D3D11_BIND_VERTEX_BUFFER, D3D11_USAGE_IMMUTABLE)?,
            wide: cell::Cell::new(false),
            vs_model: vertex(shader!("vs_model"))?,
            vs_model_skinned: vertex(shader!("vs_model_skinned"))?,
            vs_shadow: vertex(shader!("vs_shadow"))?,
            vs_shadow_skinned: vertex(shader!("vs_shadow_skinned"))?,
            vs_floor: vertex(shader!("vs_floor"))?,
            vs_screen: vertex(shader!("vs_screen"))?,
            ps_model: pixel(shader!("ps_model"))?,
            ps_cutout: pixel(shader!("ps_cutout"))?,
            gs_wire: {
                let mut shader = None;
                unsafe { device.CreateGeometryShader(shader!("gs_wire"), None, Some(&mut shader))? };
                made(shader)?
            },
            ps_wire: pixel(shader!("ps_wire"))?,
            ps_shadow: pixel(shader!("ps_shadow"))?,
            ps_floor: pixel(shader!("ps_floor"))?,
            ps_bands: pixel(shader!("ps_bands"))?,
            ps_blur: pixel(shader!("ps_blur"))?,
            ps_average: pixel(shader!("ps_average"))?,
            ps_picture: pixel(shader!("ps_picture"))?,
            ps_present: pixel(shader!("ps_present"))?,
            ps_raw: pixel(shader!("ps_raw"))?,
            layouts: layouts(DXGI_FORMAT_R32G32_FLOAT)?,
            half_layouts: layouts(DXGI_FORMAT_R16G16_FLOAT)?,
            cull: raster(D3D11_FILL_SOLID, D3D11_CULL_BACK, false, 0, 0.0, true)?,
            cull_mirrored: raster(D3D11_FILL_SOLID, D3D11_CULL_BACK, true, 0, 0.0, true)?,
            cull_none: raster(D3D11_FILL_SOLID, D3D11_CULL_NONE, false, 0, 0.0, true)?,
            cull_none_mirrored: raster(D3D11_FILL_SOLID, D3D11_CULL_NONE, true, 0, 0.0, true)?,
            raster_shadow: raster(D3D11_FILL_SOLID, D3D11_CULL_NONE, false, 24, 1.5, false)?,
            raster_ground: raster(D3D11_FILL_SOLID, D3D11_CULL_NONE, false, 0, 0.0, false)?,
            invert: false,
            depth_write: depth(true, true, D3D11_COMPARISON_GREATER_EQUAL)?,
            depth_test: depth(true, false, D3D11_COMPARISON_GREATER_EQUAL)?,
            depth_shadow: depth(true, true, D3D11_COMPARISON_LESS_EQUAL)?,
            depth_none: depth(false, false, D3D11_COMPARISON_ALWAYS)?,
            blend_over: blend(D3D11_BLEND_ONE, D3D11_BLEND_INV_SRC_ALPHA)?,
            blend_average: blend(D3D11_BLEND_BLEND_FACTOR, D3D11_BLEND_INV_BLEND_FACTOR)?,
            frame: constants(size_of::<Frame>())?,
            object: constants(size_of::<Object>())?,
            shadow: constants(64)?,
            screen: constants(48)?,
            painting: constants(size_of::<PaintingRow>())?,
            ground: constants(size_of::<GroundRow>())?,
            lights: light_rows(),
            environment: Self::load_environment(&gpu)?,
            smooth: edge(D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_COMPARISON_NEVER)?,
            targets: None,
            gpu,
        })
    }

    fn load_environment(gpu: &Gpu) -> Result<ID3D11ShaderResourceView> {
        let mut at = 0;
        let mut levels = Vec::new();
        for _ in 0..6 {
            for mip in 0..studio::MIPS {
                let size = studio::FACE >> mip;
                levels.push(D3D11_SUBRESOURCE_DATA { pSysMem: studio::CUBEMAP[at..].as_ptr() as *const c_void, SysMemPitch: size * 4, SysMemSlicePitch: 0 });
                at += (size * size * 4) as usize;
            }
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: studio::FACE,
            Height: studio::FACE,
            MipLevels: studio::MIPS,
            ArraySize: 6,
            Format: DXGI_FORMAT_R9G9B9E5_SHAREDEXP,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_IMMUTABLE,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            MiscFlags: D3D11_RESOURCE_MISC_TEXTURECUBE.0 as u32,
            ..Default::default()
        };
        let texture = gpu.texture(&desc, Some(&levels))?;
        gpu.view(&texture.cast()?, None)
    }

    fn set_viewport(&self, width: u32, height: u32) {
        unsafe { self.gpu.context.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: width as f32, Height: height as f32, MaxDepth: 1.0, ..Default::default() }])) };
    }

    fn aim(&self, model: &Model, grid: &[Option<Cell>], material: usize) -> bool {
        if model.surfaces[material].hidden {
            return false;
        }
        if grid.is_empty() {
            return true;
        }
        let Some(Some(cell)) = grid.get(material) else { return false };
        unsafe { self.gpu.context.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: cell.left, TopLeftY: cell.top, Width: cell.side, Height: cell.side, MinDepth: 0.0, MaxDepth: 1.0 }])) };
        true
    }

    fn ensure_targets(&mut self, size: (u32, u32)) -> Result<()> {
        if self.targets.as_ref().is_some_and(|targets| targets.size == size) {
            return Ok(());
        }
        self.targets = None;
        let gpu = &self.gpu;
        let (width, height) = size;
        let total = gpu.target(width, height, COLOR, 1, D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET)?;
        self.targets = Some(Targets {
            size,
            drawing: None,
            total_view: gpu.render_view(&total)?,
            total_image: gpu.view(&total.cast()?, None)?,
        });
        Ok(())
    }

    fn drawing(&mut self, size: (u32, u32)) -> Result<Drawing> {
        self.ensure_targets(size)?;
        if let Some(drawing) = self.targets.as_mut().and_then(|targets| targets.drawing.take()) {
            return Ok(drawing);
        }
        let color = self.gpu.target(size.0, size.1, COLOR, SAMPLES, D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE)?;
        let depth = self.gpu.target(size.0, size.1, DXGI_FORMAT_D32_FLOAT, SAMPLES, D3D11_BIND_DEPTH_STENCIL)?;
        Ok(Drawing { view: self.gpu.render_view(&color)?, image: self.gpu.view(&color.cast()?, None)?, depth: self.gpu.depth_view(&depth, None)? })
    }

    pub fn rest(&mut self) {
        if let Some(targets) = &mut self.targets {
            targets.drawing = None;
        }
    }

    fn bind_model(&self, model: &Model, shadow_pass: bool) {
        let context = &self.gpu.context;
        unsafe {
            let buffers = model.streams.each_ref().map(|buffer| Some(buffer.as_ref().unwrap_or(&self.blank).clone()));
            let strides: [u32; STREAMS] = std::array::from_fn(|stream| if model.streams[stream].is_some() { model.strides[stream] as u32 } else { 0 });
            let offsets: [u32; STREAMS] = std::array::from_fn(|stream| if model.streams[stream].is_some() || stream == COLORS { 0 } else { 8 });
            context.IASetVertexBuffers(0, STREAMS as u32, Some(buffers.as_ptr()), Some(strides.as_ptr()), Some(offsets.as_ptr()));
            self.bind_indices(model, false);
            let constants = [Some(self.frame.clone()), Some(self.object.clone()), None, Some(self.shadow.clone())];
            context.VSSetConstantBuffers(0, Some(&constants));
            context.PSSetConstantBuffers(0, Some(&constants));
            if let Some((_, view)) = &model.joints {
                context.VSSetShaderResources(8, Some(&[Some(view.clone())]));
            }
            if !shadow_pass {
                context.PSSetShaderResources(5, Some(&[Some(self.environment.clone()), Some(model.shadows.clone())]));
                context.PSSetShaderResources(11, Some(&[Some(model.ground.band_views[0].clone()), Some(model.ground.band_views[1].clone())]));
                context.PSSetSamplers(5, Some(&[Some(self.smooth.clone())]));
            }
        }
    }

    fn bind_indices(&self, model: &Model, wide: bool) {
        self.wide.set(wide);
        unsafe { self.gpu.context.IASetIndexBuffer(&model.indices, if wide { DXGI_FORMAT_R32_UINT } else { DXGI_FORMAT_R16_UINT }, 0) };
    }

    fn draw_spans(&self, model: &Model, spans: &[Span]) {
        for span in spans {
            if span.wide != self.wide.get() {
                self.bind_indices(model, span.wide);
            }
            unsafe { self.gpu.context.DrawIndexed(span.count, span.first, span.base as i32) };
        }
    }

    fn bind_surface(&self, surface: &Surface) {
        let context = &self.gpu.context;
        unsafe {
            context.PSSetConstantBuffers(2, Some(&[Some(surface.constants.clone())]));
            context.PSSetShaderResources(0, Some(&surface.maps));
            context.PSSetSamplers(0, Some(&surface.samplers));
        }
    }

    fn bind_motion(&self, model: &Model, motion: Motion, topology: Topology, part: Part, grounded: bool, shadow_pass: bool) -> Result<()> {
        self.gpu.write(&self.object, &[model.object(motion, topology, part, grounded)])?;
        let skinned = matches!(motion, Motion::Skin(_));
        let shader = match (shadow_pass, skinned) {
            (false, false) => &self.vs_model,
            (false, true) => &self.vs_model_skinned,
            (true, false) => &self.vs_shadow,
            (true, true) => &self.vs_shadow_skinned,
        };
        unsafe {
            let context = &self.gpu.context;
            let layouts = if model.strides[UV] == STRIDES[UV] { &self.layouts } else { &self.half_layouts };
            context.IASetInputLayout(&layouts[skinned as usize]);
            context.VSSetShader(shader, None);
            context.IASetPrimitiveTopology(match topology {
                Topology::Triangles => D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
                Topology::Lines => D3D11_PRIMITIVE_TOPOLOGY_LINELIST,
                Topology::Points => D3D11_PRIMITIVE_TOPOLOGY_POINTLIST,
            });
        }
        Ok(())
    }

    fn cull_for(&self, surface: &Surface, model: &Model, batch: &Batch) -> &ID3D11RasterizerState {
        let mirrored = match batch.motion {
            Motion::Node(node) => model.globals[node].determinant() < 0.0,
            _ => batch.mirrored,
        };
        self.cull(surface.double_sided, mirrored)
    }

    fn cull(&self, double_sided: bool, mirrored: bool) -> &ID3D11RasterizerState {
        match (double_sided, mirrored) {
            (true, false) => &self.cull_none,
            (true, true) => &self.cull_none_mirrored,
            (false, mirrored) if mirrored != self.invert => &self.cull_mirrored,
            (false, _) => &self.cull,
        }
    }

    pub fn draw_shadows(&self, model: &mut Model, triangle_budget: usize) -> Result<()> {
        if model.shadows_ready() {
            return Ok(());
        }
        let context = &self.gpu.context;
        unsafe {
            context.PSSetShaderResources(6, Some(&[None]));
            context.PSSetShaderResources(9, Some(&[None, None, None, None]));
            context.OMSetBlendState(None, None, u32::MAX);
        }
        self.bind_model(model, true);
        let casters: Vec<&Batch> = model.batches.iter().filter(|batch| batch.topology == Topology::Triangles && !batch.grounded && model.surfaces[batch.material].casts && !model.surfaces[batch.material].hidden).collect();
        if model.ground.stale {
            self.draw_ground(model, &casters)?;
            model.ground.stale = false;
        }
        if model.shadows_stale == 0 {
            unsafe { context.OMSetRenderTargets(None, None) };
            return Ok(());
        }
        let count = (triangle_budget / model.triangles.max(1)).clamp(1, model.shadows_stale);
        unsafe {
            context.RSSetState(&self.raster_shadow);
            context.OMSetDepthStencilState(&self.depth_shadow, 0);
        }
        self.set_viewport(model.shadow_size, model.shadow_size);
        for step in 0..count {
            let index = (model.shadow_cursor + step) % model.directions.len();
            let rows = model.directions[index].rows.map(Vec4::from);
            let clip = Mat4::from_cols(rows[0] * 2.0 - Vec4::W, Vec4::W - rows[1] * 2.0, rows[2], Vec4::W).transpose();
            self.gpu.write(&self.shadow, &[clip])?;
            unsafe {
                context.OMSetRenderTargets(None, &model.shadow_slices[index]);
                context.ClearDepthStencilView(&model.shadow_slices[index], D3D11_CLEAR_DEPTH.0, 1.0, 0);
            }
            self.cast(model, &casters)?;
        }
        unsafe { context.OMSetRenderTargets(None, None) };
        model.shadow_cursor = (model.shadow_cursor + count) % model.directions.len();
        model.shadows_stale -= count;
        model.shadows_drawn = (model.shadows_drawn + count).min(model.directions.len());
        Ok(())
    }

    fn cast(&self, model: &Model, casters: &[&Batch]) -> Result<()> {
        let context = &self.gpu.context;
        let mut motion = None;
        let mut solid: Vec<Span> = Vec::new();
        let flush = |solid: &mut Vec<Span>| {
            unsafe { context.PSSetShader(None, None) };
            self.draw_spans(model, solid);
            solid.clear();
        };
        for batch in casters {
            if motion != Some(batch.motion) {
                flush(&mut solid);
                self.bind_motion(model, batch.motion, Topology::Triangles, Part::Whole, false, true)?;
                motion = Some(batch.motion);
            }
            let surface = &model.surfaces[batch.material];
            if surface.alpha == Alpha::Opaque {
                batch.spans.iter().for_each(|span| span.add_to(&mut solid));
                continue;
            }
            flush(&mut solid);
            self.bind_surface(surface);
            unsafe { context.PSSetShader(&self.ps_shadow, None) };
            self.draw_spans(model, &batch.spans);
        }
        flush(&mut solid);
        Ok(())
    }

    fn ground_height(model: &Model) -> f32 {
        (model.center.y + model.radius - model.floor).max(1e-5)
    }

    fn draw_ground(&self, model: &Model, casters: &[&Batch]) -> Result<()> {
        let context = &self.gpu.context;
        let span = model.radius * GROUND_REACH;
        let height = Self::ground_height(model);
        let (center, floor) = (model.center, model.floor);
        let clip = Mat4::from_cols(Vec4::new(1.0 / span, 0.0, 0.0, -center.x / span), Vec4::new(0.0, 0.0, 1.0 / span, -center.z / span), Vec4::new(0.0, 1.0 / height, 0.0, -floor / height), Vec4::W).transpose();
        self.gpu.write(&self.shadow, &[clip])?;
        self.set_viewport(GROUND, GROUND);
        let ground = &model.ground;
        unsafe { context.RSSetState(&self.raster_ground) };
        for (target, depth, clear) in [(&ground.low, &self.depth_shadow, 1.0), (&ground.high, &self.depth_write, 0.0)] {
            unsafe {
                context.OMSetDepthStencilState(depth, 0);
                context.OMSetRenderTargets(None, target);
                context.ClearDepthStencilView(target, D3D11_CLEAR_DEPTH.0, clear, 0);
            }
            self.cast(model, casters)?;
        }
        let row = |step: [f32; 2]| GroundRow { step, height, texel: 2.0 * span / GROUND as f32, spread: GROUND_SPREAD, pad: [0.0; 3] };
        unsafe {
            context.OMSetRenderTargets(None, None);
            context.OMSetDepthStencilState(&self.depth_none, 0);
            context.RSSetState(&self.cull_none);
            context.IASetInputLayout(None);
            context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&self.vs_screen, None);
            context.PSSetConstantBuffers(5, Some(&[Some(self.ground.clone())]));
        }
        self.gpu.write(&self.ground, &[row([0.0, 0.0])])?;
        unsafe {
            context.OMSetRenderTargets(Some(&[Some(ground.bands[0].clone()), Some(ground.bands[1].clone())]), None);
            context.PSSetShaderResources(9, Some(&[Some(ground.low_view.clone()), Some(ground.high_view.clone())]));
            context.PSSetShader(&self.ps_bands, None);
            context.Draw(3, 0);
            context.PSSetShaderResources(9, Some(&[None, None]));
        }
        for (step, from, to) in [([1.0, 0.0], 0, 2), ([0.0, 1.0], 2, 0)] {
            self.gpu.write(&self.ground, &[row(step)])?;
            unsafe {
                context.OMSetRenderTargets(Some(&[Some(ground.bands[to].clone()), Some(ground.bands[to + 1].clone())]), None);
                context.PSSetShaderResources(11, Some(&[Some(ground.band_views[from].clone()), Some(ground.band_views[from + 1].clone())]));
                context.PSSetShader(&self.ps_blur, None);
                context.Draw(3, 0);
                context.OMSetRenderTargets(None, None);
                context.PSSetShaderResources(11, Some(&[None, None]));
            }
        }
        Ok(())
    }

    fn write_frame(&self, model: &Model, view_projection: Mat4, view: &View, sample: u32, options: &Options) -> Result<()> {
        let spin = if sample == 0 { Vec2::ZERO } else { Vec2::new(halton(sample, 5) * TAU, halton(sample, 7)) };
        let wire = options.wireframe.map_or([0.0; 3], |wireframe| wireframe.color);
        let (gui_lights, gui_ambient) = match model.gui {
            Some(GuiLight::Front) => GUI_FRONT,
            _ => GUI_SIDE,
        };
        let mut occluders = [LightRow::default(); studio::LIGHTS];
        occluders[..model.directions.len()].copy_from_slice(&model.directions);
        let frame = Frame {
            view_projection,
            eye: view.eye,
            light_count: studio::LIGHTS as u32,
            center: model.center,
            radius: model.radius,
            shadow_spin: spin,
            shadow_texel: 2.0 * model.radius / model.shadow_size as f32,
            environment_mips: studio::MIPS as f32,
            floor_height: model.floor - model.radius * 0.002,
            floor_strength: options.floor,
            occluder_count: model.shadows_drawn as u32,
            ground_span: model.radius * GROUND_REACH,
            wire_color: [wire[0], wire[1], wire[2], 1.0],
            gui_lights,
            gui_ambient,
            gui: match model.gui {
                None => 0,
                Some(GuiLight::World) => 2,
                Some(_) => 1,
            },
            gui_padding: [0.0; 2],
            lights: self.lights,
            occluders,
        };
        self.gpu.write(&self.frame, &[frame])
    }

    pub fn draw(&mut self, model: &mut Model, view: &View, options: &Options, sample: u32, size: (u32, u32)) -> Result<()> {
        let drawing = self.drawing(size)?;
        self.invert = options.invert;
        let grid = model.layout(size, options.label);
        let pixels = grid.iter().flatten().next().map_or(Vec2::new(size.0 as f32, size.1 as f32), |cell| Vec2::splat(cell.side.max(1.0)));
        let offset = if sample == 0 { Vec2::ZERO } else { Vec2::new(halton(sample, 2) - 0.5, halton(sample, 3) - 0.5) * 2.0 / pixels };
        self.write_frame(model, view.nudged(offset), view, sample, options)?;
        if let Some(sorted) = &mut model.sorted {
            sorted.sort(&self.gpu, view.eye, sample > 0)?;
        }
        let model = &*model;
        let targets = self.targets.as_ref().context("no render targets")?;
        let context = &self.gpu.context;
        unsafe {
            context.ClearRenderTargetView(&drawing.view, &[0.0; 4]);
            context.ClearDepthStencilView(&drawing.depth, D3D11_CLEAR_DEPTH.0, 0.0, 0);
            context.OMSetRenderTargets(Some(&[Some(drawing.view.clone())]), &drawing.depth);
            context.OMSetBlendState(None, None, u32::MAX);
            context.OMSetDepthStencilState(&self.depth_write, 0);
        }
        self.set_viewport(size.0, size.1);
        self.bind_model(model, false);
        let wire = options.wireframe.map(|wireframe| wireframe.wire);
        let shaded = wire != Some(Wire::Alone);
        if shaded {
            self.draw_solid(model, &grid)?;
        }
        unsafe {
            context.OMSetBlendState(&self.blend_over, None, u32::MAX);
            context.OMSetDepthStencilState(&self.depth_test, 0);
        }
        if options.floor > 0.0 && shaded && grid.is_empty() && view.eye.y > model.floor {
            unsafe {
                context.IASetInputLayout(None);
                context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                context.VSSetShader(&self.vs_floor, None);
                context.PSSetShader(&self.ps_floor, None);
                context.RSSetState(&self.cull_none);
                context.Draw(4, 0);
            }
        }
        if shaded {
            self.draw_blended(model, view, &grid)?;
        }
        if let Some(wire) = wire {
            self.draw_wireframe(model, &grid, wire)?;
        }
        self.set_viewport(size.0, size.1);

        unsafe {
            let share = 1.0 / (sample + 1) as f32;
            context.OMSetRenderTargets(Some(&[Some(targets.total_view.clone())]), None);
            context.OMSetBlendState(&self.blend_average, Some(&[share; 4]), u32::MAX);
        }
        self.draw_screen(&self.ps_average, 13, &drawing.image);
        if let Some(targets) = &mut self.targets {
            targets.drawing = Some(drawing);
        }
        Ok(())
    }

    pub fn draw_picture(&mut self, canvas: &Canvas, shot: &Shot, place: [f32; 4], size: (u32, u32)) -> Result<()> {
        self.blank(size)?;
        let targets = self.targets.as_ref().context("no render targets")?;
        self.gpu.write(&self.painting, &[PaintingRow { place, from: shot.from, to: shot.to, blend: shot.blend, pad: [0.0; 3] }])?;
        unsafe {
            let context = &self.gpu.context;
            context.OMSetRenderTargets(Some(&[Some(targets.total_view.clone())]), None);
            context.OMSetBlendState(None, None, u32::MAX);
            context.PSSetConstantBuffers(6, Some(&[Some(self.painting.clone())]));
        }
        self.set_viewport(size.0, size.1);
        self.draw_screen(&self.ps_picture, 7, &canvas.view);
        Ok(())
    }

    pub fn blank(&mut self, size: (u32, u32)) -> Result<()> {
        self.ensure_targets(size)?;
        let targets = self.targets.as_ref().context("no render targets")?;
        unsafe { self.gpu.context.ClearRenderTargetView(&targets.total_view, &[0.0; 4]) };
        Ok(())
    }

    fn draw_solid(&self, model: &Model, grid: &[Option<Cell>]) -> Result<()> {
        let context = &self.gpu.context;
        for shading in [false, true] {
            let mut motion = None;
            for batch in model.batches.iter().filter(|batch| model.surfaces[batch.material].solid) {
                let surface = &model.surfaces[batch.material];
                if motion != Some((batch.motion, batch.topology, batch.grounded)) {
                    self.bind_motion(model, batch.motion, batch.topology, Part::Solid, batch.grounded, false)?;
                    motion = Some((batch.motion, batch.topology, batch.grounded));
                }
                if !self.aim(model, grid, batch.material) {
                    continue;
                }
                if shading || surface.alpha != Alpha::Opaque {
                    self.bind_surface(surface);
                }
                unsafe {
                    match (shading, surface.alpha) {
                        (true, _) => context.PSSetShader(&self.ps_model, None),
                        (false, Alpha::Mask | Alpha::Blend) => context.PSSetShader(&self.ps_cutout, None),
                        (false, Alpha::Opaque) => context.PSSetShader(None, None),
                    }
                    context.RSSetState(self.cull_for(surface, model, batch));
                }
                self.draw_spans(model, &batch.spans);
            }
        }
        Ok(())
    }

    fn draw_blended(&self, model: &Model, view: &View, grid: &[Option<Cell>]) -> Result<()> {
        let context = &self.gpu.context;
        let part = |surface: &Surface| if surface.solid { Part::Clear } else { Part::Whole };
        unsafe { context.PSSetShader(&self.ps_model, None) };
        if let Some(sorted) = &model.sorted {
            let mut bound = None;
            unsafe { context.IASetIndexBuffer(sorted.buffer.as_ref(), DXGI_FORMAT_R32_UINT, 0) };
            let mut next = 0;
            for (end, material) in &sorted.runs {
                let first = std::mem::replace(&mut next, *end);
                let surface = &model.surfaces[*material as usize];
                if !self.aim(model, grid, *material as usize) {
                    continue;
                }
                if bound.replace(part(surface)) != Some(part(surface)) {
                    self.bind_motion(model, Motion::Still, Topology::Triangles, part(surface), false, false)?;
                }
                self.bind_surface(surface);
                unsafe {
                    context.RSSetState(self.cull(surface.double_sided, false));
                    context.DrawIndexed(end - first, first, 0);
                }
            }
            self.bind_indices(model, false);
        }
        let mut rest: Vec<&Batch> = model.batches.iter().filter(|batch| model.surfaces[batch.material].alpha == Alpha::Blend && !batch_sorts(batch, Alpha::Blend)).collect();
        let away = |batch: &Batch| model.center_of(batch).distance_squared(view.eye);
        rest.sort_by(|a, b| away(b).total_cmp(&away(a)));
        for batch in rest {
            let surface = &model.surfaces[batch.material];
            if !self.aim(model, grid, batch.material) {
                continue;
            }
            self.bind_motion(model, batch.motion, batch.topology, part(surface), batch.grounded, false)?;
            self.bind_surface(surface);
            unsafe { context.RSSetState(self.cull_for(surface, model, batch)) };
            self.draw_spans(model, &batch.spans);
        }
        Ok(())
    }

    fn draw_wireframe(&self, model: &Model, grid: &[Option<Cell>], wire: Wire) -> Result<()> {
        let context = &self.gpu.context;
        let depth = if wire == Wire::Front { &self.depth_test } else { &self.depth_none };
        unsafe {
            context.GSSetShader(&self.gs_wire, None);
            context.PSSetShader(&self.ps_wire, None);
            context.RSSetState(&self.cull_none);
            context.OMSetDepthStencilState(depth, 0);
        }
        for batch in model.batches.iter().filter(|batch| batch.topology == Topology::Triangles) {
            if !self.aim(model, grid, batch.material) {
                continue;
            }
            self.bind_motion(model, batch.motion, batch.topology, Part::Whole, batch.grounded, false)?;
            self.draw_spans(model, &batch.spans);
        }
        unsafe { context.GSSetShader(None, None) };
        Ok(())
    }

    fn draw_screen(&self, shader: &ID3D11PixelShader, slot: u32, image: &ID3D11ShaderResourceView) {
        let context = &self.gpu.context;
        unsafe {
            context.OMSetDepthStencilState(&self.depth_none, 0);
            context.RSSetState(&self.cull_none);
            context.IASetInputLayout(None);
            context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&self.vs_screen, None);
            context.PSSetShader(shader, None);
            context.PSSetShaderResources(slot, Some(&[Some(image.clone())]));
            context.Draw(3, 0);
            context.PSSetShaderResources(slot, Some(&[None]));
        }
    }

    pub fn present(&self, target: &ID3D11RenderTargetView, background: &Background) -> Result<()> {
        let targets = self.targets.as_ref().context("nothing has been drawn")?;
        let color = |color: [f32; 3]| [color[0], color[1], color[2], 1.0];
        self.gpu.write(&self.screen, &[color(background.inner), color(background.outer), [targets.size.0 as f32, targets.size.1 as f32, 0.0, 0.0]])?;
        unsafe {
            let context = &self.gpu.context;
            context.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
            context.OMSetBlendState(None, None, u32::MAX);
            context.PSSetConstantBuffers(4, Some(&[Some(self.screen.clone())]));
        }
        self.set_viewport(targets.size.0, targets.size.1);
        self.draw_screen(&self.ps_present, 7, &targets.total_image);
        Ok(())
    }

    pub fn capture(&self, background: Option<&Background>) -> Result<Vec<u8>> {
        let targets = self.targets.as_ref().context("nothing has been drawn")?;
        let texture = self.gpu.target(targets.size.0, targets.size.1, DXGI_FORMAT_B8G8R8A8_UNORM, 1, D3D11_BIND_RENDER_TARGET)?;
        let view = self.gpu.render_view(&texture)?;
        match background {
            Some(background) => self.present(&view, background)?,
            None => {
                unsafe {
                    self.gpu.context.OMSetRenderTargets(Some(&[Some(view.clone())]), None);
                    self.gpu.context.OMSetBlendState(None, None, u32::MAX);
                }
                self.set_viewport(targets.size.0, targets.size.1);
                self.draw_screen(&self.ps_raw, 7, &targets.total_image);
            }
        }
        unsafe { self.gpu.context.OMSetRenderTargets(None, None) };
        self.gpu.read(&texture)
    }

    pub fn pick(&self, model: &Model, view: &View, at: Vec2, size: (u32, u32)) -> Result<Option<Vec3>> {
        let ndc = Vec2::new((at.x + 0.5) / size.0 as f32 * 2.0 - 1.0, 1.0 - (at.y + 0.5) / size.1 as f32 * 2.0);
        let zoom = Mat4::from_cols(Vec4::new(size.0 as f32, 0.0, 0.0, 0.0), Vec4::new(0.0, size.1 as f32, 0.0, 0.0), Vec4::Z, Vec4::new(-ndc.x * size.0 as f32, -ndc.y * size.1 as f32, 0.0, 1.0));
        let full = view.projection * view.matrix;
        self.write_frame(model, zoom * full, view, 0, &PLAIN)?;
        let depth = self.gpu.target(1, 1, DXGI_FORMAT_D32_FLOAT, 1, D3D11_BIND_DEPTH_STENCIL)?;
        let depth_view = self.gpu.depth_view(&depth, None)?;
        let context = &self.gpu.context;
        unsafe {
            context.ClearDepthStencilView(&depth_view, D3D11_CLEAR_DEPTH.0, 0.0, 0);
            context.OMSetRenderTargets(None, &depth_view);
            context.OMSetDepthStencilState(&self.depth_write, 0);
        }
        self.set_viewport(1, 1);
        self.bind_model(model, false);
        for batch in model.batches.iter().filter(|batch| !model.surfaces[batch.material].hidden) {
            let surface = &model.surfaces[batch.material];
            self.bind_motion(model, batch.motion, batch.topology, Part::Whole, batch.grounded, false)?;
            unsafe {
                if surface.alpha == Alpha::Mask {
                    self.bind_surface(surface);
                    context.PSSetShader(&self.ps_cutout, None);
                } else {
                    context.PSSetShader(None, None);
                }
                context.RSSetState(self.cull_for(surface, model, batch));
            }
            self.draw_spans(model, &batch.spans);
        }
        unsafe { context.OMSetRenderTargets(None, None) };
        let bytes = self.gpu.read(&depth)?;
        let depth = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        Ok((depth > 0.0).then(|| full.inverse().project_point3(ndc.extend(depth))))
    }
}

pub fn thumbnail(renderer: &mut Renderer, scene: &mut Scene, size: u32) -> Result<Vec<u8>> {
    let mut model = Model::upload(&renderer.gpu, scene, &Quality::thumbnail(scene.triangles, size))?;
    scene.unload();
    let view = if model.gui.is_some() {
        View::gui()
    } else {
        renderer.draw_shadows(&mut model, usize::MAX)?;
        let mut camera = Camera::start(model.center);
        if model.cells > 0 {
            camera.frame_round(model.center, model.radius);
        } else {
            camera.frame_tight(&scene.outline, 1.0);
        }
        camera.view(1.0, model.center, model.radius)
    };
    for sample in 0..THUMBNAIL_SAMPLES {
        renderer.draw(&mut model, &view, &PLAIN, sample, (size, size))?;
    }
    renderer.capture(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared_exponent(texel: u32) -> Vec3 {
        let scale = 2f32.powi((texel >> 27) as i32 - 24);
        Vec3::new((texel & 511) as f32, (texel >> 9 & 511) as f32, (texel >> 18 & 511) as f32) * scale
    }

    fn face(index: usize) -> Vec<Vec3> {
        let face_size: usize = (0..studio::MIPS).map(|mip| ((studio::FACE >> mip) * (studio::FACE >> mip) * 4) as usize).sum();
        let top = studio::FACE as usize * studio::FACE as usize * 4;
        let start = index * face_size;
        studio::CUBEMAP[start..start + top].as_chunks::<4>().0.iter().map(|bytes| shared_exponent(u32::from_le_bytes(*bytes))).collect()
    }

    #[test]
    fn every_shader_is_compiled() {
        let blobs: [&[u8]; 18] = [
            shader!("vs_model"),
            shader!("vs_model_skinned"),
            shader!("vs_shadow"),
            shader!("vs_shadow_skinned"),
            shader!("vs_floor"),
            shader!("vs_screen"),
            shader!("ps_model"),
            shader!("ps_cutout"),
            shader!("gs_wire"),
            shader!("ps_wire"),
            shader!("ps_shadow"),
            shader!("ps_floor"),
            shader!("ps_bands"),
            shader!("ps_blur"),
            shader!("ps_average"),
            shader!("ps_picture"),
            shader!("ps_present"),
            shader!("ps_raw"),
        ];
        for blob in blobs {
            assert!(blob.len() > 64 && blob.starts_with(b"DXBC"));
        }
    }

    #[test]
    fn the_studio_cubemap_holds_every_face_and_mip() {
        let texels: u32 = (0..studio::MIPS).map(|mip| (studio::FACE >> mip) * (studio::FACE >> mip)).sum();
        assert_eq!(studio::CUBEMAP.len(), 6 * texels as usize * 4);
        assert_eq!(studio::FACE >> (studio::MIPS - 1), 4);
    }

    #[test]
    fn the_studio_is_brighter_above_than_below() {
        let mean = |index: usize| face(index).iter().map(|texel| texel.element_sum() / 3.0).sum::<f32>() / face(index).len() as f32;
        let (above, below) = (mean(2), mean(3));
        assert!(face(2).iter().chain(face(3).iter()).all(|texel| texel.is_finite() && texel.min_element() >= 0.0));
        assert!(above > below * 1.5, "above {above}, below {below}");
        assert!(below > 0.05, "the floor of the studio is black: {below}");
    }

    #[test]
    fn studio_lights_light_a_facing_surface_about_evenly() {
        let lights = light_rows();
        assert_eq!(lights.len(), studio::LIGHTS);
        for light in &lights {
            let towards = Vec3::from_slice(&light.towards[..3]);
            assert!((towards.length() - 1.0).abs() < 1e-3);
            assert!(light.color[..3].iter().all(|value| value.is_finite() && *value > 0.0));
        }
        let open = |normal: Vec3| lights.iter().map(|light| Vec3::from_slice(&light.color[..3]).element_sum() / 3.0 * normal.dot(Vec3::from_slice(&light.towards[..3])).max(0.0)).sum::<f32>();
        let facing = [Vec3::new(0.0, 0.0, 1.0), Vec3::new(0.5, 0.3, 0.8), Vec3::new(-0.5, 0.3, 0.8), Vec3::new(0.0, 0.8, 0.6)];
        let mean = facing.iter().map(|normal| open(normal.normalize())).sum::<f32>() / facing.len() as f32;
        assert!((0.7..1.3).contains(&mean), "facing light {mean}");
        assert!(open(Vec3::Y) > open(-Vec3::Y));
    }

    #[test]
    fn halton_steps_through_the_unit_range() {
        assert_eq!(halton(0, 2), 0.0);
        assert_eq!(halton(1, 2), 0.5);
        assert_eq!(halton(2, 2), 0.25);
        assert_eq!(halton(3, 2), 0.75);
        assert!((halton(1, 3) - 1.0 / 3.0).abs() < 1e-6);
        assert!((halton(4, 3) - 4.0 / 9.0).abs() < 1e-6);
        let mut seen: Vec<f32> = (1..64).map(|i| halton(i, 5)).collect();
        assert!(seen.iter().all(|value| (0.0..1.0).contains(value)));
        seen.sort_by(f32::total_cmp);
        seen.dedup();
        assert_eq!(seen.len(), 63);
    }

    #[test]
    fn shadow_directions_cover_the_sphere_and_fit_the_model() {
        let (center, radius) = (Vec3::new(1.0, 2.0, -3.0), 2.5);
        for count in [8, 16, 32, 64] {
            let rows = direction_rows(count, center, radius);
            assert_eq!(rows.len(), count);
            let towards: Vec<Vec3> = rows.iter().map(|row| Vec3::from_slice(&row.towards[..3])).collect();
            assert!(towards.iter().all(|towards| (towards.length() - 1.0).abs() < 1e-4));
            assert!(towards.iter().sum::<Vec3>().length() / (count as f32) < 0.1);
            assert!(towards.iter().filter(|towards| towards.y > 0.0).count() == count / 2);
            for row in &rows {
                assert!(row.towards[3] > 0.0);
                let place = |point: Vec3| row.rows.map(|axis| Vec4::from(axis).dot(point.extend(1.0)));
                let towards = Vec3::from_slice(&row.towards[..3]);
                let middle = place(center);
                assert!(middle.iter().all(|value| (value - 0.5).abs() < 1e-4));
                assert!(place(center + towards * radius)[2].abs() < 1e-4);
                assert!((place(center - towards * radius)[2] - 1.0).abs() < 1e-4);
            }
        }
    }

    #[test]
    fn large_textures_are_averaged_down_to_the_limit() {
        let pixels = Pixels { width: 4, height: 2, rgba: (0..32).map(|i| i as u8 * 8).collect() };
        assert!(pixels.shrunk(4).is_none());
        let small = pixels.shrunk(2).unwrap();
        assert_eq!((small.width, small.height), (2, 1));
        let average = |texels: [usize; 4], channel: usize| (texels.iter().map(|texel| pixels.rgba[texel * 4 + channel] as u32).sum::<u32>() / 4) as u8;
        assert_eq!(small.rgba[..4], [0, 1, 2, 3].map(|c| average([0, 1, 4, 5], c)));
        assert_eq!(small.rgba[4..], [0, 1, 2, 3].map(|c| average([2, 3, 6, 7], c)));
    }
}
