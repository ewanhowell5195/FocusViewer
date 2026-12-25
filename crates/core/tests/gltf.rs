mod common;

use common::{Folder, base64, corners, fail, line_count, near, near3, parse, point_count, points};
use focusviewer::scene::{Alpha, BASE, EMISSIVE, Motion, NORMAL, Scene, Wrap};
use glam::{Mat4, Quat, Vec3};
use serde_json::{Value, json};

struct Gltf {
    doc: Value,
    bin: Vec<u8>,
}

impl Gltf {
    fn new() -> Self {
        Self { doc: json!({ "asset": { "version": "2.0" } }), bin: Vec::new() }
    }

    fn push(&mut self, key: &str, value: Value) -> usize {
        if !self.doc[key].is_array() {
            self.doc[key] = json!([]);
        }
        let list = self.doc[key].as_array_mut().unwrap();
        list.push(value);
        list.len() - 1
    }

    fn view(&mut self, bytes: &[u8], stride: Option<usize>) -> usize {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        let offset = self.bin.len();
        self.bin.extend(bytes);
        let mut view = json!({ "buffer": 0, "byteOffset": offset, "byteLength": bytes.len() });
        if let Some(stride) = stride {
            view["byteStride"] = stride.into();
        }
        self.push("bufferViews", view)
    }

    fn floats(&mut self, values: &[f32], shape: &str) -> usize {
        let bytes: Vec<u8> = values.iter().flat_map(|value| value.to_le_bytes()).collect();
        let view = self.view(&bytes, None);
        let width = match shape {
            "SCALAR" => 1,
            "VEC2" => 2,
            "VEC3" => 3,
            "VEC4" => 4,
            _ => 16,
        };
        self.push("accessors", json!({ "bufferView": view, "componentType": 5126, "count": values.len() / width, "type": shape }))
    }

    fn shorts(&mut self, values: &[u16]) -> usize {
        let bytes: Vec<u8> = values.iter().flat_map(|value| value.to_le_bytes()).collect();
        let view = self.view(&bytes, None);
        self.push("accessors", json!({ "bufferView": view, "componentType": 5123, "count": values.len(), "type": "SCALAR" }))
    }

    fn mesh(&mut self, primitive: Value) -> usize {
        self.push("meshes", json!({ "primitives": [primitive] }))
    }

    fn picture(&mut self) -> usize {
        let png = common::png(1, 1, &[9, 9, 9, 255]);
        let image = self.push("images", json!({ "uri": format!("data:image/png;base64,{}", base64(&png)) }));
        let texture = self.push("textures", json!({ "source": image }));
        self.push("materials", json!({ "pbrMetallicRoughness": { "baseColorTexture": { "index": texture } } }))
    }

    fn triangle(&mut self, material: Option<usize>) -> usize {
        let position = self.floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0], "VEC3");
        let mut primitive = json!({ "attributes": { "POSITION": position } });
        if let Some(material) = material {
            primitive["material"] = material.into();
        }
        self.mesh(primitive)
    }

    fn node(&mut self, node: Value) -> usize {
        self.push("nodes", node)
    }

    fn scene(&mut self, roots: &[usize]) {
        self.doc["scenes"] = json!([{ "nodes": roots }]);
        self.doc["scene"] = 0.into();
    }

    fn text(mut self) -> String {
        if !self.bin.is_empty() {
            self.doc["buffers"] = json!([{ "byteLength": self.bin.len(), "uri": format!("data:application/octet-stream;base64,{}", base64(&self.bin)) }]);
        }
        self.doc.to_string()
    }

    fn glb(mut self) -> Vec<u8> {
        self.doc["buffers"] = json!([{ "byteLength": self.bin.len() }]);
        let mut text = self.doc.to_string().into_bytes();
        while !text.len().is_multiple_of(4) {
            text.push(b' ');
        }
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        let mut out = b"glTF".to_vec();
        out.extend(2u32.to_le_bytes());
        out.extend(((12 + 8 + text.len() + 8 + self.bin.len()) as u32).to_le_bytes());
        out.extend((text.len() as u32).to_le_bytes());
        out.extend(b"JSON");
        out.extend(text);
        out.extend((self.bin.len() as u32).to_le_bytes());
        out.extend(b"BIN\0");
        out.extend(self.bin);
        out
    }
}

fn open(gltf: Gltf) -> Scene {
    parse(gltf.text(), "model.gltf")
}

fn moving(scene: &Scene) -> bool {
    scene.batches.iter().any(|batch| batch.motion != Motion::Still)
}

#[test]
fn node_transforms_are_baked_into_still_meshes() {
    let mut gltf = Gltf::new();
    let mesh = gltf.triangle(None);
    let child = gltf.node(json!({ "mesh": mesh, "scale": [2, 2, 2] }));
    let parent = gltf.node(json!({ "children": [child], "translation": [10, 0, 0] }));
    let matrix = Mat4::from_translation(Vec3::new(0.0, 0.0, -5.0)).to_cols_array();
    let other = gltf.node(json!({ "mesh": mesh, "matrix": matrix }));
    gltf.scene(&[parent, other]);
    let scene = open(gltf);
    assert_eq!(scene.triangles, 2);
    assert!(!moving(&scene));
    assert!(near3(scene.low, [0.0, 0.0, -5.0]) && near3(scene.high, [12.0, 2.0, 0.0]), "{:?} {:?}", scene.low, scene.high);
    assert!(scene.rig.clips.is_empty());
}

