mod common;

use common::{Folder, near, near3};
use focusviewer::scene::{BASE, Scene};
use serde_json::{Value, json};

fn folder(name: &str) -> Folder {
    let folder = Folder::new(name);
    folder.write("assets/minecraft/optifine/cem/fvskin.png", common::solid_png(64, 32, [40, 120, 200, 255]));
    folder
}

fn write(folder: &Folder, name: &str, value: Value) -> String {
    let path = format!("assets/minecraft/optifine/cem/{name}");
    folder.write(&path, value.to_string());
    path
}

fn body(boxes: Value) -> Value {
    json!({ "part": "body", "id": "body", "invertAxis": "xy", "translate": [0, -24, 0], "boxes": boxes })
}

fn base_image(scene: &Scene) -> Option<&focusviewer::image::Pixels> {
    let slot = scene.materials.iter().find_map(|material| material.textures[BASE])?;
    scene.images[scene.textures[slot.texture].image].as_ref()
}

fn size(scene: &Scene) -> glam::Vec3 {
    scene.high - scene.low
}

#[test]
fn boxes_with_a_texture_beside_the_model() {
    let folder = folder("cem-boxes");
    let model = json!({ "textureSize": [64, 32], "texture": "fvskin.png", "models": [body(json!([{ "coordinates": [-4, 0, -2, 8, 12, 4], "textureOffset": [16, 16] }]))] });
    let path = write(&folder, "fvthing.jem", model);
    let scene = folder.open(&path);
    assert_eq!(scene.triangles, 12);
    assert!(scene.problems.is_empty(), "{:?}", scene.problems);
    assert!(near3(size(&scene), [0.5, 0.75, 0.25]), "{:?}", size(&scene));
    assert_eq!(&base_image(&scene).unwrap().rgba[..4], &[40, 120, 200, 255]);
    assert!(scene.files.iter().any(|file| file.ends_with("fvskin.png")));
}

#[test]
fn texture_paths_follow_optifine_rules() {
    let folder = folder("cem-paths");
    folder.write("assets/minecraft/optifine/cem/sub/inner.png", common::solid_png(64, 32, [1, 2, 3, 255]));
    folder.write("assets/minecraft/optifine/shared.png", common::solid_png(64, 32, [4, 5, 6, 255]));
    folder.write("assets/fvtest/textures/thing.png", common::solid_png(64, 32, [7, 8, 9, 255]));
    folder.write("assets/minecraft/textures/entity/fvpath.png", common::solid_png(64, 32, [10, 11, 12, 255]));
    let boxes = json!([{ "coordinates": [0, 0, 0, 1, 1, 1], "textureOffset": [0, 0] }]);
    for (texture, expected) in [("./sub/inner", [1, 2, 3]), ("~/shared.png", [4, 5, 6]), ("fvtest:textures/thing", [7, 8, 9]), ("textures/entity/fvpath.png", [10, 11, 12]), ("fvskin", [40, 120, 200])] {
        let path = write(&folder, "fvpaths.jem", json!({ "texture": texture, "models": [body(boxes.clone())] }));
        let scene = folder.open(&path);
        assert!(scene.problems.is_empty(), "{texture}: {:?}", scene.problems);
        assert_eq!(&base_image(&scene).unwrap().rgba[..3], &expected, "{texture}");
    }
}

#[test]
fn missing_textures_fall_back_and_are_reported() {
    let folder = folder("cem-missing");
    let path = write(&folder, "fvlost.jem", json!({ "texture": "nothere.png", "models": [body(json!([{ "coordinates": [0, 0, 0, 1, 1, 1], "textureOffset": [0, 0] }]))] }));
    let scene = folder.open(&path);
    assert_eq!(scene.triangles, 12);
    assert!(scene.problems.iter().any(|problem| problem.starts_with("A texture is missing: ") && problem.ends_with("nothere.png\" could not be found, so the vanilla texture is shown")), "{:?}", scene.problems);
}

