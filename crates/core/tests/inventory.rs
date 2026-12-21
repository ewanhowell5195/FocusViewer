mod common;
mod render_kit;

use common::Folder;
use focusviewer::render::thumbnail;
use focusviewer::scene::Scene;
use glam::{Mat4, Vec3};
use render_kit::{Shot, renderer};
use serde_json::json;

const SIZE: u32 = 128;
const SIDE: ([[f32; 3]; 2], [f32; 2], f32) = ([[-0.1046, 0.9761, 0.1904], [-0.9317, 0.2644, -0.2488]], [0.5943, 0.5992], 0.4001);

fn pack(name: &str) -> Folder {
    let folder = Folder::new(name);
    folder.write("assets/fvtest/textures/block/white.png", common::solid_png(16, 16, [255, 255, 255, 255]));
    let face = json!({ "texture": "#all" });
    let faces = json!({ "north": face, "south": face, "east": face, "west": face, "up": face, "down": face });
    let display = json!({ "gui": { "rotation": [30, 225, 0], "scale": [0.625, 0.625, 0.625] } });
    folder.write("assets/fvtest/models/block/white.json", json!({ "display": display, "textures": { "all": "fvtest:block/white" }, "elements": [{ "from": [0, 0, 0], "to": [16, 16, 16], "faces": faces }] }).to_string());
    folder.write("assets/fvtest/blockstates/white.json", json!({ "variants": { "": { "model": "fvtest:block/white" } } }).to_string());
    folder.write("assets/fvtest/items/white.json", json!({ "model": { "type": "minecraft:model", "model": "fvtest:block/white" } }).to_string());
    folder
}

fn shoot(folder: &Folder, name: &str) -> Shot {
    let mut scene = Scene::open_thumbnail(&folder.path(name)).unwrap();
    Shot::new(SIZE, SIZE, thumbnail(&mut renderer(), &mut scene, SIZE).unwrap())
}

fn turn(degrees: [f32; 3]) -> Mat4 {
    Mat4::from_rotation_x(degrees[0].to_radians()) * Mat4::from_rotation_y(degrees[1].to_radians()) * Mat4::from_rotation_z(degrees[2].to_radians())
}

fn check_faces(shot: &Shot, rotation: [f32; 3], shade: impl Fn(Vec3, Vec3) -> f32) {
    let view = Mat4::from_scale(Vec3::splat(0.625 / 8.0)) * turn(rotation);
    let mut seen = 0;
    for normal in [Vec3::X, Vec3::NEG_X, Vec3::Y, Vec3::NEG_Y, Vec3::Z, Vec3::NEG_Z] {
        let turned = view.transform_vector3(normal).normalize();
        if turned.z < 0.2 {
            continue;
        }
        let center = view.transform_point3(normal * 8.0);
        let (x, y) = (((center.x + 1.0) / 2.0 * SIZE as f32) as u32, ((1.0 - center.y) / 2.0 * SIZE as f32) as u32);
        let expected = (shade(normal, turned).min(1.0) * 255.0).round() as i32;
        let pixel = shot.at(x, y);
        assert_eq!(pixel[3], 255, "{normal} is covered");
        assert!(pixel[..3].iter().all(|channel| (*channel as i32 - expected).abs() <= 2), "{normal}: {pixel:?} should be {expected}");
        seen += 1;
    }
    assert_eq!(seen, 3);
}

#[test]
fn blockstates_are_isometric_with_block_face_shading() {
    let folder = pack("inventory-block");
    let shot = shoot(&folder, "assets/fvtest/blockstates/white.json");
    check_faces(&shot, [30.0, 135.0, 0.0], |normal, _| match (normal.x != 0.0, normal.y) {
        (true, _) => 0.6,
        (false, 0.0) => 0.8,
        (false, up) if up > 0.0 => 1.0,
        _ => 0.5,
    });
}

#[test]
fn models_and_items_use_their_gui_display_and_gui_lighting() {
    let folder = pack("inventory-item");
    let side = |_: Vec3, turned: Vec3| SIDE.2 + (0..2).map(|at| SIDE.1[at] * turned.dot(Vec3::from(SIDE.0[at])).max(0.0)).sum::<f32>();
    for name in ["assets/fvtest/models/block/white.json", "assets/fvtest/items/white.json"] {
        check_faces(&shoot(&folder, name), [30.0, 225.0, 0.0], side);
    }
}

#[test]
fn the_viewer_keeps_its_own_lighting() {
    let folder = pack("inventory-viewer");
    let scene = folder.open("assets/fvtest/blockstates/white.json");
    assert_eq!(scene.gui, None);
}

#[test]
fn translucent_textures_stay_translucent_with_straight_alpha() {
    let folder = pack("inventory-glass");
    folder.write("assets/fvtest/textures/block/glass.png", common::solid_png(16, 16, [200, 100, 50, 102]));
    let face = json!({ "texture": "#pane" });
    folder.write("assets/fvtest/models/item/glass.json", json!({ "gui_light": "front", "textures": { "pane": "fvtest:block/glass" }, "elements": [{ "from": [0, 0, 8], "to": [16, 16, 8], "faces": { "south": face } }] }).to_string());
    let shot = shoot(&folder, "assets/fvtest/models/item/glass.json");
    let middle = shot.at(SIZE / 2, SIZE / 2);
    assert!((middle[3] as i32 - 102).abs() <= 2, "alpha {middle:?}");
    for (channel, expected) in [(0, 200), (1, 100), (2, 50)] {
        assert!((middle[channel] as i32 - expected).abs() <= 3, "{middle:?} is not the texture colour");
    }
}
