mod common;

use common::{Folder, near, near3, points};
use focusviewer::gltf::GuiLight;
use focusviewer::scene::{Alpha, BASE, Scene};
use glam::{Mat3, Vec3};
use serde_json::{Value, json};

fn pack(name: &str) -> Folder {
    let folder = Folder::new(name);
    folder.write("assets/fvtest/textures/block/stone.png", common::solid_png(16, 16, [90, 90, 90, 255]));
    folder.write("assets/fvtest/models/block/cube.json", json!({ "elements": [cube([0, 0, 0], [16, 16, 16], "#all")] }).to_string());
    folder
}

fn cube(from: [i32; 3], to: [i32; 3], texture: &str) -> Value {
    let face = json!({ "texture": texture });
    json!({ "from": from, "to": to, "faces": { "north": face, "south": face, "east": face, "west": face, "up": face, "down": face } })
}

fn model(folder: &Folder, name: &str, value: Value) {
    folder.write(&format!("assets/fvtest/models/{name}.json"), value.to_string());
}

fn image_of(scene: &Scene, material: usize) -> &focusviewer::image::Pixels {
    let slot = scene.materials[material].textures[BASE].unwrap();
    scene.images[scene.textures[slot.texture].image].as_ref().unwrap()
}

fn linear(value: f32) -> f32 {
    if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
}

#[test]
fn parents_supply_elements_and_texture_variables() {
    let folder = pack("mc-parents");
    model(&folder, "block/middle", json!({ "parent": "fvtest:block/cube", "textures": { "all": "#side", "particle": "#side" } }));
    model(&folder, "block/stone", json!({ "parent": "fvtest:block/middle", "textures": { "side": "fvtest:block/stone" } }));
    let scene = folder.open("assets/fvtest/models/block/stone.json");
    assert_eq!(scene.triangles, 12);
    assert!(near3(scene.low, [-0.5; 3]) && near3(scene.high, [0.5; 3]), "blocks are centred: {:?} {:?}", scene.low, scene.high);
    assert!(scene.problems.is_empty(), "{:?}", scene.problems);
    let material = &scene.materials[scene.batches[0].material];
    assert!(!material.double_sided && near(material.roughness, 0.85) && material.alpha == Alpha::Opaque);
    let slot = material.textures[BASE].unwrap();
    assert!(scene.textures[slot.texture].sampling.nearest);
    assert_eq!(&image_of(&scene, scene.batches[0].material).rgba[..4], &[90, 90, 90, 255]);
}

#[test]
fn missing_models_parents_and_textures_are_reported() {
    let folder = pack("mc-missing");
    model(&folder, "block/orphan", json!({ "parent": "fvtest:block/nothing", "textures": { "all": "fvtest:block/stone" } }));
    let error = folder.fail("assets/fvtest/models/block/orphan.json");
    assert_eq!(error, "A parent model is missing: \"fvtest:block/nothing\" could not be found");
    model(&folder, "block/lost", json!({ "parent": "fvtest:block/cube", "textures": { "all": "fvtest:block/gone" } }));
    let scene = folder.open("assets/fvtest/models/block/lost.json");
    assert_eq!(scene.problems, ["A texture is missing: \"fvtest:block/gone\" could not be found"]);
    let pixels = image_of(&scene, scene.batches[0].material);
    assert_eq!((pixels.width, pixels.height), (16, 16));
    assert_eq!(&pixels.rgba[..4], &[255, 0, 248, 255]);
    assert_eq!(&pixels.rgba[8 * 4..8 * 4 + 4], &[0, 0, 0, 255]);
    model(&folder, "block/unnamed", json!({ "elements": [cube([0, 0, 0], [16, 16, 16], "#nothing")] }));
    let scene = folder.open("assets/fvtest/models/block/unnamed.json");
    assert!(scene.problems.is_empty(), "an undefined texture variable shows the missing texture quietly");
    assert_eq!(&image_of(&scene, scene.batches[0].material).rgba[..4], &[255, 0, 248, 255]);
    folder.write("assets/fvtest/blockstates/ghost.json", json!({ "variants": { "": { "model": "fvtest:block/ghost" } } }).to_string());
    assert_eq!(folder.fail("assets/fvtest/blockstates/ghost.json"), "A model is missing: \"fvtest:block/ghost\" could not be found");
    model(&folder, "block/bare", json!({ "textures": { "all": "fvtest:block/stone" } }));
    assert_eq!(folder.fail("assets/fvtest/models/block/bare.json"), "this Minecraft model has no faces to show");
}