#[test]
fn rotations_turn_geometry_and_normals() {
    let mut gltf = Gltf::new();
    let position = gltf.floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0], "VEC3");
    let normal = gltf.floats(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0], "VEC3");
    let mesh = gltf.mesh(json!({ "attributes": { "POSITION": position, "NORMAL": normal } }));
    let turn = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2).to_array();
    let node = gltf.node(json!({ "mesh": mesh, "rotation": turn }));
    gltf.scene(&[node]);
    let scene = open(gltf);
    assert!(points(&scene).iter().all(|vertex| near3(vertex.normal, [1.0, 0.0, 0.0])));
    assert!(near3(scene.low, [0.0, 0.0, -1.0]) && near3(scene.high, [0.0, 1.0, 0.0]));
}

#[test]
fn mirrored_nodes_flip_their_winding() {
    let build = |scale: f32| {
        let mut gltf = Gltf::new();
        let mesh = gltf.triangle(None);
        let node = gltf.node(json!({ "mesh": mesh, "scale": [scale, 1, 1] }));
        gltf.scene(&[node]);
        open(gltf)
    };
    let (plain, mirrored) = (build(1.0), build(-1.0));
    let winding = |scene: &Scene| {
        let corners = corners(scene);
        let [a, b, c] = [0, 1, 2].map(|i| Vec3::from(corners[i].position));
        (b - a).cross(c - a).z
    };
    assert!(winding(&plain) > 0.0);
    assert!(winding(&mirrored) > 0.0, "mirroring keeps triangles facing their normal side");
    assert!(near3(mirrored.low, [-1.0, 0.0, 0.0]));
}

#[test]
fn scenes_pick_their_roots() {
    let mut gltf = Gltf::new();
    let mesh = gltf.triangle(None);
    let near_node = gltf.node(json!({ "mesh": mesh }));
    let far_node = gltf.node(json!({ "mesh": mesh, "translation": [100, 0, 0] }));
    gltf.doc["scenes"] = json!([{ "nodes": [near_node] }, { "nodes": [far_node] }]);
    gltf.doc["scene"] = 1.into();
    let scene = open(gltf);
    assert!(near(scene.low.x, 100.0));
    let mut gltf = Gltf::new();
    let mesh = gltf.triangle(None);
    let child = gltf.node(json!({ "mesh": mesh, "translation": [0, 0, 1] }));
    gltf.node(json!({ "children": [child], "translation": [5, 0, 0] }));
    let scene = open(gltf);
    assert_eq!(scene.triangles, 1, "without scenes every root is shown once");
    assert!(near3(scene.low, [5.0, 0.0, 1.0]));
}

#[test]
fn primitive_modes() {
    let count = |mode: u32, indices: usize| {
        let mut gltf = Gltf::new();
        let points: Vec<f32> = (0..indices).flat_map(|i| [i as f32, (i % 2) as f32, 0.0]).collect();
        let position = gltf.floats(&points, "VEC3");
        let mesh = gltf.mesh(json!({ "attributes": { "POSITION": position }, "mode": mode }));
        let node = gltf.node(json!({ "mesh": mesh }));
        gltf.scene(&[node]);
        let scene = open(gltf);
        (scene.triangles, line_count(&scene), point_count(&scene))
    };
    assert_eq!(count(0, 5), (0, 0, 5));
    assert_eq!(count(1, 5), (0, 2, 0));
    assert_eq!(count(2, 5), (0, 5, 0));
    assert_eq!(count(3, 5), (0, 4, 0));
    assert_eq!(count(4, 7), (2, 0, 0));
    assert_eq!(count(5, 6), (4, 0, 0));
    assert_eq!(count(6, 6), (4, 0, 0));
    let mut gltf = Gltf::new();
    let position = gltf.floats(&[0.0; 9], "VEC3");
    let mesh = gltf.mesh(json!({ "attributes": { "POSITION": position }, "mode": 9 }));
    let node = gltf.node(json!({ "mesh": mesh }));
    gltf.scene(&[node]);
    assert!(fail(gltf.text(), "bad.gltf").contains("unknown primitive mode"));
}

