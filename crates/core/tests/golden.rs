mod render_kit;

use focusviewer::render::{Background, Options, Wire, Wireframe};
use render_kit::*;
use std::path::PathBuf;

const SIZE: (u32, u32) = (96, 72);

fn golden(name: &str) -> PathBuf {
    models().parent().unwrap().join("golden").join(format!("{name}.png"))
}

fn presented(model_name: &str, options: &Options, background: &Background, samples: u32) -> Shot {
    let mut renderer = renderer();
    let mut scene = open(model_name);
    let mut model = upload(&mut renderer, &mut scene);
    let view = view(&model, &scene, SIZE);
    draw(&mut renderer, &mut model, &view, options, samples, SIZE);
    Shot::new(SIZE.0, SIZE.1, renderer.capture(Some(background)).unwrap())
}

fn compare(name: &str, shot: &Shot) {
    let path = golden(name);
    if std::env::var_os("FOCUSVIEWER_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, focusviewer::image::encode_png(&shot.bgra, shot.width, shot.height, false).unwrap()).unwrap();
        return;
    }
    let bytes = std::fs::read(&path).unwrap_or_else(|_| panic!("{} is missing, run with FOCUSVIEWER_BLESS=1 to make it", path.display()));
    let expected = focusviewer::image::decode(&bytes).unwrap();
    let mut bgra = expected.rgba;
    bgra.chunks_mut(4).for_each(|pixel| pixel.swap(0, 2));
    let expected = Shot::new(expected.width, expected.height, bgra);
    let difference = shot.difference(&expected);
    let far = shot.changed(&expected, 16);
    if difference > 0.75 || far > 20 {
        shot.save(&format!("{name}_now"));
        panic!("{name} drifted from its golden image: mean difference {difference:.2}, {far} pixels off by more than 16");
    }
}

#[test]
fn the_showcase_scene_matches_its_golden_image() {
    compare("still_dark_floor", &presented("still.glb", &Options { floor: 0.45, ..PLAIN }, &DARK, 4));
}

#[test]
fn the_light_background_matches_its_golden_image() {
    compare("moving_light_floor", &presented("moving.glb", &Options { floor: 0.3, ..PLAIN }, &LIGHT, 4));
}

#[test]
fn the_front_wireframe_matches_its_golden_image() {
    let options = Options { floor: 0.45, wireframe: Some(Wireframe { color: [0.15, 0.5, 1.0], wire: Wire::Front }), ..PLAIN };
    compare("cutout_wire_front", &presented("cutout.glb", &options, &DARK, 4));
}

#[test]
fn the_minecraft_block_matches_its_golden_image() {
    compare("lamp_dark", &presented("pack/assets/minecraft/blockstates/lamp.json", &PLAIN, &DARK, 4));
}