#[test]
fn element_rotation_and_rescale() {
    let folder = pack("mc-rotation");
    let plane = |rescale: bool| json!({ "textures": { "all": "fvtest:block/stone" }, "elements": [{ "from": [0, 0, 8], "to": [16, 16, 8], "rotation": { "origin": [8, 8, 8], "axis": "y", "angle": 45, "rescale": rescale }, "faces": { "north": { "texture": "#all" }, "south": { "texture": "#all" } } }] });
    model(&folder, "block/turned", plane(false));
    model(&folder, "block/rescaled", plane(true));
    let turned = folder.open("assets/fvtest/models/block/turned.json");
    let half = std::f32::consts::FRAC_1_SQRT_2;
    assert!(near(turned.high.x - turned.low.x, half) && near(turned.high.z - turned.low.z, half), "{:?} {:?}", turned.low, turned.high);
    let rescaled = folder.open("assets/fvtest/models/block/rescaled.json");
    assert!(near(rescaled.high.x - rescaled.low.x, 1.0) && near(rescaled.high.z - rescaled.low.z, 1.0), "{:?} {:?}", rescaled.low, rescaled.high);
    assert!(near(rescaled.high.y - rescaled.low.y, 1.0));
    let free = json!({ "textures": { "all": "fvtest:block/stone" }, "elements": [{ "from": [0, 0, 8], "to": [16, 16, 8], "rotation": { "origin": [8, 8, 8], "y": 90 }, "faces": { "north": { "texture": "#all" } } }] });
    model(&folder, "block/free", free);
    let free = folder.open("assets/fvtest/models/block/free.json");
    assert!(near(free.high.x - free.low.x, 0.0) && near(free.high.z - free.low.z, 1.0), "{:?} {:?}", free.low, free.high);
}

#[test]
fn face_uvs_and_flipbooks() {
    let folder = pack("mc-flipbook");
    let strip: Vec<u8> = (0..16 * 64).flat_map(|at| [(at / (16 * 16)) as u8 * 60, 0, 0, 255]).collect();
    folder.write("assets/fvtest/textures/block/glow.png", common::png(16, 64, &strip));
    folder.write("assets/fvtest/textures/block/glow.png.mcmeta", json!({ "animation": { "frametime": 4 } }).to_string());
    model(&folder, "block/glow", json!({ "textures": { "all": "fvtest:block/glow" }, "elements": [{ "from": [0, 0, 0], "to": [16, 16, 16], "faces": { "up": { "texture": "#all", "uv": [0, 0, 8, 16] } } }] }));
    let scene = folder.open("assets/fvtest/models/block/glow.json");
    let material = &scene.materials[scene.batches[0].material];
    assert_eq!(material.flipbook.len(), 4);
    for (index, (offset, time)) in material.flipbook.iter().enumerate() {
        assert!(near(offset[0], 0.0) && near(offset[1], index as f32 * 0.25) && near(*time, 0.2), "{:?}", material.flipbook);
    }
    assert!(!material.interpolate);
    folder.write("assets/fvtest/textures/block/glow.png.mcmeta", json!({ "animation": { "frametime": 4, "interpolate": true } }).to_string());
    let blended = folder.open("assets/fvtest/models/block/glow.json");
    let blended = &blended.materials[blended.batches[0].material];
    assert!(blended.interpolate && blended.flipbook == material.flipbook);
    let uvs: Vec<[f32; 2]> = points(&scene).iter().map(|vertex| vertex.uv0).collect();
    assert!(uvs.iter().all(|uv| uv[0] <= 0.5 + 1e-4 && uv[1] <= 0.25 + 1e-4), "the uv is cropped to one frame: {uvs:?}");
    assert!(uvs.iter().any(|uv| near(uv[0], 0.5) && near(uv[1], 0.25)));
    let rotated = json!({ "textures": { "all": "fvtest:block/stone" }, "elements": [{ "from": [0, 0, 0], "to": [16, 16, 16], "faces": { "up": { "texture": "#all", "uv": [0, 0, 16, 8], "rotation": 90 } } }] });
    model(&folder, "block/rotated", rotated);
    let rotated = folder.open("assets/fvtest/models/block/rotated.json");
    let uvs: Vec<[f32; 2]> = points(&rotated).iter().map(|vertex| vertex.uv0).collect();
    assert!(uvs.iter().all(|uv| uv[1] <= 0.5 + 1e-4) && uvs.iter().any(|uv| near(uv[0], 1.0)));
}

