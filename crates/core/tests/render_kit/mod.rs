#![allow(dead_code)]

use focusviewer::camera::{Camera, View};
use focusviewer::gpu::Gpu;
use focusviewer::render::{Background, Model, Options, Quality, Renderer, Wire, Wireframe};
use focusviewer::scene::Scene;
use glam::Vec3;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const DARK: Background = Background { inner: [0.085, 0.088, 0.095], outer: [0.024, 0.025, 0.028] };
pub const LIGHT: Background = Background { inner: [0.86, 0.87, 0.89], outer: [0.52, 0.53, 0.56] };
pub const PLAIN: Options = Options { floor: 0.0, wireframe: None, label: 0.0, invert: false };
pub const GREEN: [f32; 3] = [0.0, 1.0, 0.0];

pub fn quick() -> Quality {
    Quality { directions: 8, shadow_size: 128, texture_limit: 1024 }
}

pub fn wired(wire: Wire) -> Options {
    Options { wireframe: Some(Wireframe { color: GREEN, wire }), ..PLAIN }
}

pub fn renderer() -> Renderer {
    Renderer::new(Gpu::software().unwrap()).unwrap()
}

pub fn models() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("models")
}

pub fn open(name: &str) -> Scene {
    Scene::open(&models().join(name)).unwrap_or_else(|error| panic!("{name}: {error:#}"))
}

pub fn upload(renderer: &mut Renderer, scene: &mut Scene) -> Model {
    let mut model = Model::upload(&renderer.gpu, scene, &quick()).unwrap();
    renderer.draw_shadows(&mut model, usize::MAX).unwrap();
    model
}

pub fn camera(model: &Model, scene: &Scene, yaw: f32, pitch: f32, aspect: f32) -> Camera {
    let mut camera = Camera::start(model.center);
    camera.yaw = yaw.to_radians();
    camera.pitch = pitch.to_radians();
    camera.frame(&scene.outline, model.center, aspect);
    camera
}

pub fn view(model: &Model, scene: &Scene, size: (u32, u32)) -> View {
    let aspect = size.0 as f32 / size.1 as f32;
    let camera = camera(model, scene, 32.0, 16.0, aspect);
    camera.view(aspect, model.center, model.radius)
}

#[derive(Clone, PartialEq)]
pub struct Shot {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl Shot {
    pub fn new(width: u32, height: u32, bgra: Vec<u8>) -> Self {
        assert_eq!(bgra.len(), (width * height * 4) as usize);
        Self { width, height, bgra }
    }

    pub fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let start = ((y * self.width + x) * 4) as usize;
        let [b, g, r, a] = self.bgra[start..start + 4] else { unreachable!() };
        [r, g, b, a]
    }

    pub fn alpha(&self, x: u32, y: u32) -> u8 {
        self.at(x, y)[3]
    }

    pub fn points(&self) -> impl Iterator<Item = (u32, u32, [u8; 4])> + '_ {
        (0..self.height).flat_map(move |y| (0..self.width).map(move |x| (x, y, self.at(x, y))))
    }

    pub fn count(&self, test: impl Fn([u8; 4]) -> bool) -> usize {
        self.points().filter(|(_, _, pixel)| test(*pixel)).count()
    }

    pub fn covered(&self) -> usize {
        self.count(|pixel| pixel[3] > 0)
    }

    pub fn bounds(&self, test: impl Fn([u8; 4]) -> bool) -> Option<(u32, u32, u32, u32)> {
        self.points().filter(|(_, _, pixel)| test(*pixel)).fold(None, |found, (x, y, _)| match found {
            None => Some((x, y, x, y)),
            Some((left, top, right, bottom)) => Some((left.min(x), top.min(y), right.max(x), bottom.max(y))),
        })
    }

    pub fn centroid(&self, test: impl Fn([u8; 4]) -> bool) -> (f32, f32) {
        let (mut x, mut y, mut n) = (0.0, 0.0, 0.0);
        for (px, py, pixel) in self.points() {
            if test(pixel) {
                x += px as f32;
                y += py as f32;
                n += 1.0;
            }
        }
        assert!(n > 0.0, "nothing matched");
        (x / n, y / n)
    }

    pub fn reach(&self) -> f32 {
        let (left, top, right, bottom) = self.bounds(|pixel| pixel[3] > 0).expect("nothing drawn");
        let (half_wide, half_tall) = (self.width as f32 / 2.0, self.height as f32 / 2.0);
        let across = (half_wide - left as f32).max(right as f32 + 1.0 - half_wide) / half_wide;
        let down = (half_tall - top as f32).max(bottom as f32 + 1.0 - half_tall) / half_tall;
        across.max(down)
    }

    pub fn inside_edges(&self) -> bool {
        let (left, top, right, bottom) = self.bounds(|pixel| pixel[3] > 0).expect("nothing drawn");
        left > 0 && top > 0 && right < self.width - 1 && bottom < self.height - 1
    }

    pub fn difference(&self, other: &Shot) -> f64 {
        assert_eq!((self.width, self.height), (other.width, other.height));
        let total: u64 = self.bgra.iter().zip(&other.bgra).map(|(a, b)| a.abs_diff(*b) as u64).sum();
        total as f64 / self.bgra.len() as f64
    }

    pub fn changed(&self, other: &Shot, by: u8) -> usize {
        self.points().zip(other.points()).filter(|((_, _, a), (_, _, b))| (0..4).any(|c| a[c].abs_diff(b[c]) > by)).count()
    }

    pub fn save(&self, name: &str) {
        if let Some(folder) = std::env::var_os("FOCUSVIEWER_SHOTS") {
            let bytes = focusviewer::image::encode_png(&self.bgra, self.width, self.height, true).unwrap();
            std::fs::write(Path::new(&folder).join(format!("{name}.png")), bytes).unwrap();
        }
    }
}