#[test]
fn accessors_handle_indices_strides_sparse_and_normalized_values() {
    let mut gltf = Gltf::new();
    let interleaved: Vec<u8> = [[0.0f32, 0.0, 0.0, 9.0], [1.0, 0.0, 0.0, 9.0], [0.0, 1.0, 0.0, 9.0], [1.0, 1.0, 0.0, 9.0]].iter().flatten().flat_map(|value| value.to_le_bytes()).collect();
    let view = gltf.view(&interleaved, Some(16));
    let position = gltf.push("accessors", json!({ "bufferView": view, "componentType": 5126, "count": 4, "type": "VEC3" }));
    let uv_view = gltf.view(&[0, 0, 255, 0, 0, 255, 255, 255], None);
    let uv = gltf.push("accessors", json!({ "bufferView": uv_view, "componentType": 5121, "normalized": true, "count": 4, "type": "VEC2" }));
    let index_view = gltf.view(&[0, 1, 2, 2, 1, 3], None);
    let indices = gltf.push("accessors", json!({ "bufferView": index_view, "componentType": 5121, "count": 6, "type": "SCALAR" }));
    let sparse_indices = gltf.view(&1u16.to_le_bytes(), None);
    let sparse_values = gltf.view(&[0.0f32, 0.0, 7.0].iter().flat_map(|value| value.to_le_bytes()).collect::<Vec<u8>>(), None);
    let shift = gltf.push("accessors", json!({ "componentType": 5126, "count": 4, "type": "VEC3", "sparse": { "count": 1, "indices": { "bufferView": sparse_indices, "componentType": 5123 }, "values": { "bufferView": sparse_values } } }));
    let material = gltf.picture();
    let mesh = gltf.mesh(json!({ "attributes": { "POSITION": position, "TEXCOORD_0": uv }, "indices": indices, "material": material, "targets": [{ "POSITION": shift }] }));
    let node = gltf.node(json!({ "mesh": mesh, "weights": [1.0] }));
    gltf.scene(&[node]);
    let scene = open(gltf);
    assert_eq!(scene.triangles, 2);
    assert!(near3(scene.high, [1.0, 1.0, 7.0]), "the sparse morph target is applied at rest: {:?}", scene.high);
    let uvs: Vec<[f32; 2]> = points(&scene).iter().map(|vertex| vertex.uv0).collect();
    assert!(uvs.contains(&[1.0, 1.0]) && uvs.contains(&[0.0, 0.0]));
}

#[test]
fn materials_carry_their_settings() {
    let mut gltf = Gltf::new();
    let materials = [
        json!({ "pbrMetallicRoughness": { "baseColorFactor": [1, 0, 0, 1], "metallicFactor": 0.25, "roughnessFactor": 0.75 }, "doubleSided": true }),
        json!({ "alphaMode": "MASK", "alphaCutoff": 0.3, "doubleSided": false }),
        json!({ "alphaMode": "BLEND", "pbrMetallicRoughness": { "baseColorFactor": [1, 1, 1, 0.5] } }),
        json!({ "emissiveFactor": [1, 0.5, 0], "extensions": { "KHR_materials_emissive_strength": { "emissiveStrength": 4 }, "KHR_materials_unlit": {} } }),
        json!({ "extensions": { "KHR_materials_transmission": { "transmissionFactor": 1 }, "KHR_materials_ior": { "ior": 2.0 }, "KHR_materials_clearcoat": { "clearcoatFactor": 0.5 } } }),
        json!({ "extensions": { "KHR_materials_pbrSpecularGlossiness": { "diffuseFactor": [0, 1, 0, 1], "specularFactor": [0.2, 0.2, 0.2], "glossinessFactor": 0.4 } } }),
        json!({ "alphaMode": "BLEND" }),
    ];
    let mut roots = Vec::new();
    for (index, material) in materials.into_iter().enumerate() {
        let material = gltf.push("materials", material);
        let mesh = gltf.triangle(Some(material));
        roots.push(gltf.node(json!({ "mesh": mesh, "translation": [index * 2, 0, 0] })));
    }
    gltf.scene(&roots);
    let scene = open(gltf);
    let m = &scene.materials;
    assert_eq!(m.len(), 8, "a default material is always added");
    assert_eq!((m[0].base, m[0].metallic, m[0].roughness, m[0].double_sided, m[0].sides_given), ([1.0, 0.0, 0.0, 1.0], 0.25, 0.75, true, true));
    assert_eq!((m[1].alpha, m[1].cutoff, m[1].double_sided, m[1].sides_given), (Alpha::Mask, 0.3, false, true));
    assert_eq!((m[2].alpha, m[2].base[3]), (Alpha::Blend, 0.5));
    assert!(!m[2].sides_given);
    assert_eq!((m[3].emissive, m[3].unlit), ([4.0, 2.0, 0.0], true));
    assert_eq!((m[4].alpha, m[4].transmission, m[4].clearcoat), (Alpha::Blend, 1.0, 0.5));
    assert!(near(m[4].f0[0], 1.0 / 9.0));
    assert!(m[5].specular_glossiness);
    assert_eq!((m[5].base, m[5].f0, m[5].metallic, m[5].roughness), ([0.0, 1.0, 0.0, 1.0], [0.2, 0.2, 0.2], 0.0, 0.4));
    assert_eq!(m[6].alpha, Alpha::Opaque, "blending a fully opaque untextured surface is pointless");
    assert!(near(m[7].base[0], 1.0) && m[7].alpha == Alpha::Opaque);
}