fn wedge(folder: &Folder) {
    model(folder, "block/wedge", json!({ "textures": { "all": "fvtest:block/stone" }, "elements": [cube([0, 0, 0], [16, 8, 8], "#all")] }));
}

#[test]
fn blockstate_variants_pick_the_default_state() {
    let folder = pack("mc-variants");
    wedge(&folder);
    let variants = json!({ "variants": { "facing=east": { "model": "fvtest:block/wedge", "y": 90 }, "facing=north": { "model": "fvtest:block/wedge" }, "facing=south": [{ "model": "fvtest:block/wedge", "y": 180 }, { "model": "fvtest:block/gone" }] } });
    folder.write("assets/fvtest/blockstates/wedge.json", variants.to_string());
    let scene = folder.open("assets/fvtest/blockstates/wedge.json");
    assert_eq!(scene.triangles, 12);
    assert!(near3(scene.low, [-0.5, -0.5, 0.0]) && near3(scene.high, [0.5, 0.0, 0.5]), "facing north is the default: {:?} {:?}", scene.low, scene.high);
    folder.write("assets/fvtest/blockstates/eastern.json", json!({ "variants": { "facing=east": { "model": "fvtest:block/wedge", "y": 90 } } }).to_string());
    let east = folder.open("assets/fvtest/blockstates/eastern.json");
    assert!(near3(east.low, [-0.5, -0.5, -0.5]) && near3(east.high, [0.0, 0.0, 0.5]), "{:?} {:?}", east.low, east.high);
    folder.write("assets/fvtest/blockstates/tipped.json", json!({ "variants": { "": { "model": "fvtest:block/wedge", "x": 90 } } }).to_string());
    let tipped = folder.open("assets/fvtest/blockstates/tipped.json");
    assert!(near3(tipped.low, [-0.5, -0.5, -0.5]) && near3(tipped.high, [0.5, 0.0, 0.0]), "{:?} {:?}", tipped.low, tipped.high);
}

#[test]
fn uvlock_keeps_textures_world_aligned() {
    let folder = pack("mc-uvlock");
    model(&folder, "block/slab", json!({ "textures": { "all": "fvtest:block/stone" }, "elements": [{ "from": [0, 0, 0], "to": [16, 16, 16], "faces": { "up": { "texture": "#all", "uv": [0, 0, 16, 8] } } }] }));
    let read = |uvlock: bool| {
        folder.write("assets/fvtest/blockstates/slab.json", json!({ "variants": { "": { "model": "fvtest:block/slab", "y": 90, "uvlock": uvlock } } }).to_string());
        let scene = folder.open("assets/fvtest/blockstates/slab.json");
        let mut corners: Vec<([i32; 3], [i32; 2])> = points(&scene).iter().map(|vertex| (vertex.position.map(|value| (value * 16.0).round() as i32), vertex.uv0.map(|value| (value * 16.0).round() as i32))).collect();
        corners.sort();
        corners
    };
    let (free, locked) = (read(false), read(true));
    assert_ne!(free, locked);
    let spans = |corners: &[([i32; 3], [i32; 2])]| {
        let along_x: Vec<i32> = corners.iter().filter(|(position, _)| position[2] == corners[0].0[2]).map(|(_, uv)| uv[0]).collect();
        along_x.iter().max().unwrap() - along_x.iter().min().unwrap()
    };
    assert_eq!(spans(&free), 0, "without uvlock the texture turns with the block");
    assert_eq!(spans(&locked), 8, "with uvlock the half texture keeps its world direction");
}

