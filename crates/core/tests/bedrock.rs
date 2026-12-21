mod common;

use common::{Folder, near, near3};
use focusviewer::scene::{BASE, Scene};
use serde_json::{Value, json};

fn base_image(scene: &Scene) -> Option<&focusviewer::image::Pixels> {
    let slot = scene.materials.iter().find_map(|material| material.textures[BASE])?;
    scene.images[scene.textures[slot.texture].image].as_ref()
}

fn size(scene: &Scene) -> glam::Vec3 {
    scene.high - scene.low
}

fn modern(name: &str, bones: Value) -> Value {
    json!({ "format_version": "1.12.0", "minecraft:geometry": [{ "description": { "identifier": format!("geometry.{name}"), "texture_width": 64, "texture_height": 32 }, "bones": bones }] })
}

fn body() -> Value {
    json!([{ "name": "body", "pivot": [0, 0, 0], "cubes": [{ "origin": [-4, 0, -2], "size": [8, 12, 4], "uv": [16, 16] }] }])
}

fn entity(geometry: &str, textures: Value) -> Value {
    json!({ "format_version": "1.10.0", "minecraft:client_entity": { "description": { "identifier": "fv:thing", "geometry": { "default": format!("geometry.{geometry}") }, "textures": textures } } })
}

#[test]
fn geometry_takes_its_texture_from_the_client_entity_file() {
    let folder = Folder::new("bedrock-linked");
    folder.write("pack/models/entity/fvthing.geo.json", modern("fvthing", body()).to_string());
    folder.write("pack/entity/fvthing.entity.json", entity("fvthing", json!({ "default": "textures/entity/fvthing/skin" })).to_string());
    folder.write("pack/textures/entity/fvthing/skin.png", common::solid_png(64, 32, [40, 120, 200, 255]));
    let scene = folder.open("pack/models/entity/fvthing.geo.json");
    assert_eq!(scene.triangles, 12);
    assert!(scene.problems.is_empty(), "{:?}", scene.problems);
    assert!(near3(size(&scene), [0.5, 0.75, 0.25]), "{:?}", size(&scene));
    assert_eq!(&base_image(&scene).unwrap().rgba[..4], &[40, 120, 200, 255]);
    assert!(scene.files.iter().any(|file| file.ends_with("fvthing.entity.json")));
    assert!(scene.files.iter().any(|file| file.ends_with("skin.png")));
}