fn textured(alpha: &str, pixels: &[u8; 16], extra: Value) -> Scene {
    let mut gltf = Gltf::new();
    let png = common::png(2, 2, pixels);
    gltf.push("images", json!({ "uri": format!("data:image/png;base64,{}", base64(&png)) }));
    gltf.push("samplers", json!({ "magFilter": 9728, "wrapS": 33071, "wrapT": 33648 }));
    gltf.push("textures", json!({ "source": 0, "sampler": 0 }));
    let mut info = json!({ "index": 0 });
    if let Value::Object(extra) = extra {
        info.as_object_mut().unwrap().extend(extra);
    }
    let material = gltf.push("materials", json!({ "alphaMode": alpha, "pbrMetallicRoughness": { "baseColorTexture": info }, "normalTexture": { "index": 0, "scale": 0.5 }, "emissiveTexture": { "index": 0 } }));
    let position = gltf.floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0], "VEC3");
    let uv = gltf.floats(&[0.0; 6], "VEC2");
    let mesh = gltf.mesh(json!({ "attributes": { "POSITION": position, "TEXCOORD_0": uv, "TEXCOORD_1": uv }, "material": material }));
    let node = gltf.node(json!({ "mesh": mesh }));
    gltf.scene(&[node]);
    open(gltf)
}

const OPAQUE: [u8; 16] = [255; 16];
const HOLES: [u8; 16] = [255, 255, 255, 255, 255, 255, 255, 0, 255, 255, 255, 255, 255, 255, 255, 0];
const SOFT: [u8; 16] = [255, 255, 255, 128, 255, 255, 255, 100, 255, 255, 255, 60, 255, 255, 255, 30];

#[test]
fn textures_resolve_with_samplers_and_colour_spaces() {
    let scene = textured("OPAQUE", &OPAQUE, json!({}));
    let material = &scene.materials[0];
    let (base, normal, emissive) = (material.textures[BASE].unwrap(), material.textures[NORMAL].unwrap(), material.textures[EMISSIVE].unwrap());
    assert!(scene.textures[base.texture].srgb && !scene.textures[normal.texture].srgb && scene.textures[emissive.texture].srgb);
    assert_eq!(base.texture, emissive.texture, "the same image, colour space and sampler share a texture");
    assert_eq!(scene.textures.len(), 2);
    assert_eq!(scene.images.len(), 1);
    let sampling = scene.textures[base.texture].sampling;
    assert!(sampling.nearest);
    assert!(sampling.wrap == [Wrap::Clamp, Wrap::Mirror]);
    assert_eq!(material.normal_scale, 0.5);
    assert_eq!(base.rows, [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
    assert!(!base.second_uv);
}

#[test]
fn texture_transforms_and_second_uv_sets() {
    let transform = json!({ "texCoord": 1, "extensions": { "KHR_texture_transform": { "offset": [0.5, 0.25], "scale": [2, 3], "rotation": 0 } } });
    let base = textured("OPAQUE", &OPAQUE, transform).materials[0].textures[BASE].unwrap();
    assert!(base.second_uv);
    assert_eq!(base.rows, [[2.0, 0.0, 0.5], [0.0, 3.0, 0.25]]);
    let override_set = json!({ "extensions": { "KHR_texture_transform": { "texCoord": 1 } } });
    assert!(textured("OPAQUE", &OPAQUE, override_set).materials[0].textures[BASE].unwrap().second_uv);
}

#[test]
fn blended_textures_settle_by_their_coverage() {
    assert_eq!(textured("BLEND", &OPAQUE, json!({})).materials[0].alpha, Alpha::Opaque);
    let holes = textured("BLEND", &HOLES, json!({}));
    assert_eq!((holes.materials[0].alpha, holes.materials[0].cutoff), (Alpha::Mask, 0.5));
    assert_eq!(textured("BLEND", &SOFT, json!({})).materials[0].alpha, Alpha::Blend);
    assert_eq!(textured("MASK", &SOFT, json!({})).materials[0].alpha, Alpha::Mask);
}

#[test]
fn vertex_alpha_keeps_blending() {
    let mut gltf = Gltf::new();
    let material = gltf.push("materials", json!({ "alphaMode": "BLEND" }));
    let position = gltf.floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0], "VEC3");
    let color = gltf.floats(&[1.0, 0.0, 0.0, 0.5, 1.0, 0.0, 0.0, 0.5, 1.0, 0.0, 0.0, 0.5], "VEC4");
    let mesh = gltf.mesh(json!({ "attributes": { "POSITION": position, "COLOR_0": color }, "material": material }));
    let node = gltf.node(json!({ "mesh": mesh }));
    gltf.scene(&[node]);
    let scene = open(gltf);
    assert_eq!(scene.materials[0].alpha, Alpha::Blend);
    assert!(common::colors(&scene).iter().all(|color| near(color[0], 1.0) && (color[3] - 0.5).abs() < 1e-3));
    let mut gltf = Gltf::new();
    let position = gltf.floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0], "VEC3");
    let color = gltf.floats(&[0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0], "VEC3");
    let mesh = gltf.mesh(json!({ "attributes": { "POSITION": position, "COLOR_0": color } }));
    let node = gltf.node(json!({ "mesh": mesh }));
    gltf.scene(&[node]);
    assert!(common::colors(&open(gltf)).iter().all(|color| near(color[1], 1.0) && near(color[3], 1.0)), "three channel colours are opaque");
}