#[test]
fn multipart_applies_every_matching_part() {
    let folder = pack("mc-multipart");
    model(&folder, "block/post", json!({ "textures": { "all": "fvtest:block/stone" }, "elements": [cube([6, 0, 6], [10, 16, 10], "#all")] }));
    model(&folder, "block/arm", json!({ "textures": { "all": "fvtest:block/stone" }, "elements": [cube([6, 6, 0], [10, 10, 6], "#all")] }));
    let parts = json!({ "multipart": [
        { "apply": { "model": "fvtest:block/post" } },
        { "when": { "north": "true" }, "apply": { "model": "fvtest:block/arm" } },
        { "when": { "north": "false" }, "apply": { "model": "fvtest:block/missing_side" } },
        { "when": { "OR": [{ "up": "true" }, { "east": "true" }] }, "apply": { "model": "fvtest:block/arm", "y": 180 } },
        { "when": { "AND": [{ "up": "false" }, { "west": "false" }] }, "apply": { "model": "fvtest:block/never" } }
    ] });
    folder.write("assets/fvtest/blockstates/fence.json", parts.to_string());
    let scene = folder.open("assets/fvtest/blockstates/fence.json");
    assert_eq!(scene.triangles, 24, "the post and the arm turned by the OR part");
    assert_eq!(scene.problems, ["A model is missing: \"fvtest:block/missing_side\" could not be found"]);
    assert!(near3(scene.low, [-0.125, -0.5, -0.5]) && near3(scene.high, [0.125, 0.5, 0.125]), "{:?} {:?}", scene.low, scene.high);
}

#[test]
fn fixed_block_tints_come_from_the_file_name() {
    let folder = pack("mc-tint");
    let face = json!({ "texture": "#all", "tintindex": 0 });
    let tinted = json!({ "textures": { "all": "fvtest:block/stone" }, "elements": [{ "from": [0, 0, 0], "to": [16, 1, 16], "faces": { "up": face, "down": { "texture": "#all" } } }] });
    model(&folder, "block/lily_pad", tinted.clone());
    model(&folder, "block/pad", tinted);
    let scene = folder.open("assets/fvtest/models/block/lily_pad.json");
    let tints: Vec<[f32; 4]> = scene.materials.iter().map(|material| material.base).collect();
    let green = [linear(0x20 as f32 / 255.0), linear(0x80 as f32 / 255.0), linear(0x30 as f32 / 255.0)];
    assert!(tints.iter().any(|base| near(base[0], green[0]) && near(base[1], green[1]) && near(base[2], green[2])), "{tints:?}");
    assert!(tints.iter().any(|base| near(base[0], 1.0) && near(base[1], 1.0)), "untinted faces stay white");
    let plain = folder.open("assets/fvtest/models/block/pad.json");
    assert!(plain.materials.iter().all(|material| material.base == [1.0; 4]));
}

