mod common;

use common::{Folder, near3, points, positions};
use focusviewer::gltf::GuiLight;
use focusviewer::scene::{Alpha, BASE, Scene};
use glam::{Vec2, Vec3};
use serde_json::{Value, json};

const LIBRARY: &str = "newmtl paint\nKd 1 1 1\nmap_Kd #side\n";
const POINTS: &str = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 0.25\nvt 0 0.25\nvn 0 0 1\n";
const FACE: &str = "usemtl paint\nf 1/1/1 2/2/1 3/3/1 4/4/1\n";

fn pack(name: &str) -> Folder {
    let folder = Folder::new(name);
    folder.write("assets/fvtest/textures/block/stone.png", common::solid_png(16, 16, [90, 90, 90, 255]));
    folder.write("assets/fvtest/textures/block/glass.png", common::solid_png(16, 16, [90, 90, 90, 120]));
    folder.write("assets/fvtest/models/obj/plate.mtl", LIBRARY);
    folder.write("assets/fvtest/models/obj/plate.obj", format!("mtllib plate.mtl\n{POINTS}{FACE}"));
    folder
}

fn open(folder: &Folder, extra: Value) -> Scene {
    folder.open(&write(folder, extra))
}

fn thumbnail(folder: &Folder, extra: Value) -> Scene {
    let name = write(folder, extra);
    Scene::open_thumbnail(&folder.path(&name), 256).unwrap()
}

fn write(folder: &Folder, extra: Value) -> String {
    let mut model = json!({ "loader": "neoforge:obj", "model": "fvtest:models/obj/plate.obj", "textures": { "side": "fvtest:block/stone" } });
    for (key, value) in extra.as_object().unwrap() {
        model[key] = value.clone();
    }
    model.as_object_mut().unwrap().retain(|_, value| !value.is_null());
    let name = "assets/fvtest/models/block/plate.json";
    folder.write(name, model.to_string());
    name.to_string()
}

fn plate(folder: &Folder, obj: &str) {
    folder.write("assets/fvtest/models/obj/plate.obj", format!("mtllib plate.mtl\n{obj}"));
}

fn uv_at(scene: &Scene, position: Vec3) -> Vec2 {
    Vec2::from(points(scene).iter().find(|vertex| near3(Vec3::from(vertex.position), position)).unwrap().uv0)
}

fn texel(scene: &Scene) -> [u8; 4] {
    let slot = scene.materials[scene.batches[0].material].textures[BASE].unwrap();
    scene.images[scene.textures[slot.texture].image].as_ref().unwrap().rgba[..4].try_into().unwrap()
}

#[test]
fn every_obj_loader_opens_in_block_space() {
    let folder = pack("obj-loaders");
    for loader in [json!("forge:obj"), json!("neoforge:obj"), json!("porting_lib:obj"), json!({ "id": "neoforge:obj", "optional": true })] {
        let scene = open(&folder, json!({ "loader": loader }));
        assert_eq!(scene.triangles, 2, "{loader}");
        assert!(near3(scene.low, [-0.5, -0.5, 0.5]) && near3(scene.high, [0.5, 0.5, 0.5]), "{loader}: {:?} {:?}", scene.low, scene.high);
        assert!(points(&scene).iter().all(|vertex| near3(Vec3::from(vertex.normal), Vec3::NEG_Z)), "{loader}");
        assert!(scene.problems.is_empty(), "{loader}: {:?}", scene.problems);
        assert_eq!(texel(&scene), [90, 90, 90, 255], "{loader}");
    }
    assert_eq!(open(&folder, json!({ "loader": null, "porting_lib:loader": "porting_lib:obj" })).triangles, 2);
    assert_eq!(open(&folder, json!({ "textures": null })).triangles, 2, "a loader is enough to know a model");
}

#[test]
fn textures_flip_when_asked_and_by_default_for_porting_lib() {
    let folder = pack("obj-flip");
    let top = Vec3::new(0.5, 0.5, 0.5);
    for (extra, expected) in [
        (json!({}), 0.25),
        (json!({ "flip_v": true }), 0.75),
        (json!({ "flip-v": true }), 0.75),
        (json!({ "loader": "forge:obj", "flip-v": false }), 0.25),
        (json!({ "loader": "porting_lib:obj" }), 0.75),
        (json!({ "loader": "porting_lib:obj", "flipV": false }), 0.25),
    ] {
        let uv = uv_at(&open(&folder, extra.clone()), top);
        assert!((uv.y - expected).abs() < 1e-5, "{extra}: {uv}");
    }
}