#[test]
fn linked_files_resolve_beside_the_model() {
    let folder = Folder::new("gltf-linked");
    let mut gltf = Gltf::new();
    let mesh = gltf.triangle(Some(0));
    let node = gltf.node(json!({ "mesh": mesh }));
    gltf.scene(&[node]);
    gltf.push("images", json!({ "uri": "pics/my%20picture.png" }));
    gltf.push("images", json!({ "uri": "gone.png" }));
    gltf.push("textures", json!({ "source": 0 }));
    gltf.push("textures", json!({ "source": 1 }));
    gltf.push("materials", json!({ "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } }, "occlusionTexture": { "index": 1, "strength": 0.5 } }));
    let bin = std::mem::take(&mut gltf.bin);
    gltf.doc["buffers"] = json!([{ "byteLength": bin.len(), "uri": "data/geometry.bin" }]);
    folder.write("data/geometry.bin", &bin);
    folder.write("pics/my picture.png", common::solid_png(1, 1, [9, 8, 7, 255]));
    folder.write("model.gltf", gltf.doc.to_string());
    let scene = folder.open("model.gltf");
    assert_eq!(scene.triangles, 1);
    let material = &scene.materials[0];
    assert!(material.textures[BASE].is_some());
    assert!(material.textures[focusviewer::scene::OCCLUSION].is_none(), "a texture whose image is missing is dropped");
    assert_eq!(material.occlusion, 0.5);
    assert_eq!(scene.problems.len(), 1);
    assert!(scene.problems[0].starts_with("Texture 2 is missing") && scene.problems[0].contains("gone.png"), "{:?}", scene.problems);
    let mut names: Vec<String> = scene.files.iter().map(|path| path.strip_prefix(&folder.0).unwrap().to_string_lossy().replace('\\', "/")).collect();
    names.sort();
    assert_eq!(names, ["data/geometry.bin", "gone.png", "model.gltf", "pics/my picture.png"]);
}

#[test]
fn glb_containers() {
    let mut gltf = Gltf::new();
    let mesh = gltf.triangle(None);
    let node = gltf.node(json!({ "mesh": mesh }));
    gltf.scene(&[node]);
    let bytes = gltf.glb();
    assert_eq!(parse(bytes.clone(), "model.glb").triangles, 1);
    assert_eq!(parse(bytes.clone(), "named-wrongly.bin").triangles, 1, "the magic wins over the extension");
    let mut old = bytes.clone();
    old[4] = 1;
    assert!(fail(old, "old.glb").contains("version 1"));
    assert!(fail(bytes[..bytes.len() - 8].to_vec(), "cut.glb").contains("cut short"));
    assert!(fail(bytes[..12].to_vec(), "header.glb").contains("no glTF JSON"));
    assert!(fail(b"glTF".to_vec(), "magic.glb").contains("cut short"));
}

#[test]
fn data_uris_may_be_percent_encoded() {
    let mut gltf = Gltf::new();
    let mesh = gltf.triangle(None);
    let node = gltf.node(json!({ "mesh": mesh }));
    gltf.scene(&[node]);
    let encoded: String = gltf.bin.iter().map(|byte| format!("%{byte:02X}")).collect();
    gltf.doc["buffers"] = json!([{ "byteLength": gltf.bin.len(), "uri": format!("data:application/octet-stream,{encoded}") }]);
    let scene = parse(gltf.doc.to_string(), "percent.gltf");
    assert!(near3(scene.high, [1.0, 1.0, 0.0]), "{:?}", scene.high);
}

#[test]
fn broken_gltf_fails() {
    let base = || {
        let mut gltf = Gltf::new();
        let mesh = gltf.triangle(None);
        let node = gltf.node(json!({ "mesh": mesh }));
        gltf.scene(&[node]);
        gltf
    };
    let mut gltf = base();
    gltf.doc["extensionsRequired"] = json!(["KHR_materials_unlit", "EXT_imaginary"]);
    let error = fail(gltf.text(), "a.gltf");
    assert!(error.contains("EXT_imaginary") && !error.contains("unlit"), "{error}");
    let mut gltf = base();
    gltf.bin.clear();
    gltf.doc["buffers"] = json!([{ "byteLength": 36, "uri": "nowhere.bin" }]);
    assert!(fail(gltf.doc.to_string(), "b.gltf").contains("nowhere.bin"));
    gltf.doc["buffers"] = json!([{ "byteLength": 36, "uri": "C:/Windows/win.ini" }]);
    assert!(fail(gltf.doc.to_string(), "c.gltf").contains("not a relative path"));
    gltf.doc["buffers"] = json!([{ "byteLength": 36, "uri": "../../../secret.bin" }]);
    let _ = fail(gltf.doc.to_string(), "d.gltf");
    let mut gltf = base();
    gltf.doc["accessors"][0]["count"] = 400.into();
    assert!(fail(gltf.text(), "e.gltf").contains("out of range"));
    let mut gltf = base();
    gltf.doc["nodes"][0]["mesh"] = 7.into();
    assert!(fail(gltf.text(), "f.gltf").contains("mesh 7 is missing"));
    let mut gltf = base();
    gltf.doc["meshes"][0]["primitives"][0]["material"] = 3.into();
    assert!(fail(gltf.text(), "g.gltf").contains("material that does not exist"));
    let mut gltf = base();
    let index = gltf.shorts(&[0, 1, 5]);
    gltf.doc["meshes"][0]["primitives"][0]["indices"] = index.into();
    assert!(fail(gltf.text(), "h.gltf").contains("vertices that do not exist"));
    let mut gltf = base();
    gltf.node(json!({ "children": [0] }));
    gltf.node(json!({ "children": [0] }));
    assert!(fail(gltf.text(), "i.gltf").contains("two parents"));
    let mut gltf = base();
    gltf.doc["nodes"][0]["children"] = json!([0]);
    let _ = fail(gltf.text(), "j.gltf");
    let mut gltf = base();
    gltf.doc["nodes"][0]["skin"] = 0.into();
    assert!(fail(gltf.text(), "k.gltf").contains("skin that does not exist"));
    let mut gltf = base();
    gltf.doc["accessors"][0]["componentType"] = 1.into();
    assert!(fail(gltf.text(), "l.gltf").contains("unknown component type"));
    let mut gltf = base();
    gltf.doc["accessors"][0]["type"] = "VEC9".into();
    assert!(fail(gltf.text(), "m.gltf").contains("unknown accessor type"));
    let mut gltf = base();
    gltf.doc["meshes"][0]["primitives"][0]["attributes"] = json!({});
    assert!(fail(gltf.text(), "n.gltf").contains("no positions"));
    let mut gltf = base();
    gltf.doc["buffers"] = json!([{ "byteLength": 1, "uri": "data:application/octet-stream;base64,@@@@" }]);
    assert!(fail(gltf.doc.to_string(), "o.gltf").contains("base64"));
    let mut gltf = Gltf::new();
    gltf.node(json!({}));
    assert!(fail(gltf.text(), "p.gltf").contains("nothing in it"));
    assert!(fail("{ \"asset\": ", "q.gltf").contains("JSON"));
    let mut gltf = base();
    let position = gltf.floats(&[f32::NAN; 9], "VEC3");
    gltf.doc["meshes"][0]["primitives"][0]["attributes"]["POSITION"] = position.into();
    assert!(fail(gltf.text(), "r.gltf").contains("size is not valid"));
}

#[test]
fn instancing_repeats_meshes() {
    let mut gltf = Gltf::new();
    let mesh = gltf.triangle(None);
    let translation = gltf.floats(&[0.0, 0.0, 0.0, 5.0, 0.0, 0.0, 10.0, 0.0, 0.0], "VEC3");
    let scale = gltf.floats(&[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 3.0, 1.0], "VEC3");
    let node = gltf.node(json!({ "mesh": mesh, "extensions": { "EXT_mesh_gpu_instancing": { "attributes": { "TRANSLATION": translation, "SCALE": scale } } } }));
    gltf.scene(&[node]);
    let scene = open(gltf);
    assert_eq!(scene.triangles, 3);
    assert!(near3(scene.high, [11.0, 3.0, 0.0]));
}

#[test]
fn flat_ground_pieces_set_the_floor() {
    let mut gltf = Gltf::new();
    let ground = gltf.floats(&[-10.0, -1.0, -10.0, 10.0, -1.0, -10.0, 10.0, -1.0, 10.0, -10.0, -1.0, 10.0], "VEC3");
    let ground_indices = gltf.shorts(&[0, 2, 1, 0, 3, 2]);
    let plane = gltf.mesh(json!({ "attributes": { "POSITION": ground }, "indices": ground_indices }));
    let post = gltf.floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 5.0, 0.0], "VEC3");
    let pole = gltf.mesh(json!({ "attributes": { "POSITION": post } }));
    let a = gltf.node(json!({ "mesh": plane }));
    let b = gltf.node(json!({ "mesh": pole }));
    gltf.scene(&[a, b]);
    let scene = open(gltf);
    assert!(near(scene.floor, -1.0));
    assert_eq!(scene.batches.iter().filter(|batch| batch.grounded).count(), 1);
    let mut gltf = Gltf::new();
    let mesh = gltf.triangle(None);
    let node = gltf.node(json!({ "mesh": mesh, "translation": [0, 3, 0] }));
    gltf.scene(&[node]);
    assert!(near(open(gltf).floor, 3.0), "without ground the floor is the lowest point");
}

fn animated(interpolation: &str, path: &str, times: &[f32], values: &[f32]) -> Scene {
    let mut gltf = Gltf::new();
    let mesh = gltf.triangle(None);
    let node = gltf.node(json!({ "mesh": mesh }));
    gltf.scene(&[node]);
    let input = gltf.floats(times, "SCALAR");
    let output = gltf.floats(values, if path == "rotation" { "VEC4" } else { "VEC3" });
    gltf.push("animations", json!({ "name": "go", "channels": [{ "sampler": 0, "target": { "node": node, "path": path } }], "samplers": [{ "input": input, "output": output, "interpolation": interpolation }] }));
    open(gltf)
}

fn moved_to(scene: &Scene, time: f32) -> Vec3 {
    scene.rig.pose(Some((0, time))).globals[0].w_axis.truncate()
}

#[test]
fn linear_and_step_translation_tracks() {
    let scene = animated("LINEAR", "translation", &[0.0, 1.0, 3.0], &[0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 2.0, 4.0, 0.0]);
    assert_eq!(scene.rig.clips.len(), 1);
    assert_eq!((scene.rig.clips[0].name.as_str(), scene.rig.clips[0].duration), ("go", 3.0));
    assert!(moving(&scene));
    assert!(near3(moved_to(&scene, 0.5), [1.0, 0.0, 0.0]));
    assert!(near3(moved_to(&scene, 2.0), [2.0, 2.0, 0.0]));
    assert!(near3(moved_to(&scene, -1.0), [0.0, 0.0, 0.0]));
    assert!(near3(moved_to(&scene, 10.0), [2.0, 4.0, 0.0]));
    assert!(near3(scene.rig.pose(None).globals[0].w_axis.truncate(), Vec3::ZERO));
    assert!(near(scene.rig.reach(), 20.0f32.sqrt()));
    let step = animated("STEP", "translation", &[0.0, 1.0], &[0.0, 0.0, 0.0, 2.0, 0.0, 0.0]);
    assert!(near3(moved_to(&step, 0.99), [0.0, 0.0, 0.0]));
    assert!(near3(moved_to(&step, 1.0), [2.0, 0.0, 0.0]));
}

#[test]
fn rotation_tracks_slerp() {
    let quarter = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
    let values: Vec<f32> = [Quat::IDENTITY, quarter].iter().flat_map(|turn| turn.to_array()).collect();
    let scene = animated("LINEAR", "rotation", &[0.0, 2.0], &values);
    let (_, rotation, _) = scene.rig.pose(Some((0, 1.0))).globals[0].to_scale_rotation_translation();
    assert!(rotation.angle_between(Quat::from_rotation_z(std::f32::consts::FRAC_PI_4)) < 1e-3);
}

#[test]
fn cubic_spline_tracks_use_tangents() {
    let values = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 4.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    let scene = animated("CUBICSPLINE", "translation", &[0.0, 1.0], &values);
    assert!(near3(moved_to(&scene, 0.0), [0.0, 0.0, 0.0]));
    assert!(near3(moved_to(&scene, 1.0), [4.0, 0.0, 0.0]));
    assert!(near3(moved_to(&scene, 0.5), [2.0, 0.0, 0.0]));
    assert!(moved_to(&scene, 0.25).x < 1.0, "smooth tangents ease in");
}

#[test]
fn clips_that_cannot_play_are_dropped_or_reported() {
    let mut gltf = Gltf::new();
    let mesh = gltf.triangle(None);
    let node = gltf.node(json!({ "mesh": mesh }));
    let empty = gltf.node(json!({}));
    gltf.scene(&[node, empty]);
    let times = gltf.floats(&[0.0, 1.0], "SCALAR");
    let still = gltf.floats(&[0.0], "SCALAR");
    let values = gltf.floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0], "VEC3");
    let few = gltf.floats(&[0.0, 0.0, 0.0], "VEC3");
    let channel = |node: usize| json!([{ "sampler": 0, "target": { "node": node, "path": "translation" } }]);
    gltf.push("animations", json!({ "channels": channel(node), "samplers": [{ "input": times, "output": values }] }));
    gltf.push("animations", json!({ "channels": channel(node), "samplers": [{ "input": still, "output": few }] }));
    gltf.push("animations", json!({ "channels": channel(9), "samplers": [{ "input": times, "output": values }] }));
    gltf.push("animations", json!({ "channels": channel(node), "samplers": [{ "input": times, "output": few }] }));
    gltf.push("animations", json!({ "channels": [{ "sampler": 4, "target": { "node": node, "path": "translation" } }], "samplers": [] }));
    let scene = open(gltf);
    assert_eq!(scene.rig.clips.iter().map(|clip| clip.name.as_str()).collect::<Vec<_>>(), ["Animation 1"]);
    assert_eq!(scene.problems.len(), 3, "{:?}", scene.problems);
    assert!(scene.problems[0].starts_with("Animation 3 was skipped") && scene.problems[0].contains("does not exist"));
    assert!(scene.problems[1].starts_with("Animation 4 was skipped") && scene.problems[1].contains("too few values"));
    assert!(scene.problems[2].starts_with("Animation 5 was skipped") && scene.problems[2].contains("sampler is missing"));
    let mut gltf = Gltf::new();
    let mesh = gltf.triangle(None);
    let node = gltf.node(json!({ "mesh": mesh }));
    let empty = gltf.node(json!({}));
    gltf.scene(&[node, empty]);
    let times = gltf.floats(&[0.0, 1.0], "SCALAR");
    let values = gltf.floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0], "VEC3");
    gltf.push("animations", json!({ "channels": [{ "sampler": 0, "target": { "node": empty, "path": "translation" } }], "samplers": [{ "input": times, "output": values }] }));
    let scene = open(gltf);
    assert!(scene.rig.clips.is_empty(), "clips that move nothing visible are cleared");
    assert!(!moving(&scene));
}