#[test]
fn item_definitions_follow_their_default_branches() {
    let folder = pack("mc-items");
    let dot: Vec<u8> = [[255u8, 255, 255, 255], [0, 0, 0, 0], [0, 0, 0, 0], [255, 255, 255, 255]].concat();
    folder.write("assets/fvtest/textures/item/wand.png", common::png(2, 2, &dot));
    model(&folder, "item/wand", json!({ "parent": "builtin/generated", "textures": { "layer0": "fvtest:item/wand" } }));
    model(&folder, "item/chosen", json!({ "textures": { "all": "fvtest:block/stone" }, "elements": [cube([0, 0, 0], [1, 1, 1], "#all")] }));
    let use_chosen = json!({ "type": "minecraft:model", "model": "fvtest:item/chosen" });
    let wrong = |name: &str| json!({ "type": "minecraft:model", "model": format!("fvtest:item/wrong_{name}") });
    let definition = json!({ "model": { "type": "minecraft:composite", "models": [
        { "type": "minecraft:model", "model": "fvtest:item/wand", "tints": [{ "type": "minecraft:constant", "value": 16711680 }] },
        { "type": "minecraft:special", "model": { "type": "minecraft:chest" }, "base": "fvtest:item/wand" },
        { "type": "minecraft:condition", "property": "minecraft:using_item", "on_true": wrong("condition"), "on_false": use_chosen },
        { "type": "minecraft:select", "property": "minecraft:display_context", "cases": [{ "when": "gui", "model": wrong("case") }], "fallback": use_chosen },
        { "type": "minecraft:select", "property": "minecraft:display_context", "cases": [{ "when": "gui", "model": use_chosen }] },
        { "type": "minecraft:range_dispatch", "property": "minecraft:count", "entries": [{ "threshold": 0, "model": wrong("low") }, { "threshold": 5, "model": wrong("high") }, { "threshold": 1, "model": use_chosen }] },
        { "type": "minecraft:range_dispatch", "property": "minecraft:damage", "entries": [{ "threshold": 0.5, "model": wrong("damage") }], "fallback": use_chosen }
    ] } });
    folder.write("assets/fvtest/items/wand.json", definition.to_string());
    let scene = folder.open("assets/fvtest/items/wand.json");
    assert_eq!(scene.problems, ["The \"minecraft:chest\" special item model cannot be shown yet"]);
    let red = scene.materials.iter().find(|material| near(material.base[0], 1.0) && near(material.base[1], 0.0)).expect("the constant tint colours layer 0");
    assert_eq!(red.alpha, Alpha::Mask, "generated items cut out their transparent pixels");
    let chosen_boxes = 5;
    let wand_faces = 2 + 8;
    assert_eq!(scene.triangles, chosen_boxes * 12 + wand_faces * 2, "{}", scene.triangles);
}

#[test]
fn item_transformations_scale_their_models() {
    let folder = pack("mc-item-transform");
    let definition = json!({ "model": { "type": "minecraft:model", "model": "fvtest:block/stone", "transformation": { "scale": [0.5, 0.5, 0.5], "translation": [0.25, 0, 0] } } });
    model(&folder, "block/stone", json!({ "parent": "fvtest:block/cube", "textures": { "all": "fvtest:block/stone" } }));
    folder.write("assets/fvtest/items/small.json", definition.to_string());
    let scene = folder.open("assets/fvtest/items/small.json");
    assert!(near3(scene.high - scene.low, [0.5, 0.5, 0.5]), "{:?} {:?}", scene.low, scene.high);
}

#[test]
fn lamp_fixture_pack() {
    let pack = common::models().join("pack/assets/minecraft");
    for path in ["blockstates/lamp.json", "items/lamp.json", "models/block/lamp.json"] {
        let scene = Scene::open(&pack.join(path)).unwrap_or_else(|error| panic!("{path}: {error:#}"));
        assert_eq!(scene.triangles, 12, "{path}");
        assert!(scene.problems.is_empty(), "{path}: {:?}", scene.problems);
        let material = &scene.materials[scene.batches[0].material];
        assert_eq!(material.flipbook.len(), 2, "{path}");
        assert!(near(material.flipbook[1].0[1], 0.5) && near(material.flipbook[1].1, 0.2));
    }
}

#[test]
fn materials_are_named_after_their_textures() {
    let folder = pack("mc-material-names");
    model(&folder, "block/pair", json!({ "textures": { "a": "fvtest:block/stone", "b": "block/dirt" }, "elements": [cube([0, 0, 0], [8, 8, 8], "#a"), cube([8, 8, 8], [16, 16, 16], "#b")] }));
    let scene = Scene::open_swatches(&folder.path("assets/fvtest/models/block/pair.json")).unwrap();
    let mut names = scene.swatches.clone();
    names.sort();
    assert_eq!(names, ["block/dirt", "fvtest:block/stone"]);
}

