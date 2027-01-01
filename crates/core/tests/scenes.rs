mod common;

use common::{Folder, corners, fail, line_count, near, near3, parse};
use focusviewer::scene::{Alpha, BASE, EMISSIVE, Motion, Scene};
use glam::Vec3;
use std::io::Write;

fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in entries {
        writer.start_file(*name, options).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn texture_of(scene: &Scene, material: usize, slot: usize) -> Option<&focusviewer::image::Pixels> {
    let slot = scene.materials[material].textures[slot]?;
    scene.images[scene.textures[slot.texture].image].as_ref()
}

const DAE: &str = r##"<?xml version="1.0" encoding="utf-8"?>
<COLLADA xmlns="http://www.collada.org/2005/11/COLLADASchema" version="1.4.1">
  <asset><unit name="centimeter" meter="0.01"/><up_axis>Z_UP</up_axis></asset>
  <library_images>
    <image id="pic"><init_from>file:///pic.png</init_from></image>
    <image id="glow"><init_from>glow.png</init_from></image>
  </library_images>
  <library_effects>
    <effect id="red-fx"><profile_COMMON><technique sid="t"><lambert>
      <diffuse><color>1 0 0 1</color></diffuse>
      <transparent opaque="A_ONE"><color>0 0 0 0.5</color></transparent>
    </lambert></technique></profile_COMMON></effect>
    <effect id="pic-fx"><profile_COMMON>
      <newparam sid="surf"><surface type="2D"><init_from>pic</init_from></surface></newparam>
      <newparam sid="samp"><sampler2D><source>surf</source></sampler2D></newparam>
      <technique sid="t"><phong>
        <emission><texture texture="glow" texcoord="uv"/></emission>
        <diffuse><texture texture="samp" texcoord="uv"/></diffuse>
        <shininess><float>50</float></shininess>
      </phong></technique>
    </profile_COMMON></effect>
  </library_effects>
  <library_materials>
    <material id="red"><instance_effect url="#red-fx"/></material>
    <material id="picm"><instance_effect url="#pic-fx"/></material>
  </library_materials>
  <library_geometries>
    <geometry id="quad"><mesh>
      <source id="p"><float_array id="pa" count="12">0 0 0 1 0 0 1 1 0 0 1 0</float_array><technique_common><accessor source="#pa" count="4" stride="3"/></technique_common></source>
      <source id="t"><float_array id="ta" count="8">0 0 1 0 1 1 0 1</float_array><technique_common><accessor source="#ta" count="4" stride="2"/></technique_common></source>
      <vertices id="v"><input semantic="POSITION" source="#p"/></vertices>
      <polylist material="m1" count="1"><input semantic="VERTEX" source="#v" offset="0"/><input semantic="TEXCOORD" source="#t" offset="1"/><vcount>4</vcount><p>0 0 1 1 2 2 3 3</p></polylist>
      <triangles material="m2" count="1"><input semantic="VERTEX" source="#v" offset="0"/><p>0 1 2</p></triangles>
      <lines count="1"><input semantic="VERTEX" source="#v" offset="0"/><p>0 2</p></lines>
    </mesh></geometry>
  </library_geometries>
  <library_animations>
    <animation id="a">
      <source id="in"><float_array id="ia" count="2">0 1</float_array><technique_common><accessor source="#ia" count="2" stride="1"/></technique_common></source>
      <source id="out"><float_array id="oa" count="2">100 300</float_array><technique_common><accessor source="#oa" count="2" stride="1"/></technique_common></source>
      <sampler id="smp"><input semantic="INPUT" source="#in"/><input semantic="OUTPUT" source="#out"/></sampler>
      <channel source="#smp" target="n/location.Z"/>
    </animation>
  </library_animations>
  <library_visual_scenes><visual_scene id="s">
    <node id="n" name="n"><translate sid="location">0 0 100</translate>
      <instance_geometry url="#quad"><bind_material><technique_common>
        <instance_material symbol="m1" target="#picm"/>
        <instance_material symbol="m2" target="#red"/>
      </technique_common></bind_material></instance_geometry>
    </node>
  </visual_scene></library_visual_scenes>
  <scene><instance_visual_scene url="#s"/></scene>
</COLLADA>
"##;

#[test]
fn collada_units_axes_materials_and_animation() {
    let folder = Folder::new("collada");
    folder.write("pic.png", common::solid_png(2, 2, [10, 20, 30, 255]));
    folder.write("scene.dae", DAE);
    let scene = folder.open("scene.dae");
    assert_eq!(scene.triangles, 3);
    assert_eq!(line_count(&scene), 1);
    let red = scene.materials.iter().position(|material| near(material.base[0], 1.0) && near(material.base[1], 0.0)).unwrap();
    assert_eq!((scene.materials[red].base[3], scene.materials[red].alpha), (0.5, Alpha::Blend));
    let picture = scene.materials.iter().position(|material| material.textures[BASE].is_some()).unwrap();
    assert_eq!(&texture_of(&scene, picture, BASE).unwrap().rgba[..4], &[10, 20, 30, 255]);
    assert!(near(scene.materials[picture].roughness, (2.0f32 / 52.0).powf(0.25)));
    assert_eq!(scene.materials[picture].alpha, Alpha::Opaque);
    assert!(scene.materials[picture].textures[EMISSIVE].is_none());
    assert_eq!(scene.problems.len(), 1, "{:?}", scene.problems);
    assert!(scene.problems[0].contains("glow.png"));
    assert_eq!(scene.rig.clips.len(), 1);
    assert_eq!((scene.rig.clips[0].name.as_str(), scene.rig.clips[0].duration), ("Animation 1", 1.0));
    let lifted = |time: f32| scene.rig.pose(Some((0, time))).globals[1].w_axis.truncate();
    assert!(near3(lifted(0.0), [0.0, 1.0, 0.0]), "{:?}", lifted(0.0));
    assert!(near3(lifted(0.5), [0.0, 2.0, 0.0]), "{:?}", lifted(0.5));
    assert!(near3(lifted(1.0), [0.0, 3.0, 0.0]));
    assert!(scene.batches.iter().all(|batch| batch.motion == Motion::Node(1) || batch.motion == Motion::Node(2)));
}

#[test]
fn collada_triangles_and_polylists_read_the_same() {
    let inputs = r##"<input semantic="VERTEX" source="#v" offset="0"/><input semantic="NORMAL" source="#nr" offset="1"/><input semantic="TEXCOORD" source="#t" offset="2"/><input semantic="COLOR" source="#c" offset="1"/>"##;
    let sources = r##"<source id="nr"><float_array id="na" count="6">0 0 1 0 1 0</float_array><technique_common><accessor source="#na" count="2" stride="3"/></technique_common></source>
      <source id="c"><float_array id="ca" count="8">1 0 0 1 0 0 1 0.5</float_array><technique_common><accessor source="#ca" count="2" stride="4"/></technique_common></source>
      <vertices id="v">"##;
    let indices = "0 0 0 1 0 1 2 0 2 0 1 0 2 1 2 3 1 3";
    let shapes = [
        format!("<triangles material=\"m1\" count=\"2\">{inputs}<p>{indices}</p></triangles>"),
        format!("<polylist material=\"m1\" count=\"2\">{inputs}<vcount>3 3</vcount><p>{indices}</p></polylist>"),
        format!("<polygons material=\"m1\" count=\"2\">{inputs}<p>{}</p><p>{}</p></polygons>", &indices[..17], &indices[18..]),
    ];
    let folder = Folder::new("collada-shapes");
    folder.write("pic.png", common::solid_png(2, 2, [10, 20, 30, 255]));
    let [triangles, polylist, polygons] = shapes.map(|shape| {
        let (before, rest) = DAE.split_once("<polylist").unwrap();
        let (_, after) = rest.split_once("</lines>").unwrap();
        folder.write("shapes.dae", format!("{before}{shape}{after}").replace("<vertices id=\"v\">", sources));
        let scene = folder.open("shapes.dae");
        common::corners(&scene).iter().map(|corner| (corner.position, corner.normal, corner.uv0, corner.color)).collect::<Vec<_>>()
    });
    assert_eq!(triangles.len(), 6);
    assert_eq!(triangles.iter().map(|corner| corner.2).collect::<Vec<_>>(), [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    assert_eq!((triangles[0].3, triangles[5].3), ([u16::MAX, 0, 0, u16::MAX], [0, 0, u16::MAX, 32768]));
    assert!(near3(triangles[0].1, [0.0, 0.0, 1.0]) && near3(triangles[5].1, [0.0, 1.0, 0.0]), "{triangles:?}");
    assert_eq!(triangles, polylist);
    assert_eq!(triangles, polygons);
}

#[test]
fn collada_still_scene_bounds() {
    let still = DAE.replace("<channel source=\"#smp\" target=\"n/location.Z\"/>", "");
    let scene = parse(still, "still.dae");
    assert!(scene.rig.clips.is_empty());
    assert!(near3(scene.low, [0.0, 1.0, -0.01]) && near3(scene.high, [0.01, 1.0, 0.0]), "{:?} {:?}", scene.low, scene.high);
    let y_up = DAE.replace("<up_axis>Z_UP</up_axis>", "<up_axis>Y_UP</up_axis>").replace("meter=\"0.01\"", "meter=\"1\"").replace("<channel source=\"#smp\" target=\"n/location.Z\"/>", "");
    let scene = parse(y_up, "yup.dae");
    assert!(near3(scene.low, [0.0, 0.0, 100.0]) && near3(scene.high, [1.0, 1.0, 100.0]));
}

#[test]
fn collada_matrices_and_shared_geometry() {
    let text = DAE
        .replace("<channel source=\"#smp\" target=\"n/location.Z\"/>", "")
        .replace("<up_axis>Z_UP</up_axis>", "<up_axis>Y_UP</up_axis>")
        .replace("meter=\"0.01\"", "meter=\"1\"")
        .replace("<translate sid=\"location\">0 0 100</translate>", "<matrix>1 0 0 5 0 1 0 0 0 0 1 0 0 0 0 1</matrix><rotate>0 0 1 90</rotate>")
        .replace("</node>", "</node><node id=\"copy\"><scale>2 2 2</scale><instance_node url=\"#n\"/></node>");
    let scene = parse(text, "matrix.dae");
    assert_eq!(scene.triangles, 6);
    assert!(near3(scene.high, [10.0, 2.0, 0.0]) && near3(scene.low, [4.0, 0.0, 0.0]), "{:?} {:?}", scene.low, scene.high);
}

#[test]
fn collada_fixture_has_a_skinned_clip() {
    let scene = common::fixture("skin.dae");
    assert_eq!(scene.triangles, 512);
    assert_eq!(scene.rig.clips.len(), 1);
    assert_eq!(scene.rig.skins.len(), 1);
    assert!(scene.batches.iter().any(|batch| matches!(batch.motion, Motion::Skin(_))));
    assert_eq!((scene.rig.clips[0].name.as_str(), scene.rig.clips[0].duration), ("Animation 1", 2.0));
    let (start, middle) = (scene.rig.pose(Some((0, 0.0))), scene.rig.pose(Some((0, 1.0))));
    assert!(start.globals.iter().zip(&middle.globals).any(|(a, b)| !a.abs_diff_eq(*b, 1e-3)), "the joints turn during the clip");
}

#[test]
fn broken_collada_fails() {
    assert!(fail("<scene/>", "a.dae").contains("not a COLLADA file"));
    assert!(fail("<COLLADA><asset/></COLLADA>", "b.dae").contains("no scene"));
    let _ = fail("<COLLADA><unclosed></COLLADA>", "c.dae");
    let deep = format!("<COLLADA><library_visual_scenes><visual_scene>{}{}</visual_scene></library_visual_scenes></COLLADA>", "<node>".repeat(200), "</node>".repeat(200));
    assert!(fail(deep, "d.dae").contains("nested too deeply"));
    let empty = "<COLLADA><library_visual_scenes><visual_scene><node/></visual_scene></library_visual_scenes></COLLADA>";
    assert!(fail(empty, "e.dae").contains("nothing in it"));
}

const MODEL_3MF: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" xmlns:m="http://schemas.microsoft.com/3dmanufacturing/material/2015/02">
  <resources>
    <basematerials id="1"><base name="red" displaycolor="#FF0000"/><base name="glass" displaycolor="#0000FF80"/></basematerials>
    <m:texture2d id="5" path="/3D/Textures/pic.png" contenttype="image/png" tilestyleu="clamp" filter="nearest"/>
    <m:texture2dgroup id="6" texid="5"><m:tex2coord u="0" v="0"/><m:tex2coord u="1" v="0"/><m:tex2coord u="0" v="1"/></m:texture2dgroup>
    <object id="2" type="model" pid="1" pindex="0">
      <mesh>
        <vertices><vertex x="0" y="0" z="0"/><vertex x="1000" y="0" z="0"/><vertex x="0" y="1000" z="0"/><vertex x="0" y="0" z="1000"/></vertices>
        <triangles>
          <triangle v1="0" v2="2" v3="1"/>
          <triangle v1="0" v2="1" v3="3" pid="1" p1="1"/>
          <triangle v1="0" v2="3" v3="2" pid="6" p1="0" p2="1" p3="2"/>
          <triangle v1="1" v2="2" v3="3"/>
        </triangles>
      </mesh>
    </object>
    <object id="3" type="support"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="1" y="0" z="0"/><vertex x="0" y="1" z="0"/></vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object>
    <object id="4"><components><component objectid="2" transform="1 0 0 0 1 0 0 0 1 5000 0 0"/></components></object>
  </resources>
  <build>
    <item objectid="2"/>
    <item objectid="3"/>
    <item objectid="4" transform="1 0 0 0 1 0 0 0 1 0 0 2000"/>
  </build>
</model>
"##;

#[test]
fn three_mf_units_materials_components_and_textures() {
    let picture = common::solid_png(1, 1, [1, 2, 3, 255]);
    let bytes = zip(&[("[Content_Types].xml", b"<Types/>"), ("3D/3dmodel.model", MODEL_3MF.as_bytes()), ("3D/Textures/pic.png", &picture)]);
    let scene = parse(bytes.clone(), "print.3mf");
    assert_eq!(scene.triangles, 8, "the support object is skipped and the component repeats the mesh");
    assert!(near3(scene.low, [0.0, 0.0, -1.0]) && near3(scene.high, [6.0, 3.0, 0.0]), "{:?} {:?}", scene.low, scene.high);
    let found = common::colors(&scene);
    assert!(found.iter().any(|color| near(color[0], 1.0) && near(color[1], 0.0) && near(color[3], 1.0)));
    assert!(found.iter().any(|color| near(color[2], 1.0) && (color[3] - 128.0 / 255.0).abs() < 1e-3));
    assert!(scene.materials.iter().any(|material| material.alpha == Alpha::Blend && material.textures[BASE].is_none()), "translucent colours get the glass material");
    let textured = scene.materials.iter().position(|material| material.textures[BASE].is_some()).unwrap();
    assert_eq!(texture_of(&scene, textured, BASE).unwrap().rgba, [1, 2, 3, 255]);
    let sampling = scene.textures[scene.materials[textured].textures[BASE].unwrap().texture].sampling;
    assert!(sampling.nearest);
    assert!(scene.problems.is_empty(), "{:?}", scene.problems);
    assert_eq!(parse(bytes, "print.zip").triangles, 8, "3MF is recognised inside an archive by its content types");
}

#[test]
fn three_mf_reads_the_same_in_every_spelling() {
    let picture = common::solid_png(1, 1, [1, 2, 3, 255]);
    let look = |model: &[u8]| {
        let scene = parse(zip(&[("3D/3dmodel.model", model), ("3D/Textures/pic.png", &picture)]), "spelling.3mf");
        common::corners(&scene).iter().map(|corner| (corner.position.map(f32::to_bits), corner.uv0.map(f32::to_bits), corner.color)).collect::<Vec<_>>()
    };
    let plain = look(MODEL_3MF.as_bytes());
    let mut prefixed = MODEL_3MF.replace("xmlns=", "xmlns:c=");
    for name in ["model", "resources", "object", "mesh", "vertices", "vertex", "triangles", "triangle", "components", "component", "build", "item", "basematerials", "base"] {
        for (open, end) in [("<", " "), ("<", ">"), ("</", ">")] {
            prefixed = prefixed.replace(&format!("{open}{name}{end}"), &format!("{open}c:{name}{end}"));
        }
    }
    assert!(look(prefixed.as_bytes()) == plain);
    let noted = MODEL_3MF.replace("<triangles>", "<triangles><!-- <triangle v1=\"0\" v2=\"1\" v3=\"2\"/> -->").replace("<vertices>", "<vertices>\n<!-- </vertices> -->");
    assert!(look(noted.as_bytes()) == plain);
    let loose = MODEL_3MF.replace("v1=\"0\" v2=\"2\" v3=\"1\"/>", "v3 = '1'\n v2='2'\tv1='0'></triangle>");
    assert!(look(loose.as_bytes()) == plain);
    let wide: Vec<u8> = format!("\u{feff}{}", MODEL_3MF.replace("UTF-8", "UTF-16")).encode_utf16().flat_map(u16::to_le_bytes).collect();
    assert!(look(&wide) == plain);
}

#[test]
fn three_mf_without_items_shows_every_object_and_reports_missing_textures() {
    let text = MODEL_3MF.split("<build>").next().unwrap().to_string() + "</model>";
    let scene = parse(zip(&[("3D/3dmodel.model", text.as_bytes())]), "loose.3mf");
    assert_eq!(scene.triangles, 8, "object 2 alone and again as a component of object 4");
    assert_eq!(scene.problems.len(), 1, "{:?}", scene.problems);
    assert!(scene.problems[0].contains("pic.png"));
    let other = zip(&[("other/thing.model", MODEL_3MF.replace("/3D/Textures/pic.png", "missing.png").as_bytes())]);
    assert_eq!(parse(other, "other.3mf").triangles, 8, "any .model file is used when the standard one is missing");
}

#[test]
fn broken_three_mf_fails() {
    assert!(fail(zip(&[("readme.txt", b"hi")]), "a.3mf").contains("no model"));
    let bad = MODEL_3MF.replace("v3=\"1\"/>", "v3=\"9\"/>");
    assert!(fail(zip(&[("3D/3dmodel.model", bad.as_bytes())]), "b.3mf").contains("do not exist"));
    let looped = MODEL_3MF.replace("<components><component objectid=\"2\"", "<components><component objectid=\"4\"");
    assert!(fail(zip(&[("3D/3dmodel.model", looped.as_bytes())]), "c.3mf").contains("nested too deeply"));
    let _ = fail(zip(&[("3D/3dmodel.model", b"<model><unclosed></model>")]), "d.3mf");
    let still = common::fixture("still.3mf");
    assert_eq!(still.triangles, 3154);
}

fn chunk(kind: u16, body: &[u8]) -> Vec<u8> {
    let mut out = kind.to_le_bytes().to_vec();
    out.extend(((body.len() + 6) as u32).to_le_bytes());
    out.extend(body);
    out
}

fn name(text: &str) -> Vec<u8> {
    let mut out = text.as_bytes().to_vec();
    out.push(0);
    out
}

fn max_file(texture: &str, smooth: bool) -> Vec<u8> {
    let color = chunk(0x0011, &[255, 0, 0]);
    let percent = |value: u16| chunk(0x0030, &value.to_le_bytes());
    let map = chunk(0xa200, &[chunk(0xa300, &name(texture)), chunk(0xa356, &2.0f32.to_le_bytes())].concat());
    let red = chunk(0xafff, &[chunk(0xa000, &name("red")), chunk(0xa020, &color), chunk(0xa050, &percent(25))].concat());
    let skin = chunk(0xafff, &[chunk(0xa000, &name("skin")), map, chunk(0xa084, &percent(50))].concat());
    let points: Vec<u8> = [4u16.to_le_bytes().to_vec(), [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].iter().flatten().flat_map(|value| value.to_le_bytes()).collect()].concat();
    let uvs: Vec<u8> = [4u16.to_le_bytes().to_vec(), [[0.0f32, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]].iter().flatten().flat_map(|value| value.to_le_bytes()).collect()].concat();
    let faces = [[0u16, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]];
    let mut list = 4u16.to_le_bytes().to_vec();
    for face in faces {
        list.extend(face.iter().flat_map(|index| index.to_le_bytes()));
        list.extend(0u16.to_le_bytes());
    }
    list.extend(chunk(0x4130, &[name("red"), 1u16.to_le_bytes().to_vec(), 0u16.to_le_bytes().to_vec()].concat()));
    list.extend(chunk(0x4130, &[name("skin"), 1u16.to_le_bytes().to_vec(), 1u16.to_le_bytes().to_vec()].concat()));
    if smooth {
        list.extend(chunk(0x4150, &[1u32, 1, 1, 1].iter().flat_map(|mask| mask.to_le_bytes()).collect::<Vec<u8>>()));
    }
    let mesh = chunk(0x4100, &[chunk(0x4110, &points), chunk(0x4140, &uvs), chunk(0x4120, &list)].concat());
    let object = chunk(0x4000, &[name("tetra"), mesh].concat());
    chunk(0x4d4d, &chunk(0x3d3d, &[red, skin, object].concat()))
}

#[test]
fn three_ds_meshes_and_materials() {
    let folder = Folder::new("3ds");
    folder.write("maps/skin.png", common::solid_png(1, 1, [5, 6, 7, 255]));
    folder.write("tetra.3ds", max_file("maps\\skin.png", false));
    let scene = folder.open("tetra.3ds");
    assert_eq!(scene.triangles, 4);
    assert!(near3(scene.low, [0.0, 0.0, -1.0]) && near3(scene.high, [1.0, 1.0, 0.0]), "3DS is z up");
    let red = scene.materials.iter().position(|material| near(material.base[0], 1.0) && near(material.base[1], 0.0)).unwrap();
    assert_eq!((scene.materials[red].base[3], scene.materials[red].alpha), (0.75, Alpha::Blend));
    let skin = scene.materials.iter().position(|material| material.textures[BASE].is_some()).unwrap();
    assert_eq!(texture_of(&scene, skin, BASE).unwrap().rgba, [5, 6, 7, 255]);
    assert!(scene.materials[skin].textures[EMISSIVE].is_some() && near(scene.materials[skin].emissive[0], 0.5));
    let rows = scene.materials[skin].textures[BASE].unwrap().rows;
    assert!(near(rows[0][0], 2.0), "{rows:?}");
    assert_eq!(common::used_materials(&scene).len(), 3, "ungrouped faces use the default material");
    assert!(scene.problems.is_empty(), "{:?}", scene.problems);
    let flat_normals = scene.vertices;
    let smooth = parse(max_file("lost.png", true), "smooth.3ds");
    assert!(smooth.vertices <= flat_normals);
    assert!(smooth.problems.iter().any(|problem| problem.contains("lost.png")), "{:?}", smooth.problems);
}

#[test]
fn broken_three_ds_fails() {
    assert!(fail(chunk(0x1234, &[]), "a.3ds").contains("not a 3DS file"));
    assert!(fail(Vec::new(), "b.3ds").contains("cut short"));
    assert!(fail(chunk(0x4d4d, &chunk(0x3d3d, &[])), "c.3ds").contains("nothing in it"));
    let mut cut = max_file("x.png", false);
    cut.truncate(cut.len() / 2);
    let _ = std::panic::catch_unwind(|| focusviewer::scene::Scene::parse(cut, None)).expect("cut 3DS files must not panic");
    assert_eq!(common::fixture("still.3ds").triangles, 3154);
}

fn vox_chunk(id: &[u8; 4], content: &[u8], children: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.extend((content.len() as u32).to_le_bytes());
    out.extend((children.len() as u32).to_le_bytes());
    out.extend(content);
    out.extend(children);
    out
}

fn vox_text(text: &str) -> Vec<u8> {
    [(text.len() as u32).to_le_bytes().to_vec(), text.as_bytes().to_vec()].concat()
}

fn vox_file(voxels: &[[u8; 4]], size: [u32; 3], materials: &[(u32, &[(&str, &str)])]) -> Vec<u8> {
    let dims: Vec<u8> = size.iter().flat_map(|side| side.to_le_bytes()).collect();
    let cells: Vec<u8> = [(voxels.len() as u32).to_le_bytes().to_vec(), voxels.concat()].concat();
    let mut palette = Vec::new();
    for index in 0..256u32 {
        palette.extend(match index {
            0 => [255, 0, 0, 255],
            1 => [0, 0, 255, 255],
            2 => [0, 255, 0, 255],
            _ => [128, 128, 128, 255],
        });
    }
    let mut children = [vox_chunk(b"SIZE", &dims, &[]), vox_chunk(b"XYZI", &cells, &[]), vox_chunk(b"RGBA", &palette, &[])].concat();
    for (id, pairs) in materials {
        let mut content = id.to_le_bytes().to_vec();
        content.extend((pairs.len() as u32).to_le_bytes());
        for (key, value) in *pairs {
            content.extend(vox_text(key));
            content.extend(vox_text(value));
        }
        children.extend(vox_chunk(b"MATL", &content, &[]));
    }
    let mut out = b"VOX ".to_vec();
    out.extend(150u32.to_le_bytes());
    out.extend(vox_chunk(b"MAIN", &[], &children));
    out
}

#[test]
fn vox_merges_faces_and_hides_inner_ones() {
    let scene = parse(vox_file(&[[0, 0, 0, 1], [1, 0, 0, 1]], [2, 1, 1], &[]), "bar.vox");
    assert_eq!(scene.triangles, 12, "two touching voxels of one colour make a single box");
    assert!(near3(scene.low, [-1.0, 0.0, -1.0]) && near3(scene.high, [1.0, 1.0, 0.0]), "vox is z up and centred: {:?} {:?}", scene.low, scene.high);
    let red = &scene.materials[scene.batches[0].material];
    assert!(near(red.base[0], 1.0) && near(red.base[1], 0.0));
    let two = parse(vox_file(&[[0, 0, 0, 1], [1, 0, 0, 2]], [2, 1, 1], &[]), "two.vox");
    assert_eq!(two.triangles, 20, "different colours still hide the shared face");
    assert_eq!(common::used_materials(&two).len(), 2);
}

#[test]
fn vox_materials() {
    let glass: &[(&str, &str)] = &[("_type", "_glass"), ("_alpha", "0.25"), ("_rough", "0.3")];
    let metal: &[(&str, &str)] = &[("_type", "_metal"), ("_metal", "0.8")];
    let glow: &[(&str, &str)] = &[("_type", "_emit"), ("_emit", "2"), ("_flux", "1")];
    let scene = parse(vox_file(&[[0, 0, 0, 1], [1, 0, 0, 2], [2, 0, 0, 3]], [3, 1, 1], &[(1, glass), (2, metal), (3, glow)]), "materials.vox");
    assert_eq!(scene.triangles, 30, "glass faces against solid voxels are hidden, solid faces behind glass are not");
    let glass = scene.materials.iter().find(|material| near(material.base[0], 1.0) && near(material.base[1], 0.0)).unwrap();
    assert!(near(glass.base[3], 0.75) && glass.alpha == Alpha::Blend && near(glass.roughness, 0.3));
    let metal = scene.materials.iter().find(|material| near(material.base[2], 1.0)).unwrap();
    assert!(near(metal.metallic, 0.8));
    let glow = scene.materials.iter().find(|material| near(material.base[1], 1.0) && near(material.base[0], 0.0)).unwrap();
    assert!(near(glow.emissive[1], 8.0), "{:?}", glow.emissive);
}

#[test]
fn vox_fixture_and_errors() {
    let house = common::fixture("house.vox");
    assert_eq!(house.triangles, 232);
    assert!(!fail(b"VOX \x96\0\0\0".to_vec(), "a.vox").is_empty());
    assert!(fail(vox_file(&[], [1, 1, 1], &[]), "empty.vox").contains("nothing in it"));
    let _ = parse(vox_file(&[[5, 5, 5, 1], [0, 0, 0, 1]], [1, 1, 1], &[]), "outside.vox");
}

fn bbmodel(format: &str, elements: serde_json::Value, outliner: serde_json::Value, textures: serde_json::Value) -> String {
    serde_json::json!({
        "meta": { "format_version": "4.10", "model_format": format, "box_uv": false },
        "resolution": { "width": 16, "height": 16 },
        "elements": elements,
        "outliner": outliner,
        "textures": textures,
    })
    .to_string()
}

#[test]
fn bbmodel_cubes_groups_and_textures() {
    let png = common::solid_png(16, 16, [9, 9, 9, 255]);
    let source = format!("data:image/png;base64,{}", common::base64(&png));
    let cube = |uuid: &str, from: [f32; 3], to: [f32; 3]| serde_json::json!({ "uuid": uuid, "type": "cube", "from": from, "to": to, "origin": [0, 0, 0], "faces": { "north": { "uv": [0, 0, 16, 16], "texture": 0 }, "south": { "uv": [0, 0, 16, 16], "texture": 0 }, "east": { "uv": [0, 0, 16, 16], "texture": 0 }, "west": { "uv": [0, 0, 16, 16], "texture": 0 }, "up": { "uv": [0, 0, 16, 16], "texture": null }, "down": { "uv": [0, 0, 16, 16], "texture": 0, "enabled": false } } });
    let elements = serde_json::json!([cube("a", [0.0, 0.0, 0.0], [16.0, 16.0, 16.0]), cube("b", [0.0, 0.0, 0.0], [16.0, 16.0, 16.0]), { "uuid": "c", "type": "cube", "from": [0, 0, 0], "to": [16, 16, 16], "visibility": false }]);
    let outliner = serde_json::json!([{ "name": "group", "uuid": "g", "origin": [0, 0, 0], "rotation": [0, 90, 0], "children": ["a"] }, "b", "c"]);
    let textures = serde_json::json!([{ "name": "skin.png", "uuid": "t", "source": source, "render_mode": "emissive", "render_sides": "front" }]);
    let scene = parse(bbmodel("free", elements, outliner, textures), "thing.bbmodel");
    assert_eq!(scene.triangles, 16, "skipped and disabled faces and hidden cubes make nothing");
    assert!(near3(scene.low, [-1.0, 0.0, -1.0]) && near3(scene.high, [0.0, 1.0, 1.0]), "the group turns its cube: {:?} {:?}", scene.low, scene.high);
    let material = &scene.materials[scene.batches[0].material];
    assert!(material.textures[BASE].is_some() && material.textures[EMISSIVE].is_some() && !material.double_sided);
    assert!(scene.textures[material.textures[BASE].unwrap().texture].sampling.nearest);
    assert!(scene.problems.is_empty(), "{:?}", scene.problems);
}

#[test]
fn cubes_with_negative_sizes_turn_inside_out() {
    let face = serde_json::json!({ "uv": [0, 0, 16, 16], "texture": "#all" });
    for flipped in 0..8 {
        let side = |low: bool| [0, 1, 2].map(|axis| if (flipped >> axis & 1 == 1) == low { 12 } else { 4 });
        let faces = serde_json::json!({ "north": face, "south": face, "east": face, "west": face, "up": face, "down": face });
        let java = serde_json::json!({ "elements": [{ "from": side(true), "to": side(false), "faces": faces }] }).to_string();
        let plain = ["north", "south", "east", "west", "up", "down"].map(|direction| (direction.to_string(), serde_json::json!({ "uv": [0, 0, 16, 16] })));
        let plain = serde_json::Value::Object(plain.into_iter().collect());
        let blockbench = bbmodel("java_block", serde_json::json!([{ "uuid": "a", "from": side(true), "to": side(false), "faces": plain }]), serde_json::json!(["a"]), serde_json::json!([]));
        for (name, text) in [("cube.json", java), ("cube.bbmodel", blockbench)] {
            let scene = parse(text, name);
            let middle = (scene.low + scene.high) / 2.0;
            let corners = corners(&scene);
            assert_eq!(corners.len(), 36, "{name} flipped {flipped:03b}");
            for triangle in corners.chunks(3) {
                let [a, b, c] = [0, 1, 2].map(|at| Vec3::from(triangle[at].position));
                let front = (b - a).cross(c - a).normalize();
                let outward = front.dot(a - middle) > 0.0;
                assert_eq!(outward, i32::count_ones(flipped) % 2 == 0, "{name} flipped {flipped:03b}: {front}");
                assert!(near3(front, triangle[0].normal), "{name} flipped {flipped:03b}: lit from {:?}, not {front}", triangle[0].normal);
            }
        }
    }
}

#[test]
fn bbmodel_animated_textures_play() {
    let source = format!("data:image/png;base64,{}", common::base64(&common::solid_png(16, 64, [9, 9, 9, 255])));
    let look = |format: &str, options: serde_json::Value| {
        let mut texture = serde_json::json!({ "name": "strip.png", "uuid": "t", "source": source, "uv_width": 16, "uv_height": 16 });
        texture.as_object_mut().unwrap().extend(options.as_object().unwrap().clone());
        let faces: serde_json::Map<String, serde_json::Value> = ["north", "east", "south", "west", "up", "down"].map(|side| (side.to_string(), serde_json::json!({ "uv": [0, 0, 16, 16], "texture": 0 }))).into_iter().collect();
        let elements = serde_json::json!([{ "uuid": "a", "from": [0, 0, 0], "to": [16, 16, 16], "faces": faces }]);
        let scene = parse(bbmodel(format, elements, serde_json::json!(["a"]), serde_json::json!([texture])), "strip.bbmodel");
        let material = &scene.materials[scene.batches[0].material];
        let lowest = common::points(&scene).iter().map(|point| point.uv0[1]).fold(0.0, f32::max);
        assert!(material.flipbook.is_empty() || near(lowest, 0.25), "{format} faces cover one frame, not {lowest}");
        let frames: Vec<(usize, f32)> = material.flipbook.iter().map(|(offset, seconds)| ((offset[1] * 4.0) as usize, *seconds)).collect();
        (frames, material.interpolate)
    };
    let order = |format: &str, options: serde_json::Value| look(format, options).0.into_iter().map(|(frame, _)| frame).collect::<Vec<_>>();
    for format in ["free", "bedrock", "bedrock_block", "java_block"] {
        assert_eq!(order(format, serde_json::json!({})), [0, 1, 2, 3], "{format}");
        assert_eq!(order(format, serde_json::json!({ "frame_order_type": "backwards" })), [3, 2, 1, 0], "{format}");
        assert_eq!(order(format, serde_json::json!({ "frame_order_type": "back_and_forth" })), [0, 1, 2, 3, 2, 1], "{format}");
        assert_eq!(order(format, serde_json::json!({ "frame_order_type": "custom", "frame_order": " 2 0  x 5" })), [2, 0, 1], "{format}");
        assert_eq!(order(format, serde_json::json!({ "frame_order_type": "custom", "frame_order": "" })), [0, 1, 2, 3], "{format}");
    }
    assert!(order("optifine_entity", serde_json::json!({})).is_empty());
    assert!(order("free", serde_json::json!({ "uv_height": 64 })).is_empty(), "a texture as tall as its uv size is one picture");

    let same = |frames: &[(usize, f32)], seconds: f32| frames.iter().all(|(_, found)| near(*found, seconds));
    assert!(same(&look("free", serde_json::json!({ "frame_time": 9 })).0, 1.0 / 7.0));
    assert!(same(&look("free", serde_json::json!({ "fps": 20 })).0, 0.05));
    assert!(same(&look("java_block", serde_json::json!({ "fps": 20, "frame_time": 4 })).0, 0.2));
    let timed = look("java_block", serde_json::json!({ "frame_time": 2, "frame_order_type": "custom", "frame_order": "0:10 3" })).0;
    assert!(timed[0].0 == 0 && near(timed[0].1, 0.5) && timed[1].0 == 3 && near(timed[1].1, 0.1), "{timed:?}");
    assert!(look("java_block", serde_json::json!({ "frame_interpolate": true })).1);
    assert!(!look("free", serde_json::json!({ "frame_interpolate": true })).1);
}

#[test]
fn bbmodel_untextured_faces_get_marker_colours_and_missing_textures_are_reported() {
    let elements = serde_json::json!([{ "uuid": "a", "from": [0, 0, 0], "to": [8, 8, 8], "color": 1 }, { "uuid": "b", "from": [8, 0, 0], "to": [16, 8, 8], "color": 1, "faces": { "north": { "texture": 0 } } }]);
    let scene = parse(bbmodel("java_block", elements, serde_json::json!(["a", "b"]), serde_json::json!([{ "name": "lost.png" }])), "plain.bbmodel");
    assert_eq!(scene.triangles, 24);
    assert!(scene.materials.iter().any(|material| near(material.base[0], 1.0) && material.base[1] > 0.9 && !material.double_sided), "java blocks are single sided");
    assert!(scene.problems.iter().any(|problem| problem.contains("lost.png")), "{:?}", scene.problems);
    let linked = Folder::new("bbmodel-linked");
    linked.write("tex/skin.png", common::solid_png(16, 16, [1, 1, 1, 255]));
    linked.write("m.bbmodel", bbmodel("free", serde_json::json!([{ "uuid": "a", "from": [0, 0, 0], "to": [16, 16, 16], "faces": { "north": { "texture": 0 } } }]), serde_json::json!(["a"]), serde_json::json!([{ "name": "skin.png", "relative_path": "tex/skin.png" }])));
    let scene = linked.open("m.bbmodel");
    assert!(scene.problems.is_empty(), "{:?}", scene.problems);
    assert!(scene.files.iter().any(|path| path.ends_with("skin.png")));
}

#[test]
fn bbmodel_box_uv_meshes_and_rotation() {
    let elements = serde_json::json!([
        { "uuid": "a", "from": [0, 0, 0], "to": [4, 4, 4], "box_uv": true, "uv_offset": [0, 0], "rotation": [0, 0, 45], "origin": [2, 2, 2], "inflate": 1 },
        { "uuid": "m", "type": "mesh", "origin": [0, 0, 0], "vertices": { "p": [0, 0, 0], "q": [16, 0, 0], "r": [16, 16, 0], "s": [0, 16, 0] }, "faces": { "f": { "vertices": ["p", "q", "r", "s"], "uv": { "p": [0, 0], "q": [16, 0], "r": [16, 16], "s": [0, 16] } }, "t": { "vertices": ["p", "q", "r"] } } }
    ]);
    let scene = parse(bbmodel("free", elements, serde_json::json!(["a", "m"]), serde_json::json!([])), "mixed.bbmodel");
    assert_eq!(scene.triangles, 12 + 3);
    let wide = 6.0 * std::f32::consts::SQRT_2 / 16.0;
    assert!(scene.high.y >= wide / 2.0 + 2.0 / 16.0 - 1e-3, "inflated and turned cubes grow: {:?}", scene.high);
}

#[test]
fn broken_bbmodel_fails() {
    assert!(fail("<lz>abc", "a.bbmodel").contains("compressed"));
    assert!(fail("{", "b.bbmodel").contains("not valid JSON"));
    assert!(fail("{\"name\": 1}", "c.bbmodel").contains("not a Blockbench project"));
    assert!(fail("{\"meta\": {\"model_format\": \"skin\"}, \"skin_model\": \"x\"}", "d.bbmodel").contains("skin"));
    assert!(fail("{\"meta\": {\"model_format\": \"free\"}}", "e.bbmodel").contains("nothing in it"));
    let deep = (0..80).fold(serde_json::json!("a"), |inner, _| serde_json::json!({ "uuid": "x", "children": [inner] }));
    let text = bbmodel("free", serde_json::json!([{ "uuid": "a", "from": [0, 0, 0], "to": [1, 1, 1] }]), serde_json::json!([deep]), serde_json::json!([]));
    let error = fail(text, "f.bbmodel");
    assert!(error.contains("nested too deeply") || error.contains("JSON"), "{error}");
    assert_eq!(common::fixture("box.bbmodel").triangles, 24);
}

#[test]
fn fbx_fixture_animations() {
    let scene = common::fixture("moving.fbx");
    let clips: Vec<(&str, f32)> = scene.rig.clips.iter().map(|clip| (clip.name.as_str(), clip.duration)).collect();
    assert_eq!(clips.iter().map(|clip| clip.0).collect::<Vec<_>>(), ["ArmatureAction", "CubeAction", "CubeAction"]);
    assert!(clips.iter().all(|clip| (clip.1 - 2.4583333).abs() < 1e-3));
    assert_eq!(scene.rig.skins.len(), 1);
    assert!(scene.problems.is_empty(), "{:?}", scene.problems);
    assert!(scene.batches.iter().any(|batch| matches!(batch.motion, Motion::Skin(_))));
}

const FBX: &str = r#"; FBX 7.4.0 project file
FBXHeaderExtension:  {
	FBXHeaderVersion: 1003
	FBXVersion: 7400
}
GlobalSettings:  {
	Version: 1000
	Properties70:  {
		P: "UpAxis", "int", "Integer", "",1
		P: "UpAxisSign", "int", "Integer", "",1
		P: "FrontAxis", "int", "Integer", "",2
		P: "FrontAxisSign", "int", "Integer", "",1
		P: "CoordAxis", "int", "Integer", "",0
		P: "CoordAxisSign", "int", "Integer", "",1
		P: "UnitScaleFactor", "double", "Number", "",100
	}
}
Objects:  {
	Geometry: 1000, "Geometry::tri", "Mesh" {
		Vertices: *9 {
			a: 0,0,0,1,0,0,0,1,0
		}
		PolygonVertexIndex: *3 {
			a: 0,1,-3
		}
		LayerElementMaterial: 0 {
			Version: 101
			Name: ""
			MappingInformationType: "AllSame"
			ReferenceInformationType: "IndexToDirect"
			Materials: *1 {
				a: 0
			}
		}
		Layer: 0 {
			Version: 100
			LayerElement:  {
				Type: "LayerElementMaterial"
				TypedIndex: 0
			}
		}
	}
	Model: 2000, "Model::tri", "Mesh" {
		Version: 232
		Properties70:  {
			P: "Lcl Translation", "Lcl Translation", "", "A",5,0,0
		}
	}
	Material: 3000, "Material::red", "" {
		Version: 102
		ShadingModel: "phong"
		Properties70:  {
			P: "DiffuseColor", "Color", "", "A",1,0,0
		}
	}
	Texture: 4000, "Texture::lost", "" {
		Type: "TextureVideoClip"
		Version: 202
		TextureName: "Texture::lost"
		FileName: "C:/nowhere/lost.png"
		RelativeFilename: "lost.png"
	}
	AnimationStack: 5000, "AnimStack::Take|Slide", "" {
		Properties70:  {
			P: "LocalStop", "KTime", "Time", "",46186158000
		}
	}
	AnimationLayer: 5001, "AnimLayer::Base", "" {
	}
	AnimationCurveNode: 5002, "AnimCurveNode::T", "" {
		Properties70:  {
			P: "d|X", "Number", "", "A",5
			P: "d|Y", "Number", "", "A",0
			P: "d|Z", "Number", "", "A",0
		}
	}
	AnimationCurve: 5003, "AnimCurve::", "" {
		Default: 0
		KeyVer: 4009
		KeyTime: *2 {
			a: 0,46186158000
		}
		KeyValueFloat: *2 {
			a: 5,15
		}
		KeyAttrFlags: *1 {
			a: 24836
		}
		KeyAttrDataFloat: *4 {
			a: 0,0,218434821,0
		}
		KeyAttrRefCount: *1 {
			a: 2
		}
	}
}
Connections:  {
	C: "OO",2000,0
	C: "OO",1000,2000
	C: "OO",3000,2000
	C: "OP",4000,3000, "DiffuseColor"
	C: "OO",5001,5000
	C: "OO",5002,5001
	C: "OP",5002,2000, "Lcl Translation"
	C: "OP",5003,5002, "d|X"
}
"#;

#[test]
fn ascii_fbx_meshes_materials_and_curves() {
    let scene = parse(FBX, "slide.fbx");
    assert_eq!(scene.triangles, 1);
    assert!(near3(scene.low, [5.0, 0.0, 0.0]) && near3(scene.high, [6.0, 1.0, 0.0]), "{:?} {:?}", scene.low, scene.high);
    assert_eq!(scene.problems, ["Texture 1 is missing: \"lost.png\" could not be found"]);
    assert!(scene.materials[0].textures[BASE].is_none());
    assert_eq!(scene.materials[0].base, [1.0; 4], "a texture replaces the diffuse colour even when it is missing");
    assert_eq!(scene.rig.clips.len(), 1);
    assert_eq!((scene.rig.clips[0].name.as_str(), scene.rig.clips[0].duration), ("Slide", 1.0));
    let at = |time: f32| scene.rig.pose(Some((0, time))).globals.last().unwrap().w_axis.truncate();
    assert!(near3(at(0.0), [5.0, 0.0, 0.0]) && near3(at(0.5), [10.0, 0.0, 0.0]) && near3(at(1.0), [15.0, 0.0, 0.0]));
    assert!(scene.batches.iter().all(|batch| matches!(batch.motion, Motion::Node(_))));
}

#[test]
fn ascii_fbx_colours_and_units() {
    let plain = FBX.replace("\tC: \"OP\",4000,3000, \"DiffuseColor\"\n", "").replace("\"A\",1,0,0", "\"A\",0.5,0.5,0.5");
    let scene = parse(plain.clone(), "grey.fbx");
    assert!(scene.problems.is_empty(), "{:?}", scene.problems);
    assert!((scene.materials[0].base[0] - 0.2140).abs() < 1e-3, "phong colours are sRGB: {:?}", scene.materials[0].base);
    let centimetres = plain.replace("\"Number\", \"\",100", "\"Number\", \"\",1");
    let small = parse(centimetres, "small.fbx");
    assert!(near3(small.high - small.low, [0.01, 0.01, 0.0]), "{:?} {:?}", small.low, small.high);
    let z_up = plain.replace("\"UpAxis\", \"int\", \"Integer\", \"\",1", "\"UpAxis\", \"int\", \"Integer\", \"\",2").replace("\"FrontAxis\", \"int\", \"Integer\", \"\",2", "\"FrontAxis\", \"int\", \"Integer\", \"\",1");
    let turned = parse(z_up, "zup.fbx");
    assert!(near(turned.high.y - turned.low.y, 0.0), "a z up file is stood up: {:?} {:?}", turned.low, turned.high);
}

#[test]
fn broken_fbx_fails() {
    let cut = FBX.as_bytes()[..FBX.len() / 3].to_vec();
    let _ = std::panic::catch_unwind(|| focusviewer::scene::Scene::parse(cut, None)).expect("cut FBX files must not panic");
    assert!(!fail(b"Kaydara FBX Binary  \0\x1a\0".to_vec(), "binary.fbx").is_empty());
}