#[test]
fn skins_follow_their_joints() {
    let mut gltf = Gltf::new();
    let position = gltf.floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0], "VEC3");
    let joint_view = gltf.view(&[0u8, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0], None);
    let joints = gltf.push("accessors", json!({ "bufferView": joint_view, "componentType": 5121, "count": 3, "type": "VEC4" }));
    let weights = gltf.floats(&[1.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.0, 0.0], "VEC4");
    let mesh = gltf.mesh(json!({ "attributes": { "POSITION": position, "JOINTS_0": joints, "WEIGHTS_0": weights } }));
    let root = gltf.node(json!({}));
    let bone = gltf.node(json!({ "translation": [0, 0, 0] }));
    gltf.doc["nodes"][root]["children"] = json!([bone]);
    let inverse = gltf.floats(&[Mat4::IDENTITY.to_cols_array(), Mat4::IDENTITY.to_cols_array()].concat(), "MAT4");
    gltf.push("skins", json!({ "joints": [root, bone], "inverseBindMatrices": inverse }));
    let body = gltf.node(json!({ "mesh": mesh, "skin": 0 }));
    gltf.scene(&[root, body]);
    let times = gltf.floats(&[0.0, 1.0], "SCALAR");
    let values = gltf.floats(&[0.0, 0.0, 0.0, 0.0, 0.0, 3.0], "VEC3");
    gltf.push("animations", json!({ "name": "lift", "channels": [{ "sampler": 0, "target": { "node": bone, "path": "translation" } }], "samplers": [{ "input": times, "output": values }] }));
    let scene = open(gltf);
    assert_eq!(scene.batches.len(), 1);
    assert_eq!(scene.batches[0].motion, Motion::Skin(0));
    let skin = &scene.pieces[0].skin;
    assert_eq!(skin.len(), scene.vertices);
    assert!(skin.iter().any(|skin| skin.joints[0] == 1 && skin.weights[0] == u16::MAX), "weights are normalised");
    assert!(skin.iter().any(|skin| skin.weights[0] == 32768 && skin.weights[1] == 32768));
    let pose = scene.rig.pose(Some((0, 1.0)));
    let joint_matrices: Vec<Mat4> = scene.rig.skins[0].matrices(&pose.globals).collect();
    assert!(near3(joint_matrices[1].w_axis.truncate(), [0.0, 0.0, 3.0]));
    assert!(near3(joint_matrices[0].w_axis.truncate(), Vec3::ZERO));
}