#[test]
fn json_that_is_not_a_model_fails() {
    assert!(!common::fail("{\"hello\": 1}", "thing.json").is_empty());
    assert!(!common::fail("[1, 2]", "list.json").is_empty());
    assert!(!common::fail("{\"parent\": ", "cut.json").is_empty());
}

fn thumbnail(folder: &Folder, name: &str) -> Scene {
    Scene::open_thumbnail(&folder.path(name), 256).unwrap_or_else(|error| panic!("{name}: {error:#}"))
}

fn plane(from: [f32; 3], to: [f32; 3], angle: f32) -> Value {
    let face = json!({ "texture": "#all" });
    json!({ "from": from, "to": to, "rotation": { "origin": [8, 8, 8], "axis": "y", "angle": angle }, "faces": { "north": face, "south": face } })
}

#[test]
fn thumbnails_pick_the_gui_scene_and_its_lighting() {
    let folder = pack("mc-gui-light");
    let display = json!({ "gui": { "rotation": [30, 225, 0], "scale": [0.625, 0.625, 0.625] } });
    model(&folder, "block/stone", json!({ "parent": "fvtest:block/cube", "display": display, "textures": { "all": "fvtest:block/stone" } }));
    model(&folder, "item/flat", json!({ "parent": "builtin/generated", "textures": { "layer0": "fvtest:block/stone" } }));
    model(&folder, "item/lit", json!({ "parent": "fvtest:block/stone", "gui_light": "front" }));
    folder.write("assets/fvtest/blockstates/stone.json", json!({ "variants": { "": { "model": "fvtest:block/stone" } } }).to_string());
    folder.write("assets/fvtest/items/stone.json", json!({ "model": { "type": "minecraft:model", "model": "fvtest:block/stone" } }).to_string());
    for (name, light) in [("models/block/stone", GuiLight::Side), ("models/item/flat", GuiLight::Front), ("models/item/lit", GuiLight::Front), ("blockstates/stone", GuiLight::World), ("items/stone", GuiLight::Side)] {
        let path = format!("assets/fvtest/{name}.json");
        assert_eq!(thumbnail(&folder, &path).gui, Some(light), "{name}");
        assert_eq!(folder.open(&path).gui, None, "{name} in the viewer");
    }
    let scene = thumbnail(&folder, "assets/fvtest/models/block/stone.json");
    let across = 0.625 * 8.0 * 2f32.sqrt() / 8.0;
    let tall = 0.625 * (8.0 * 30f32.to_radians().cos() + 8.0 * 2f32.sqrt() * 30f32.to_radians().sin()) / 8.0;
    assert!((scene.high.x - across).abs() < 1e-3 && (scene.low.x + across).abs() < 1e-3, "{:?} {:?}", scene.low, scene.high);
    assert!((scene.high.y - tall).abs() < 1e-3 && (scene.low.y + tall).abs() < 1e-3, "{:?} {:?}", scene.low, scene.high);
    let block = thumbnail(&folder, "assets/fvtest/blockstates/stone.json");
    assert!(near3(block.low, scene.low) && near3(block.high, scene.high), "blockstates use the fixed isometric view: {:?} {:?}", block.low, block.high);
    let face_shading = points(&block).iter().all(|vertex| Vec3::from(vertex.normal).abs().max_element() > 0.999);
    assert!(face_shading, "blockstate faces keep their block normals for face shading");
}