pub fn draw(renderer: &mut Renderer, model: &mut Model, view: &View, options: &Options, samples: u32, size: (u32, u32)) -> Shot {
    for sample in 0..samples {
        renderer.draw(model, view, options, sample, size).unwrap();
    }
    Shot::new(size.0, size.1, renderer.capture(None).unwrap())
}

pub fn shoot(name: &str, options: &Options, size: (u32, u32)) -> Shot {
    let mut renderer = renderer();
    let mut scene = open(name);
    let mut model = upload(&mut renderer, &mut scene);
    let view = view(&model, &scene, size);
    draw(&mut renderer, &mut model, &view, options, 1, size)
}

pub fn srgb(value: f32) -> f32 {
    if value <= 0.0031308 { value * 12.92 } else { 1.055 * value.powf(1.0 / 2.4) - 0.055 }
}

pub fn wire_green(pixel: [u8; 4]) -> bool {
    let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(|channel| channel as i32 * pixel[3] as i32 / 255);
    pixel[3] > 0 && g > r + 40 && g > b + 40
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, byte)| n | (*byte as u32) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() { TABLE[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

#[derive(Default)]
pub struct Mesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub colors: Vec<[f32; 4]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

impl Mesh {
    pub fn quad(half: f32) -> Self {
        Self {
            positions: vec![[-half, -half, 0.0], [half, -half, 0.0], [half, half, 0.0], [-half, half, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 4],
            colors: Vec::new(),
            uvs: vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
            indices: vec![0, 1, 2, 0, 2, 3],
        }
    }

    pub fn cube(half: f32) -> Self {
        let mut mesh = Self::default();
        for axis in 0..3 {
            for side in [-1.0f32, 1.0] {
                let normal = Vec3::from_array(std::array::from_fn(|i| if i == axis { side } else { 0.0 }));
                let u = Vec3::from_array(std::array::from_fn(|i| if i == (axis + 1) % 3 { 1.0 } else { 0.0 }));
                let v = normal.cross(u);
                let first = mesh.positions.len() as u32;
                for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                    mesh.positions.push(((normal + u * a + v * b) * half).to_array());
                    mesh.normals.push(normal.to_array());
                    mesh.uvs.push([(a + 1.0) / 2.0, (b + 1.0) / 2.0]);
                }
                mesh.indices.extend([first, first + 1, first + 2, first, first + 2, first + 3]);
            }
        }
        mesh
    }

    pub fn sphere(radius: f32, around: u32, rings: u32) -> Self {
        let mut mesh = Self::default();
        for ring in 0..=rings {
            let (sin, cos) = (ring as f32 / rings as f32 * std::f32::consts::PI).sin_cos();
            for step in 0..=around {
                let (s, c) = (step as f32 / around as f32 * std::f32::consts::TAU).sin_cos();
                let normal = Vec3::new(c * sin, cos, -s * sin);
                mesh.positions.push((normal * radius).to_array());
                mesh.normals.push(normal.to_array());
                mesh.uvs.push([step as f32 / around as f32, ring as f32 / rings as f32]);
            }
        }
        for ring in 0..rings {
            for step in 0..around {
                let a = ring * (around + 1) + step;
                let b = a + around + 1;
                mesh.indices.extend([a, b, a + 1, a + 1, b, b + 1]);
            }
        }
        mesh
    }
}

#[derive(Default)]
pub struct Gltf {
    bytes: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
    meshes: Vec<Value>,
    nodes: Vec<Value>,
    materials: Vec<Value>,
    images: Vec<Value>,
    textures: Vec<Value>,
    animations: Vec<Value>,
    roots: Vec<usize>,
}

impl Gltf {
    fn accessor(&mut self, values: &[f32], width: usize, kind: &str) -> usize {
        while !self.bytes.len().is_multiple_of(4) {
            self.bytes.push(0);
        }
        let offset = self.bytes.len();
        self.bytes.extend(values.iter().flat_map(|value| value.to_le_bytes()));
        self.views.push(json!({ "buffer": 0, "byteOffset": offset, "byteLength": values.len() * 4 }));
        let count = values.len() / width;
        let (mut low, mut high) = (vec![f32::MAX; width], vec![f32::MIN; width]);
        for item in values.chunks(width) {
            for (i, value) in item.iter().enumerate() {
                low[i] = low[i].min(*value);
                high[i] = high[i].max(*value);
            }
        }
        self.accessors.push(json!({ "bufferView": self.views.len() - 1, "componentType": 5126, "count": count, "type": kind, "min": low, "max": high }));
        self.accessors.len() - 1
    }

    fn indices(&mut self, values: &[u32]) -> usize {
        let offset = self.bytes.len();
        self.bytes.extend(values.iter().flat_map(|value| value.to_le_bytes()));
        self.views.push(json!({ "buffer": 0, "byteOffset": offset, "byteLength": values.len() * 4 }));
        self.accessors.push(json!({ "bufferView": self.views.len() - 1, "componentType": 5125, "count": values.len(), "type": "SCALAR" }));
        self.accessors.len() - 1
    }

    pub fn material(&mut self, material: Value) -> usize {
        self.materials.push(material);
        self.materials.len() - 1
    }

    pub fn image(&mut self, rgba: &[u8], width: u32, height: u32) -> usize {
        let mut bgra = rgba.to_vec();
        bgra.chunks_mut(4).for_each(|pixel| pixel.swap(0, 2));
        let png = focusviewer::image::encode_png(&bgra, width, height, false).unwrap();
        self.images.push(json!({ "uri": format!("data:image/png;base64,{}", base64(&png)) }));
        self.textures.push(json!({ "source": self.images.len() - 1 }));
        self.textures.len() - 1
    }

    pub fn mesh(&mut self, mesh: &Mesh, material: usize) -> usize {
        self.mesh_as(mesh, material, 4)
    }

    pub fn mesh_as(&mut self, mesh: &Mesh, material: usize, mode: u32) -> usize {
        let flat = |rows: &[[f32; 3]]| rows.iter().flatten().copied().collect::<Vec<f32>>();
        let mut attributes = json!({ "POSITION": self.accessor(&flat(&mesh.positions), 3, "VEC3") });
        if !mesh.normals.is_empty() {
            attributes["NORMAL"] = json!(self.accessor(&flat(&mesh.normals), 3, "VEC3"));
        }
        if !mesh.colors.is_empty() {
            attributes["COLOR_0"] = json!(self.accessor(&mesh.colors.iter().flatten().copied().collect::<Vec<f32>>(), 4, "VEC4"));
        }
        if !mesh.uvs.is_empty() {
            attributes["TEXCOORD_0"] = json!(self.accessor(&mesh.uvs.iter().flatten().copied().collect::<Vec<f32>>(), 2, "VEC2"));
        }
        let indices = self.indices(&mesh.indices);
        self.meshes.push(json!({ "primitives": [{ "attributes": attributes, "indices": indices, "material": material, "mode": mode }] }));
        self.meshes.len() - 1
    }

    pub fn node(&mut self, node: Value) -> usize {
        self.nodes.push(node);
        self.roots.push(self.nodes.len() - 1);
        self.nodes.len() - 1
    }

    pub fn place(&mut self, mesh: &Mesh, material: Value, translation: [f32; 3], scale: [f32; 3]) -> usize {
        let material = self.material(material);
        let mesh = self.mesh(mesh, material);
        self.node(json!({ "mesh": mesh, "translation": translation, "scale": scale }))
    }

    pub fn animate(&mut self, node: usize, times: &[f32], translations: &[[f32; 3]]) {
        let input = self.accessor(times, 1, "SCALAR");
        let output = self.accessor(&translations.iter().flatten().copied().collect::<Vec<f32>>(), 3, "VEC3");
        self.animations.push(json!({
            "samplers": [{ "input": input, "output": output, "interpolation": "LINEAR" }],
            "channels": [{ "sampler": 0, "target": { "node": node, "path": "translation" } }],
        }));
    }

    pub fn scene(&self) -> Scene {
        Scene::parse(self.bytes(), None).unwrap()
    }

    pub fn bytes(&self) -> Vec<u8> {
        let document = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": self.roots }],
            "nodes": self.nodes,
            "meshes": self.meshes,
            "materials": self.materials,
            "accessors": self.accessors,
            "bufferViews": self.views,
            "buffers": [{ "byteLength": self.bytes.len(), "uri": format!("data:application/octet-stream;base64,{}", base64(&self.bytes)) }],
            "images": self.images,
            "textures": self.textures,
            "animations": self.animations,
        });
        serde_json::to_vec(&document).unwrap()
    }
}

pub fn color(rgba: [f32; 4]) -> Value {
    json!({ "pbrMetallicRoughness": { "baseColorFactor": rgba, "metallicFactor": 0.0, "roughnessFactor": 0.8 } })
}

pub fn unlit(rgba: [f32; 4]) -> Value {
    json!({ "pbrMetallicRoughness": { "baseColorFactor": rgba }, "extensions": { "KHR_materials_unlit": {} } })
}

pub fn with(mut material: Value, extra: Value) -> Value {
    for (key, value) in extra.as_object().unwrap() {
        material[key] = value.clone();
    }
    material
}