#[test]
fn morph_weight_animation_keeps_targets() {
    let mut gltf = Gltf::new();
    let position = gltf.floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0], "VEC3");
    let up = gltf.floats(&[0.0, 0.0, 2.0, 0.0, 0.0, 2.0, 0.0, 0.0, 2.0], "VEC3");
    let mesh = gltf.push("meshes", json!({ "primitives": [{ "attributes": { "POSITION": position }, "targets": [{ "POSITION": up }] }], "weights": [0.5] }));
    let node = gltf.node(json!({ "mesh": mesh }));
    gltf.scene(&[node]);
    let times = gltf.floats(&[0.0, 1.0], "SCALAR");
    let weights = gltf.floats(&[0.0, 1.0], "SCALAR");
    gltf.push("animations", json!({ "channels": [{ "sampler": 0, "target": { "node": node, "path": "weights" } }], "samplers": [{ "input": times, "output": weights }] }));
    let scene = open(gltf);
    assert_eq!(scene.batches[0].motion, Motion::Node(0));
    assert_eq!(scene.morphs.len(), 1);
    assert_eq!(scene.rig.weights[0], [0.5]);
    assert!(near(scene.high.z, 1.0), "the bounds use the rest weights");
    assert_eq!(scene.rig.pose(Some((0, 0.25))).weights[0], [0.25]);
    let (positions, _) = scene.morphs[0].apply(&[1.0]);
    assert_eq!(positions.len(), 3);
    assert!(positions.iter().all(|position| near(position[2], 2.0)));
}