#[test]
fn gui_displays_are_clamped_and_models_without_one_fill_the_slot_or_show_as_blocks() {
    let folder = pack("mc-gui-display");
    model(&folder, "block/huge", json!({ "parent": "fvtest:block/cube", "display": { "gui": { "translation": [200, 0, 0], "scale": [9, 9, 9] } }, "textures": { "all": "fvtest:block/stone" } }));
    model(&folder, "block/plain", json!({ "parent": "fvtest:block/cube", "textures": { "all": "fvtest:block/stone" } }));
    model(&folder, "item/plain", json!({ "parent": "fvtest:block/cube", "textures": { "all": "fvtest:block/stone" } }));
    folder.write("assets/fvtest/blockstates/plain.json", json!({ "variants": { "": { "model": "fvtest:block/plain" } } }).to_string());
    let huge = thumbnail(&folder, "assets/fvtest/models/block/huge.json");
    assert!(near3(huge.low, [(80.0 - 32.0) / 8.0, -4.0, -4.0]) && near3(huge.high, [(80.0 + 32.0) / 8.0, 4.0, 4.0]), "{:?} {:?}", huge.low, huge.high);
    let item = thumbnail(&folder, "assets/fvtest/models/item/plain.json");
    assert!(near3(item.low, [-1.0; 3]) && near3(item.high, [1.0; 3]), "{:?} {:?}", item.low, item.high);
    let block = thumbnail(&folder, "assets/fvtest/models/block/plain.json");
    let state = thumbnail(&folder, "assets/fvtest/blockstates/plain.json");
    assert!(near3(block.low, state.low.to_array()) && near3(block.high, state.high.to_array()), "{:?} {:?}", block.low, block.high);
    assert_ne!(block.gui, state.gui, "block models keep gui lighting");
}

#[test]
fn item_thumbnails_take_the_gui_display_context() {
    let folder = pack("mc-gui-context");
    model(&folder, "item/icon", json!({ "textures": { "all": "fvtest:block/stone" }, "elements": [cube([0, 0, 0], [1, 1, 1], "#all")] }));
    model(&folder, "block/stone", json!({ "parent": "fvtest:block/cube", "textures": { "all": "fvtest:block/stone" } }));
    let icon = json!({ "type": "minecraft:model", "model": "fvtest:item/icon" });
    let held = json!({ "type": "minecraft:model", "model": "fvtest:block/stone" });
    let special = json!({ "type": "minecraft:special", "model": { "type": "minecraft:trident" }, "base": "fvtest:item/icon" });
    folder.write("assets/fvtest/items/held.json", json!({ "model": { "type": "minecraft:select", "property": "minecraft:display_context", "cases": [{ "when": ["ground", "gui"], "model": icon }], "fallback": held } }).to_string());
    folder.write("assets/fvtest/items/special.json", json!({ "model": { "type": "minecraft:select", "property": "minecraft:display_context", "cases": [{ "when": "gui", "model": icon }], "fallback": special } }).to_string());
    let viewer = folder.open("assets/fvtest/items/held.json");
    assert!(near3(viewer.high - viewer.low, [1.0; 3]), "the viewer shows the held model");
    let shown = thumbnail(&folder, "assets/fvtest/items/held.json");
    assert!(near3(shown.low, [-1.0, -1.0, -1.0]) && near3(shown.high, [-0.875, -0.875, -0.875]), "{:?} {:?}", shown.low, shown.high);
    let viewer = folder.open("assets/fvtest/items/special.json");
    assert_eq!(viewer.problems, ["The \"minecraft:trident\" special item model cannot be shown yet"]);
    assert_eq!(viewer.triangles, 12, "the viewer falls back to the gui model when the held one is special");
    let shown = thumbnail(&folder, "assets/fvtest/items/special.json");
    assert_eq!(shown.triangles, 12);
    assert!(shown.problems.len() <= 1, "{:?}", shown.problems);
}

#[test]
fn crossed_planes_turn_so_neither_is_edge_on() {
    let folder = pack("mc-gui-cross");
    model(&folder, "block/cross", json!({ "textures": { "all": "fvtest:block/stone" }, "elements": [plane([0.8, 0.0, 8.0], [15.2, 16.0, 8.0], 45.0), plane([8.0, 0.0, 0.8], [8.0, 16.0, 15.2], 45.0)] }));
    folder.write("assets/fvtest/blockstates/cross.json", json!({ "variants": { "": { "model": "fvtest:block/cross" } } }).to_string());
    let scene = thumbnail(&folder, "assets/fvtest/blockstates/cross.json");
    let turned = Mat3::from_rotation_x(30f32.to_radians()) * Mat3::from_rotation_y(90f32.to_radians());
    for vertex in points(&scene) {
        let normal = Vec3::from(vertex.normal);
        let facing = (turned * normal).z.abs();
        assert!(facing > 0.5, "with [30, 90, 0] both planes face the camera at 45 degrees: {normal} {facing}");
    }
}

