#![allow(dead_code)]

use focusviewer::geometry::unpack;
use focusviewer::scene::{Alpha, Scene, Topology};
use glam::Vec3;
use std::path::{Path, PathBuf};

pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("focusviewer-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    pub fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    pub fn open(&self, name: &str) -> Scene {
        Scene::open(&self.path(name)).unwrap_or_else(|error| panic!("{name}: {error:#}"))
    }

    pub fn fail(&self, name: &str) -> String {
        match Scene::open(&self.path(name)) {
            Ok(_) => panic!("{name} opened but should have failed"),
            Err(error) => format!("{error:#}"),
        }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn nowhere(name: &str) -> PathBuf {
    std::env::temp_dir().join("focusviewer-test-nowhere").join(name)
}

pub fn parse(bytes: impl Into<Vec<u8>>, name: &str) -> Scene {
    Scene::parse(bytes.into(), Some(&nowhere(name))).unwrap_or_else(|error| panic!("{name}: {error:#}"))
}

pub fn fail(bytes: impl Into<Vec<u8>>, name: &str) -> String {
    let (path, bytes) = (nowhere(name), bytes.into());
    match std::panic::catch_unwind(|| Scene::parse(bytes, Some(&path))) {
        Ok(Ok(_)) => panic!("{name} opened but should have failed"),
        Ok(Err(error)) => format!("{error:#}"),
        Err(_) => panic!("{name} panicked"),
    }
}

pub fn models() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("models")
}

pub fn fixture(name: &str) -> Scene {
    Scene::open(&models().join(name)).unwrap_or_else(|error| panic!("{name}: {error:#}"))
}

pub fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-4
}

pub fn close(a: f32, b: f32, within: f32) -> bool {
    (a - b).abs() <= within
}

pub fn near3(a: impl Into<Vec3>, b: impl Into<Vec3>) -> bool {
    a.into().abs_diff_eq(b.into(), 1e-4)
}

pub fn size(scene: &Scene) -> Vec3 {
    scene.high - scene.low
}

#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv0: [f32; 2],
    pub color: [u16; 4],
}

pub fn points(scene: &Scene) -> Vec<Point> {
    let mut out = Vec::new();
    for piece in &scene.pieces {
        let direction = |list: &[u32], at: usize| list.get(at).map_or([0.0; 3], |packed| unpack(*packed).0.to_array());
        out.extend((0..piece.count).map(|at| Point {
            position: piece.positions[at],
            normal: direction(&piece.normals, at),
            uv0: piece.uvs.get(at).copied().unwrap_or_default(),
            color: piece.colors.get(at).copied().unwrap_or([u16::MAX; 4]),
        }));
    }
    out
}

pub fn corners(scene: &Scene) -> Vec<Point> {
    let points = points(scene);
    scene.pieces.iter().flat_map(|piece| piece.indices.iter()).map(|index| points[index as usize]).collect()
}

pub fn positions(scene: &Scene) -> Vec<Vec3> {
    points(scene).iter().map(|vertex| Vec3::from(vertex.position)).collect()
}

pub fn triangle_batches(scene: &Scene) -> usize {
    scene.batches.iter().filter(|batch| batch.topology == Topology::Triangles).count()
}

pub fn line_count(scene: &Scene) -> usize {
    scene.batches.iter().filter(|batch| batch.topology == Topology::Lines).map(|batch| batch.index_count as usize / 2).sum()
}

pub fn point_count(scene: &Scene) -> usize {
    scene.batches.iter().filter(|batch| batch.topology == Topology::Points).map(|batch| batch.index_count as usize).sum()
}

pub fn used_materials(scene: &Scene) -> Vec<usize> {
    let mut used: Vec<usize> = scene.batches.iter().map(|batch| batch.material).collect();
    used.sort();
    used.dedup();
    used
}

pub fn alphas(scene: &Scene) -> Vec<Alpha> {
    used_materials(scene).into_iter().map(|material| scene.materials[material].alpha).collect()
}

pub fn colors(scene: &Scene) -> Vec<[f32; 4]> {
    points(scene).iter().map(|vertex| vertex.color.map(|value| value as f32 / 65535.0)).collect()
}

pub fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let value = chunk.iter().enumerate().fold(0u32, |value, (i, byte)| value | (*byte as u32) << (16 - i * 8));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(LETTERS[(value >> (18 - i * 6) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub fn png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = ::png::Encoder::new(&mut out, width, height);
    encoder.set_color(::png::ColorType::Rgba);
    encoder.write_header().unwrap().write_image_data(rgba).unwrap();
    out
}

pub fn solid_png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    png(width, height, &color.repeat((width * height) as usize))
}

pub fn solid_tga(width: u32, height: u32, [red, green, blue, alpha]: [u8; 4]) -> Vec<u8> {
    let mut bytes = vec![0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    bytes.extend((width as u16).to_le_bytes());
    bytes.extend((height as u16).to_le_bytes());
    bytes.extend([32, 8]);
    bytes.extend([blue, green, red, alpha].repeat((width * height) as usize));
    bytes
}