#[test]
fn material_libraries_give_textures_colours_and_tints() {
    let folder = pack("obj-materials");
    for texture in ["#side", "fvtest:block/stone", "C:\\work\\assets\\fvtest\\textures\\block\\stone.png"] {
        folder.write("assets/fvtest/models/obj/plate.mtl", format!("newmtl paint\nmap_Kd {texture}\n"));
        assert_eq!(texel(&open(&folder, json!({}))), [90, 90, 90, 255], "{texture}");
    }
    folder.write("assets/fvtest/models/obj/plate.mtl", "newmtl paint\nKd 1 0 0\nmap_Kd #side\n");
    let scene = open(&folder, json!({}));
    let [red, green, blue, _] = scene.materials[scene.batches[0].material].base;
    assert_eq!([red, green, blue], [1.0, 0.0, 0.0]);

    for file in ["other.mtl", "obj/glass.mtl"] {
        folder.write(&format!("assets/fvtest/models/{file}"), "newmtl paint\nmap_Kd fvtest:block/glass\n");
    }
    for library in ["fvtest:models/other.mtl", "glass.mtl"] {
        for key in ["mtl_override", "materialLibraryOverride"] {
            assert_eq!(texel(&open(&folder, json!({ key: library }))), [90, 90, 90, 120], "{key} {library}");
        }
    }

    folder.write("assets/fvtest/models/obj/leaves.mtl", "newmtl paint\nmap_Kd fvtest:block/stone\nneoforge_TintIndex 0\n");
    folder.write("assets/minecraft/models/block/oak_leaves.json", json!({ "loader": "neoforge:obj", "model": "fvtest:models/obj/plate.obj", "mtl_override": "leaves.mtl" }).to_string());
    let scene = folder.open("assets/minecraft/models/block/oak_leaves.json");
    let [red, green, blue, _] = scene.materials[scene.batches[0].material].base;
    assert!(green > red && green > blue, "leaves are green: {red} {green} {blue}");
}

#[test]
fn each_face_is_as_see_through_as_its_part_of_the_texture() {
    let folder = pack("obj-alpha");
    let pixels: Vec<u8> = (0..16 * 16).flat_map(|at| [90, 90, 90, if at / 16 < 8 { 255 } else { 120 }]).collect();
    folder.write("assets/fvtest/textures/block/stone.png", common::png(16, 16, &pixels));
    let alpha = |scene: Scene| scene.materials[scene.batches[0].material].alpha;
    assert_eq!(alpha(open(&folder, json!({}))), Alpha::Opaque);
    assert_eq!(alpha(open(&folder, json!({ "flip_v": true }))), Alpha::Blend);
}

#[test]
fn unshaded_and_glowing_faces_are_lit_from_above() {
    let folder = pack("obj-shade");
    let lit = |extra: Value| Vec3::from(points(&thumbnail(&folder, extra))[0].normal);
    assert!(!near3(lit(json!({})), Vec3::Y));
    assert!(near3(lit(json!({ "shade_quads": false })), Vec3::Y));
    assert!(near3(lit(json!({ "diffuseLighting": false })), Vec3::Y));
    folder.write("assets/fvtest/models/obj/plate.mtl", format!("{LIBRARY}Ka 1 1 1\n"));
    assert!(near3(lit(json!({})), Vec3::Y));
    assert!(!near3(lit(json!({ "emissive_ambient": false })), Vec3::Y));
    assert!(!near3(lit(json!({ "ambientToFullbright": false })), Vec3::Y));
}

#[test]
fn children_inherit_the_obj_and_can_hide_parts_of_it() {
    let folder = pack("obj-children");
    let second = FACE.replace("usemtl paint\n", "");
    plate(&folder, &format!("{POINTS}o body\n{FACE}g lid\n{second}o arm\n{second}"));
    write(&folder, json!({ "visibility": { "arm": false } }));
    let child = |extra: Value| {
        let mut model = json!({ "parent": "fvtest:block/plate", "textures": { "side": "fvtest:block/glass" } });
        model["visibility"] = extra;
        folder.write("assets/fvtest/models/block/child.json", model.to_string());
        let scene = folder.open("assets/fvtest/models/block/child.json");
        assert_eq!(texel(&scene), [90, 90, 90, 120]);
        scene.triangles
    };
    assert_eq!(child(json!({})), 4);
    assert_eq!(child(json!({ "arm": true })), 6);
    assert_eq!(child(json!({ "body/lid": false })), 2);
    assert_eq!(child(json!({ "body": false, "arm": true })), 2);
}