#[test]
fn shade_overrides_light_faces_from_a_fixed_direction() {
    let folder = pack("mc-gui-shade");
    let face = json!({ "texture": "#all" });
    model(&folder, "block/flat", json!({ "textures": { "all": "fvtest:block/stone" }, "elements": [
        { "from": [0, 0, 0], "to": [16, 16, 16], "shade": false, "faces": { "north": face } },
        { "from": [0, 0, 0], "to": [16, 16, 16], "shade_direction_override": "east", "faces": { "south": face } }
    ] }));
    folder.write("assets/fvtest/items/flat.json", json!({ "model": { "type": "minecraft:model", "model": "fvtest:block/flat" } }).to_string());
    let normals: Vec<Vec3> = points(&thumbnail(&folder, "assets/fvtest/models/block/flat.json")).iter().map(|vertex| Vec3::from(vertex.normal)).collect();
    assert!(normals.iter().any(|normal| near3(*normal, Vec3::Y)) && normals.iter().any(|normal| near3(*normal, Vec3::X)), "{normals:?}");
    let item: Vec<Vec3> = points(&thumbnail(&folder, "assets/fvtest/items/flat.json")).iter().map(|vertex| Vec3::from(vertex.normal)).collect();
    assert!(item.iter().all(|normal| near3(*normal, Vec3::Z) || near3(*normal, Vec3::NEG_Z)), "item definitions ignore shade overrides: {item:?}");
}

#[test]
fn thumbnails_tint_blocks_with_their_out_of_world_colours() {
    let folder = pack("mc-hand-tint");
    let mut colormap = vec![0u8; 256 * 256 * 4];
    for (x, y, color) in [(127, 127, [10, 200, 20, 255]), (51, 173, [200, 100, 50, 255])] {
        for at in (y - 3..=y + 3).flat_map(|row| (x - 3..=x + 3).map(move |column| (row * 256 + column) * 4)) {
            colormap[at..at + 4].copy_from_slice(&color);
        }
    }
    folder.write("assets/minecraft/textures/colormap/grass.png", common::png(256, 256, &colormap));
    let face = json!({ "texture": "#all", "tintindex": 0 });
    let tinted = json!({ "textures": { "all": "fvtest:block/stone" }, "elements": [{ "from": [0, 0, 0], "to": [16, 16, 16], "faces": { "up": face } }] });
    for name in ["grass_block", "oak_leaves", "lily_pad", "sugar_cane"] {
        model(&folder, &format!("block/{name}"), tinted.clone());
    }
    let tint = |scene: &Scene| scene.materials[scene.batches[0].material].base;
    let rgb = |hex: [u8; 3]| [linear(hex[0] as f32 / 255.0), linear(hex[1] as f32 / 255.0), linear(hex[2] as f32 / 255.0), 1.0];
    let close = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| near(*a, b));
    for (name, viewer, shown) in [
        ("grass_block", Some([200, 100, 50]), [10, 200, 20]),
        ("oak_leaves", None, [0x48, 0xB5, 0x18]),
        ("lily_pad", Some([0x20, 0x80, 0x30]), [0x71, 0xC3, 0x5C]),
        ("sugar_cane", Some([200, 100, 50]), [255, 255, 255]),
    ] {
        let path = format!("assets/fvtest/models/block/{name}.json");
        assert!(viewer.is_none_or(|viewer| close(tint(&folder.open(&path)), rgb(viewer))), "{name} in the viewer: {:?}", tint(&folder.open(&path)));
        assert!(close(tint(&thumbnail(&folder, &path)), rgb(shown)), "{name} thumbnail: {:?}", tint(&thumbnail(&folder, &path)));
    }
}