#[test]
fn the_first_listed_texture_wins_without_a_default() {
    let folder = Folder::new("bedrock-order");
    folder.write("pack/models/entity/fvorder.geo.json", modern("fvorder", body()).to_string());
    let textures = r#"{ "zeta": "textures/entity/zeta", "alpha": "textures/entity/alpha" }"#;
    let text = entity("fvorder", json!("TEXTURES")).to_string().replace(r#""TEXTURES""#, textures);
    folder.write("pack/entity/fvorder.entity.json", format!("// comments are allowed\n{text}"));
    folder.write("pack/textures/entity/zeta.tga", common::solid_tga(64, 32, [1, 2, 3, 255]));
    folder.write("pack/textures/entity/alpha.png", common::solid_png(64, 32, [4, 5, 6, 255]));
    let scene = folder.open("pack/models/entity/fvorder.geo.json");
    assert!(scene.problems.is_empty(), "{:?}", scene.problems);
    assert_eq!(&base_image(&scene).unwrap().rgba[..3], &[1, 2, 3]);
}

#[test]
fn entity_textures_fall_back_to_the_geometry_name() {
    let folder = Folder::new("bedrock-fallback");
    folder.write("pack/models/entity/fvmob.geo.json", modern("fvmob.v2", body()).to_string());
    folder.write("pack/textures/entity/fvmob.png", common::solid_png(64, 32, [7, 8, 9, 255]));
    let scene = folder.open("pack/models/entity/fvmob.geo.json");
    assert!(scene.problems.is_empty(), "{:?}", scene.problems);
    assert_eq!(&base_image(&scene).unwrap().rgba[..3], &[7, 8, 9]);
}

#[test]
fn several_geometries_sit_in_a_row_in_file_order() {
    let folder = Folder::new("bedrock-row");
    let wide = json!([{ "name": "body", "cubes": [{ "origin": [0, 0, 0], "size": [16, 4, 4], "uv": [0, 0] }] }]);
    let tall = json!([{ "name": "body", "cubes": [{ "origin": [0, 0, 0], "size": [4, 16, 4], "uv": [0, 0] }] }]);
    let file = json!({ "format_version": "1.12.0", "minecraft:geometry": [
        { "description": { "identifier": "geometry.wide" }, "bones": wide },
        { "description": { "identifier": "geometry.tall" }, "bones": tall },
    ] });
    folder.write("loose/fvrow.geo.json", file.to_string());
    let scene = folder.open("loose/fvrow.geo.json");
    assert_eq!(scene.triangles, 24);
    assert!(near(size(&scene).x, (16.0 + 4.0 + 8.0) / 16.0), "{:?}", size(&scene));
    assert!(scene.problems.iter().any(|problem| problem == "No textures were found for \"geometry.wide\", \"geometry.tall\""), "{:?}", scene.problems);
}

#[test]
fn legacy_geometries_inherit_their_parents_bones() {
    let folder = Folder::new("bedrock-legacy");
    let file = json!({
        "format_version": "1.8.0",
        "geometry.base": { "texturewidth": 64, "textureheight": 32, "bones": [
            { "name": "body", "cubes": [{ "origin": [0, 0, 0], "size": [4, 4, 4], "uv": [0, 0] }] },
            { "name": "hat", "cubes": [{ "origin": [0, 4, 0], "size": [4, 4, 4], "uv": [0, 0] }] },
        ] },
        "geometry.child:geometry.base": { "bones": [
            { "name": "hat", "neverRender": true },
            { "name": "tail", "cubes": [{ "origin": [0, 0, 4], "size": [1, 1, 6], "uv": [0, 0] }] },
        ] },
    });
    folder.write("loose/fvlegacy.json", file.to_string());
    let scene = folder.open("loose/fvlegacy.json");
    assert_eq!(scene.triangles, 12 * 2 + 12 * 2, "base has body and hat, child has body and tail but hides the hat");
}

#[test]
fn bind_pose_turns_only_the_bones_own_cubes() {
    let folder = Folder::new("bedrock-bind");
    let file = json!({ "format_version": "1.8.0", "geometry.fvbind": { "bones": [
        { "name": "body", "pivot": [0, 2, 0], "bind_pose_rotation": [90, 0, 0], "cubes": [{ "origin": [-1, 2, -1], "size": [2, 10, 2], "uv": [0, 0] }] },
        { "name": "leg", "parent": "body", "pivot": [0, 2, 0], "cubes": [{ "origin": [-1, 0, -1], "size": [2, 2, 2], "uv": [0, 0] }] },
    ] } });
    folder.write("loose/fvbind.json", file.to_string());
    let scene = folder.open("loose/fvbind.json");
    assert!(near(scene.low.y, 0.0), "the leg stays on the ground: {:?}", scene.low);
    assert!(near(size(&scene).y, 3.0 / 16.0), "the body lies flat: {:?}", size(&scene));
    assert!(near(size(&scene).z, 11.0 / 16.0), "{:?}", size(&scene));
}

#[test]
fn per_face_uvs_skip_faces_without_one() {
    let folder = Folder::new("bedrock-faces");
    let bones = json!([{ "name": "body", "cubes": [{ "origin": [0, 0, 0], "size": [4, 4, 4], "uv": { "north": { "uv": [0, 0], "uv_size": [4, 4] }, "up": { "uv": [4, 0], "uv_size": [4, 4] } } }] }]);
    folder.write("loose/fvfaces.geo.json", modern("fvfaces", bones).to_string());
    let scene = folder.open("loose/fvfaces.geo.json");
    assert_eq!(scene.triangles, 4);
}

#[test]
fn a_texture_beside_a_loose_file_is_used() {
    let folder = Folder::new("bedrock-loose");
    folder.write("loose/fvloose.geo.json", modern("something_else", body()).to_string());
    folder.write("loose/fvloose.png", common::solid_png(64, 32, [10, 11, 12, 255]));
    let scene = folder.open("loose/fvloose.geo.json");
    assert!(scene.problems.is_empty(), "{:?}", scene.problems);
    assert_eq!(&base_image(&scene).unwrap().rgba[..3], &[10, 11, 12]);
}

#[test]
fn bedrock_json_is_a_model_and_other_json_is_not() {
    assert!(focusviewer::formats::model_json(modern("fvdetect", body()).to_string().as_bytes()));
    assert!(focusviewer::formats::model_json(json!({ "format_version": "1.8.0", "geometry.old": { "bones": [] } }).to_string().as_bytes()));
    assert!(!focusviewer::formats::model_json(br#"{ "format_version": "1.10.0", "minecraft:client_entity": {} }"#));
}