#[test]
fn transforms_move_the_model_about_their_origin() {
    let folder = pack("obj-transform");
    let spans = |transform: Value| {
        let scene = open(&folder, json!({ "transform": transform }));
        (scene.low, scene.high)
    };
    let check = |transform: Value, low: [f32; 3], high: [f32; 3]| {
        let (found_low, found_high) = spans(transform.clone());
        assert!(near3(found_low, low) && near3(found_high, high), "{transform}: {found_low} {found_high}");
    };
    check(json!({ "translation": [0, 1, 0] }), [-0.5, 0.5, 0.5], [0.5, 1.5, 0.5]);
    check(json!({ "scale": 0.5, "origin": "corner" }), [0.0, -0.5, 0.5], [0.5, 0.0, 0.5]);
    check(json!({ "scale": [0.5, 0.5, 0.5], "origin": "center" }), [-0.25, -0.25, 0.25], [0.25, 0.25, 0.25]);
    check(json!({ "scale": 0.5 }), [-0.5, 0.0, 0.0], [0.0, 0.5, 0.0]);
    for rotation in [json!([0, 180, 0]), json!({ "y": 180 }), json!([{ "y": 90 }, { "y": 90 }]), json!([0, 1, 0, 0])] {
        check(json!({ "rotation": rotation, "origin": "center" }), [-0.5, -0.5, -0.5], [0.5, 0.5, -0.5]);
    }
    check(json!([[1, 0, 0, 0], [0, 1, 0, 2], [0, 0, 1, 0]]), [-0.5, 1.5, 0.5], [0.5, 2.5, 0.5]);
}

#[test]
fn blockstates_turn_obj_models() {
    let folder = pack("obj-blockstate");
    write(&folder, json!({}));
    folder.write("assets/fvtest/blockstates/plate.json", json!({ "variants": { "": { "model": "fvtest:block/plate", "y": 180 } } }).to_string());
    let scene = folder.open("assets/fvtest/blockstates/plate.json");
    assert!(positions(&scene).iter().all(|position| (position.z + 0.5).abs() < 1e-5), "{:?}", positions(&scene));
}

#[test]
fn obj_faces_follow_the_rules_of_the_loaders() {
    let folder = pack("obj-faces");
    let triangles = |obj: &str| {
        plate(&folder, obj);
        open(&folder, json!({}))
    };
    let relative = triangles(&format!("{POINTS}usemtl paint\nf -4/-4/-1 -3/-3/-1 \\\n-2/-2/-1 -1/-1/-1\n"));
    assert_eq!(relative.triangles, 2, "negative numbers count back and lines continue");
    let bare = triangles(&format!("{POINTS}usemtl paint\nf 1 2 3\n"));
    assert!(near3(Vec3::from(points(&bare)[0].normal), Vec3::NEG_Z), "faces without normals are flat");
    let wide = triangles(&format!("{POINTS}v 0 0.5 0\nusemtl paint\nf 1 2 3 4 5\n"));
    assert_eq!(wide.triangles, 2, "only four corners are used");
    let unpainted = triangles(&format!("{POINTS}f 1 2 3\n{FACE}"));
    assert_eq!(unpainted.triangles, 2);
    assert_eq!(unpainted.problems, ["Some faces of \"fvtest:models/obj/plate.obj\" have no material, so they are not shown"]);
}

#[test]
fn missing_and_broken_files_are_reported() {
    let folder = pack("obj-missing");
    let fail = |extra: Value| folder.fail(&write(&folder, extra));
    assert_eq!(fail(json!({ "model": "other:models/obj/plate.obj" })), "An OBJ model is missing: \"other:models/obj/plate.obj\" could not be found");
    let scene = open(&folder, json!({ "mtl_override": "gone.mtl" }));
    assert_eq!(scene.problems, ["A material library is missing: \"gone.mtl\" could not be found", "A material is missing: \"paint\" could not be found"]);
    plate(&folder, &format!("{POINTS}usemtl paint\nf 1 2 9\n"));
    assert_eq!(fail(json!({})), "The OBJ model \"fvtest:models/obj/plate.obj\" cannot be read: a face uses point 9, which does not exist");
}

#[test]
fn base_models_of_the_loaders_are_known() {
    let folder = pack("obj-base");
    for (parent, light) in [("forge:item/default", GuiLight::Front), ("neoforge:item/default-tool", GuiLight::Front), ("neoforge:block/default", GuiLight::Side)] {
        assert!(open(&folder, json!({ "parent": parent })).problems.iter().all(|problem| !problem.contains(parent)), "{parent}");
        assert_eq!(thumbnail(&folder, json!({ "parent": parent, "display": { "gui": {} } })).gui, Some(light), "{parent}");
    }
}

fn save(folder: &Folder, name: &str, model: Value) -> String {
    let name = format!("assets/fvtest/models/{name}.json");
    folder.write(&name, model.to_string());
    name
}

fn slab(texture: &str) -> Value {
    json!({ "textures": { "all": texture }, "elements": [{ "from": [0, 0, 0], "to": [16, 8, 16], "faces": { "north": { "texture": "#all" } } }] })
}