#[test]
fn fixtures_keep_their_animations() {
    let scene = common::fixture("moving.glb");
    let clips: Vec<(&str, f32)> = scene.rig.clips.iter().map(|clip| (clip.name.as_str(), clip.duration)).collect();
    assert_eq!(clips.iter().map(|clip| clip.0).collect::<Vec<_>>(), ["ArmatureAction", "CubeAction", "IcosphereAction"]);
    assert!(clips.iter().all(|clip| clip.1 > 0.0));
    assert_eq!(scene.rig.skins.len(), 1);
    assert!(scene.batches.iter().any(|batch| matches!(batch.motion, Motion::Skin(_))));
    let gltf = common::fixture("missing_texture.gltf");
    assert_eq!(gltf.rig.clips.iter().map(|clip| clip.name.as_str()).collect::<Vec<_>>(), ["Bend", "Spin only"]);
    let cutout = common::fixture("cutout.glb");
    assert!(cutout.materials.iter().any(|material| material.alpha == Alpha::Mask));
    let still = common::fixture("still.glb");
    assert!(still.materials.iter().any(|material| material.alpha == Alpha::Blend));
    assert!(still.materials.iter().any(|material| material.emissive.iter().any(|value| *value > 1.0)), "emissive strength multiplies the factor");
}