#[test]
fn per_face_uvs_skip_faces_without_one() {
    let folder = folder("cem-faces");
    let item = json!({ "coordinates": [0, 0, 0, 4, 4, 4], "uvNorth": [0, 0, 4, 4], "uvUp": [4, 0, 8, 4], "uvRight": [8, 0, 12, 4] });
    let path = write(&folder, "fvfaces.jem", json!({ "texture": "fvskin", "models": [body(json!([item]))] }));
    let scene = folder.open(&path);
    assert_eq!(scene.triangles, 6, "only the three faces with a uv are drawn");
}

#[test]
fn submodels_part_files_and_base_ids() {
    let folder = folder("cem-parts");
    write(&folder, "fvarm.jpm", json!({ "boxes": [{ "coordinates": [0, 0, 0, 2, 2, 2], "textureOffset": [0, 0] }] }));
    let models = json!([
        body(json!([{ "coordinates": [0, 0, 0, 1, 1, 1], "textureOffset": [0, 0] }])),
        { "part": "arm", "id": "arm", "invertAxis": "xy", "translate": [0, -24, 0], "model": "fvarm" },
        { "part": "copy", "baseId": "arm", "translate": [0, -24, 0] },
        { "part": "nested", "invertAxis": "xy", "translate": [0, -24, 0], "submodels": [{ "id": "inner", "translate": [10, 0, 0], "boxes": [{ "coordinates": [0, 0, 0, 1, 1, 1], "textureOffset": [0, 0] }], "submodel": { "boxes": [{ "coordinates": [0, 0, 0, 1, 1, 1], "textureOffset": [0, 0] }] } }] },
        { "part": "gone", "model": "fvnothing" },
        { "part": "flat", "sprites": [{ "pos": [0, 0, 0], "size": [1, 1, 1] }] }
    ]);
    let path = write(&folder, "fvparts.jem", json!({ "texture": "fvskin", "models": models }));
    let scene = folder.open(&path);
    assert_eq!(scene.triangles, 12 * 5, "the body, the arm, its copy and two nested boxes");
    assert!(scene.problems.contains(&"A part model is missing: \"fvnothing\" could not be read".to_string()), "{:?}", scene.problems);
    assert!(scene.problems.contains(&"Sprite parts of OptiFine models cannot be shown yet".to_string()));
    assert!(size(&scene).x > 10.0 / 16.0, "submodels are offset by their translation: {:?}", size(&scene));
    let part = folder.open("assets/minecraft/optifine/cem/fvarm.jpm");
    assert_eq!(part.triangles, 12);
    assert!(near3(size(&part), [0.125; 3]));
}

#[test]
fn broken_optifine_models_fail() {
    let folder = folder("cem-broken");
    let path = write(&folder, "fvnomodels.jem", json!({ "texture": "fvskin" }));
    assert!(folder.fail(&path).contains("no models list"));
    let looped = json!({ "texture": "fvskin", "models": [{ "id": "a", "baseId": "b" }, { "id": "b", "baseId": "a" }] });
    let path = write(&folder, "fvloop.jem", looped);
    assert!(folder.fail(&path).contains("base ids loop"));
    folder.write("assets/minecraft/optifine/cem/fvcut.jem", "{ \"models\": [");
    assert!(folder.fail("assets/minecraft/optifine/cem/fvcut.jem").contains("not valid JSON"));
    let deep = (0..70).fold(json!({ "boxes": [] }), |inner, _| json!({ "submodels": [inner] }));
    let path = write(&folder, "fvdeep.jem", json!({ "texture": "fvskin", "models": [deep] }));
    let error = folder.fail(&path);
    assert!(error.contains("nested too deeply") || error.contains("JSON"), "{error}");
}

#[test]
fn creeper_fixture() {
    let scene = common::fixture("pack/assets/minecraft/optifine/cem/creeper.jem");
    assert!(scene.problems.is_empty(), "{:?}", scene.problems);
    assert!(scene.triangles > 0 && scene.triangles.is_multiple_of(12));
    assert!(base_image(&scene).is_some());
    let head = common::fixture("pack/assets/minecraft/optifine/cem/head.jpm");
    assert_eq!(head.triangles, 12);
    assert!(near(size(&head).x, 0.5));
}