#[test]
fn separate_transforms_show_their_base_and_a_different_model_in_the_inventory() {
    let folder = pack("loader-separate");
    let base = json!({ "loader": "neoforge:obj", "model": "fvtest:models/obj/plate.obj", "textures": { "side": "fvtest:block/stone" }, "display": { "gui": { "scale": [0.5, 0.5, 0.5] } } });
    let flat = json!({ "parent": "item/generated", "textures": { "layer0": "fvtest:block/glass" } });
    let width = |scene: &Scene| scene.high.x - scene.low.x;
    for loader in ["neoforge:separate_transforms", "forge:separate_transforms", "forge:separate-perspective", "porting_lib:separate_transforms"] {
        let name = save(&folder, "item/both", json!({ "gui_light": "front", "loader": loader, "base": base, "perspectives": { "gui": flat, "head": slab("fvtest:block/gone") } }));
        let scene = folder.open(&name);
        assert_eq!((scene.triangles, texel(&scene)), (2, [90, 90, 90, 255]), "{loader}");
        assert!(scene.problems.is_empty(), "{:?}", scene.problems);
        let slot = Scene::open_thumbnail(&folder.path(&name), 256).unwrap();
        assert_eq!((texel(&slot), slot.gui), ([90, 90, 90, 120], Some(GuiLight::Front)), "{loader}");
        assert!((width(&slot) - 2.0).abs() < 1e-3, "the inventory model uses its own display: {}", width(&slot));
    }
    folder.write("assets/fvtest/blockstates/both.json", json!({ "variants": { "": { "model": "fvtest:item/both" } } }).to_string());
    assert_eq!(texel(&Scene::open_thumbnail(&folder.path("assets/fvtest/blockstates/both.json"), 256).unwrap()), [90, 90, 90, 255], "placed blocks use the base");
    let name = save(&folder, "item/base", json!({ "loader": "neoforge:separate_transforms", "base": base, "perspectives": {} }));
    let slot = Scene::open_thumbnail(&folder.path(&name), 256).unwrap();
    assert!((width(&slot) - 1.0).abs() < 1e-3, "without an inventory model the base is shown with its display: {}", width(&slot));
}

#[test]
fn composites_draw_their_visible_children_together() {
    let folder = pack("loader-composite");
    write(&folder, json!({}));
    save(&folder, "block/slab", slab("fvtest:block/glass"));
    let children = json!({ "plate": { "parent": "fvtest:block/plate" }, "slab": "fvtest:block/slab", "inner": { "loader": "forge:composite", "children": { "deep": { "parent": "fvtest:block/slab" } } } });
    let composite = |extra: Value| {
        let mut model = json!({ "loader": "neoforge:composite" });
        for (key, value) in extra.as_object().unwrap() {
            model[key] = value.clone();
        }
        folder.open(&save(&folder, "block/whole", model))
    };
    for key in ["children", "parts"] {
        let scene = composite(json!({ key: children }));
        assert_eq!(scene.triangles, 6, "{key}");
        assert!(scene.problems.is_empty(), "{:?}", scene.problems);
        assert_eq!(common::used_materials(&scene).len(), 2, "children keep their own textures");
    }
    assert_eq!(composite(json!({ "children": children, "visibility": { "plate": false } })).triangles, 4);
    let moved = composite(json!({ "children": children, "transform": { "translation": [0, 2, 0] } }));
    assert!(near3(moved.low, [-0.5, 1.5, 0.5]) && near3(moved.high, [0.5, 2.5, 0.5]), "{} {}", moved.low, moved.high);
}

#[test]
fn composites_that_contain_themselves_still_open() {
    let folder = pack("loader-loop");
    write(&folder, json!({}));
    let name = save(&folder, "block/loop", json!({ "loader": "forge:composite", "children": { "plate": "fvtest:block/plate", "a": "fvtest:block/loop", "b": { "parent": "fvtest:block/loop" } } }));
    let scene = folder.open(&name);
    assert!(scene.triangles >= 2);
    assert!(scene.problems.iter().all(|problem| problem == "A composite model contains itself, so part of it is not shown") && !scene.problems.is_empty());
}

#[test]
fn transforms_apply_to_models_without_a_loader() {
    let folder = pack("loader-transform");
    let mut model = slab("fvtest:block/stone");
    model["transform"] = json!({ "translation": [0, 1, 0] });
    let scene = folder.open(&save(&folder, "block/raised", model));
    assert!(near3(scene.low, [-0.5, 0.5, 0.5]) && near3(scene.high, [0.5, 1.0, 0.5]), "{} {}", scene.low, scene.high);
}
