use focusviewer::disk::Input;
use focusviewer::geometry::STREAMS;
use focusviewer::gpu::Gpu;
use focusviewer::render::{Renderer, thumbnail};
use focusviewer::scene::{Load, Scene};
use std::path::{Path, PathBuf};

struct Fixture {
    path: &'static str,
    triangles: usize,
    clips: usize,
    images: usize,
    problem: Option<&'static str>,
}

const fn fixture(path: &'static str, triangles: usize, clips: usize, images: usize) -> Fixture {
    Fixture { path, triangles, clips, images, problem: None }
}

const FIXTURES: [Fixture; 26] = [
    fixture("cutout.glb", 16, 0, 1),
    fixture("moving.glb", 1144, 3, 1),
    fixture("pillar.glb", 12, 0, 0),
    fixture("still.glb", 3154, 0, 1),
    Fixture { problem: Some("not-here.png"), ..fixture("missing_texture.gltf", 1944, 2, 1) },
    fixture("moving.fbx", 1144, 3, 1),
    fixture("tex.obj", 20, 0, 10),
    fixture("tex.mtl", 120, 0, 10),
    fixture("moving.stl", 1144, 0, 0),
    fixture("tetra.stl", 4, 0, 0),
    fixture("moving.ply", 1144, 0, 0),
    fixture("skin.dae", 512, 1, 0),
    fixture("still.3mf", 3154, 0, 1),
    fixture("still.3ds", 3154, 0, 1),
    fixture("cube.off", 12, 0, 0),
    Fixture { problem: Some("nothere.usda"), ..fixture("usd/scene.usda", 9950, 0, 4) },
    fixture("moving.usdc", 1144, 1, 1),
    fixture("moving.usdz", 1144, 1, 1),
    fixture("moving.usd", 1144, 1, 1),
    fixture("house.vox", 232, 0, 0),
    fixture("box.bbmodel", 24, 0, 1),
    fixture("pack/assets/minecraft/blockstates/lamp.json", 12, 0, 1),
    fixture("pack/assets/minecraft/items/lamp.json", 12, 0, 1),
    fixture("pack/assets/minecraft/models/block/lamp.json", 12, 0, 1),
    fixture("pack/assets/minecraft/optifine/cem/creeper.jem", 24, 0, 1),
    fixture("pack/assets/minecraft/optifine/cem/head.jpm", 12, 0, 0),
];

fn models() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("models")
}

fn open(fixture: &Fixture) -> Scene {
    Scene::open(&models().join(fixture.path)).unwrap_or_else(|error| panic!("{}: {error:#}", fixture.path))
}

#[test]
fn every_fixture_loads() {
    for fixture in &FIXTURES {
        let scene = open(fixture);
        let found = (scene.triangles, scene.rig.clips.len(), scene.images.len());
        assert_eq!(found, (fixture.triangles, fixture.clips, fixture.images), "{}: triangles, clips, images", fixture.path);
        match fixture.problem {
            Some(problem) => assert!(scene.problems.len() == 1 && scene.problems[0].contains(problem), "{}: {:?}", fixture.path, scene.problems),
            None => assert!(scene.problems.is_empty(), "{}: {:?}", fixture.path, scene.problems),
        }
    }
}

#[test]
fn every_fixture_reads_the_same_each_time() {
    let layout = |path: &Path| {
        let file = focusviewer::formats::read(Input::open(path).unwrap(), Some(path)).unwrap_or_else(|error| panic!("{}: {error:#}", path.display()));
        let primitives: Vec<Vec<Option<usize>>> = file.document.meshes.iter().map(|mesh| mesh.primitives.iter().map(|primitive| primitive.material).collect()).collect();
        let channels: Vec<Vec<(Option<usize>, String)>> = file.document.animations.iter().map(|animation| animation.channels.iter().map(|channel| (channel.target.node, channel.target.path.clone())).collect()).collect();
        (primitives, channels)
    };
    for fixture in FIXTURES.iter().filter(|fixture| !fixture.path.ends_with(".glb") && !fixture.path.ends_with(".gltf")) {
        let path = models().join(fixture.path);
        let first = layout(&path);
        for _ in 0..8 {
            assert_eq!(layout(&path), first, "{}", fixture.path);
        }
    }
}

#[test]
fn every_fixture_reads_the_same_in_parts_as_in_one_go() {
    for fixture in FIXTURES {
        let path = models().join(fixture.path);
        let load = |input: Input| Scene::load(input, Some(&path), Load::default()).unwrap_or_else(|error| panic!("{}: {error:#}", fixture.path));
        let (parts, whole) = (load(Input::disk(&path).unwrap()), load(Input::Memory(std::fs::read(&path).unwrap())));
        assert_eq!((parts.triangles, parts.vertices, parts.index_bytes, parts.images.len()), (whole.triangles, whole.vertices, whole.index_bytes, whole.images.len()), "{}", fixture.path);
        for (a, b) in parts.pieces.iter().zip(&whole.pieces) {
            assert!((0..STREAMS).all(|stream| a.stream(stream) == b.stream(stream)) && a.indices.bytes() == b.indices.bytes(), "{}", fixture.path);
        }
        assert!(parts.images.iter().zip(&whole.images).all(|(a, b)| a.as_ref().map(|pixels| &pixels.rgba) == b.as_ref().map(|pixels| &pixels.rgba)), "{}", fixture.path);
    }
}

#[test]
fn every_format_has_a_fixture() {
    for format in focusviewer::formats::FORMATS {
        assert!(FIXTURES.iter().any(|fixture| fixture.path.ends_with(&format!(".{}", format.extension))), "no fixture for .{}", format.extension);
    }
}

#[test]
fn animated_textures_get_a_flipbook() {
    let scene = open(FIXTURES.iter().find(|fixture| fixture.path.ends_with("blockstates/lamp.json")).unwrap());
    let frames = scene.materials.iter().map(|material| material.flipbook.len()).max();
    assert_eq!(frames, Some(2));
}

#[test]
fn cut_short_files_fail_without_panicking() {
    let folder = std::env::temp_dir().join(format!("focusviewer-cut-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    for fixture in &FIXTURES {
        let bytes = std::fs::read(models().join(fixture.path)).unwrap();
        let name = Path::new(fixture.path).file_name().unwrap();
        for length in [0, 16, bytes.len() / 3, bytes.len() * 2 / 3] {
            let cut = folder.join(name);
            std::fs::write(&cut, &bytes[..length]).unwrap();
            let _ = std::panic::catch_unwind(|| Scene::open(&cut)).unwrap_or_else(|_| panic!("{} cut to {length} bytes panicked", fixture.path));
        }
    }
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn thumbnails_cover_the_middle_and_leave_corners_clear() {
    const SIZE: u32 = 64;
    let mut renderer = Renderer::new(Gpu::software().unwrap()).unwrap();
    for fixture in &FIXTURES {
        let mut scene = open(fixture);
        let pixels = thumbnail(&mut renderer, &mut scene, SIZE).unwrap_or_else(|error| panic!("{}: {error:#}", fixture.path));
        assert_eq!(pixels.len(), (SIZE * SIZE * 4) as usize, "{}", fixture.path);
        let alpha = |x: u32, y: u32| pixels[((y * SIZE + x) * 4 + 3) as usize];
        let covered = (0..SIZE * SIZE).filter(|at| alpha(at % SIZE, at / SIZE) > 0).count();
        assert!(covered > (SIZE * SIZE / 20) as usize, "{}: only {covered} pixels drawn", fixture.path);
        assert_eq!(alpha(0, 0), 0, "{}: the corner is not transparent", fixture.path);
    }
}
