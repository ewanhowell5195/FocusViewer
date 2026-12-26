mod common;

use common::{Folder, colors, fail, line_count, near, near3, parse, png, point_count, points, size};
use focusviewer::scene::{Alpha, Scene, Topology};
use glam::Vec3;

fn linear(value: f32) -> f32 {
    if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
}

const TETRA: &str = "solid tetra
facet normal 0 0 0
outer loop
vertex 0 0 0
vertex 1 0 0
vertex 0 1 0
endloop
endfacet
facet normal 0 0 0
outer loop
vertex 0 0 0
vertex 0 0 1
vertex 1 0 0
endloop
endfacet
facet normal 0 0 0
outer loop
vertex 0 0 0
vertex 0 1 0
vertex 0 0 1
endloop
endfacet
facet normal 0 0 0
outer loop
vertex 1 0 0
vertex 0 0 1
vertex 0 1 0
endloop
endfacet
endsolid tetra
";

fn binary_stl(header: &[u8], facets: &[([[f32; 3]; 3], u16)]) -> Vec<u8> {
    let mut out = header.to_vec();
    out.resize(80, b' ');
    out.extend((facets.len() as u32).to_le_bytes());
    for (corners, flags) in facets {
        out.extend([0u8; 12]);
        for corner in corners {
            for value in corner {
                out.extend(value.to_le_bytes());
            }
        }
        out.extend(flags.to_le_bytes());
    }
    out
}

const TETRA_FACES: [[[f32; 3]; 3]; 4] = [
    [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
    [[0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]],
    [[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]],
];

#[test]
fn ascii_stl_is_z_up_with_flat_faces() {
    let scene = parse(TETRA, "tetra.stl");
    assert_eq!(scene.triangles, 4);
    assert_eq!(scene.vertices, 12);
    assert!(near3(scene.low, [0.0, 0.0, -1.0]) && near3(scene.high, [1.0, 1.0, 0.0]), "{:?} {:?}", scene.low, scene.high);
    assert!(points(&scene).iter().any(|vertex| near3(vertex.normal, [0.0, 1.0, 0.0])));
    let material = &scene.materials[scene.batches[0].material];
    assert!(near(material.base[0], 0.55) && material.double_sided && material.alpha == Alpha::Opaque);
    assert!(scene.problems.is_empty());
}

#[test]
fn binary_stl_matches_ascii() {
    let facets: Vec<_> = TETRA_FACES.iter().map(|corners| (*corners, 0)).collect();
    let binary = parse(binary_stl(b"binary", &facets), "tetra.stl");
    let ascii = parse(TETRA, "tetra.stl");
    assert_eq!((binary.triangles, binary.low, binary.high), (ascii.triangles, ascii.low, ascii.high));
    let named = parse(binary_stl(b"solid but really binary", &facets), "tetra.stl");
    assert_eq!(named.triangles, 4);
    let unnamed = parse(binary_stl(b"no extension", &facets), "tetra.bin");
    assert_eq!(unnamed.triangles, 4);
}

#[test]
fn binary_stl_face_colours() {
    let red = 31u16;
    let facets = [(TETRA_FACES[0], red), (TETRA_FACES[1], 31 << 10), (TETRA_FACES[2], 0x8000), (TETRA_FACES[3], 0x8000)];
    let mut header = b"COLOR=".to_vec();
    header.extend([0, 255, 0, 255]);
    let scene = parse(binary_stl(&header, &facets), "painted.stl");
    let found = colors(&scene);
    let has = |rgb: [f32; 3]| found.iter().any(|color| (0..3).all(|i| (color[i] - rgb[i]).abs() < 1e-3));
    assert!(has([1.0, 0.0, 0.0]) && has([0.0, 0.0, 1.0]) && has([0.0, 1.0, 0.0]), "{found:?}");
    assert!(near(scene.materials[scene.batches[0].material].base[0], 1.0));
    let plain = parse(binary_stl(b"plain", &facets), "plain.stl");
    assert!(colors(&plain).iter().all(|color| *color == [1.0; 4]));
}

#[test]
fn broken_stl_fails() {
    assert!(fail("", "empty.stl").contains("cut short"));
    assert!(fail("solid nothing\nendsolid", "empty.stl").contains("nothing in it"));
    assert!(fail("solid x\nvertex 1 2 3\nvertex 1 2\n", "short.stl").contains("nothing in it"));
    assert!(fail("solid x\nvertex a b c\nvertex d e f\nvertex g h i\n", "nan.stl").contains("not valid"));
    let mut cut = binary_stl(b"x", &[(TETRA_FACES[0], 0), (TETRA_FACES[1], 0)]);
    cut.truncate(84 + 20);
    let _ = fail(cut, "cut.stl");
}

const PLY_HEADER: &str = "ply
format ascii 1.0
comment made by hand
element vertex 4
property float x
property float y
property float z
property uchar red
property uchar green
property uchar blue
element face 1
property list uchar int vertex_indices
end_header
";

#[test]
fn ascii_ply_quad_with_vertex_colours() {
    let text = format!("{PLY_HEADER}0 0 0 255 0 0\n1 0 0 0 255 0\n1 1 0 0 0 255\n0 1 0 255 255 255\n4 0 1 2 3\n");
    let scene = parse(text, "quad.ply");
    assert_eq!(scene.triangles, 2);
    assert!(near3(scene.low, [0.0, 0.0, 0.0]) && near3(scene.high, [1.0, 1.0, 0.0]), "ply has no axis change");
    let found = colors(&scene);
    assert!(found.iter().any(|color| near(color[0], 1.0) && near(color[1], 0.0)));
    assert!(found.iter().any(|color| near(color[2], 1.0) && near(color[0], 0.0)));
    assert!(near(scene.materials[scene.batches[0].material].base[0], 1.0));
}

fn binary_ply(big: bool) -> Vec<u8> {
    let name = if big { "binary_big_endian" } else { "binary_little_endian" };
    let mut out = format!("ply\nformat {name} 1.0\nelement vertex 3\nproperty float x\nproperty float y\nproperty double z\nelement face 1\nproperty list uchar uint vertex_indices\nend_header\n").into_bytes();
    for [x, y, z] in [[0.0f32, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 3.0, 1.0]] {
        if big {
            out.extend(x.to_be_bytes());
            out.extend(y.to_be_bytes());
            out.extend((z as f64).to_be_bytes());
        } else {
            out.extend(x.to_le_bytes());
            out.extend(y.to_le_bytes());
            out.extend((z as f64).to_le_bytes());
        }
    }
    out.push(3);
    for index in [0u32, 1, 2] {
        out.extend(if big { index.to_be_bytes() } else { index.to_le_bytes() });
    }
    out
}

#[test]
fn binary_ply_in_both_byte_orders() {
    let little = parse(binary_ply(false), "little.ply");
    let big = parse(binary_ply(true), "big.ply");
    assert_eq!(little.triangles, 1);
    assert!(near3(little.high, [2.0, 3.0, 1.0]));
    assert_eq!((little.low, little.high), (big.low, big.high));
    let mut cut = binary_ply(false);
    cut.truncate(cut.len() - 3);
    assert!(fail(cut, "cut.ply").contains("cut short"));
}

#[test]
fn ply_without_faces_is_a_point_cloud() {
    let text = "ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\nproperty float intensity\nend_header\n0 0 0 0.5\n1 0 0 1\n0 1 0 0\n";
    let scene = parse(text, "cloud.ply");
    assert_eq!(scene.triangles, 0);
    assert_eq!(point_count(&scene), 3);
    assert!(scene.batches.iter().all(|batch| batch.topology == Topology::Points));
    assert!(colors(&scene).iter().any(|color| near(color[0], linear(0.5 / 1.0)) || near(color[0], 0.5)));
}

#[test]
fn ply_keeps_given_normals() {
    let text = "ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\nproperty float nx\nproperty float ny\nproperty float nz\nelement face 1\nproperty list uchar int vertex_indices\nend_header\n0 0 0 0 0 -1\n1 0 0 0 0 -1\n0 1 0 0 0 -1\n3 0 1 2\n";
    let scene = parse(text, "normals.ply");
    assert!(points(&scene).iter().all(|vertex| near3(vertex.normal, [0.0, 0.0, -1.0])));
}

#[test]
fn ply_face_colours_strips_and_unknown_elements() {
    let text = "ply\nformat ascii 1.0\nelement vertex 4\nproperty float x\nproperty float y\nproperty float z\nelement material 1\nproperty uchar thing\nelement face 2\nproperty list uchar int vertex_indices\nproperty uchar red\nproperty uchar green\nproperty uchar blue\nend_header\n0 0 0\n1 0 0\n1 1 0\n0 1 0\n9\n3 0 1 2 255 0 0\n3 0 2 3 0 0 255\n";
    let scene = parse(text, "faces.ply");
    assert_eq!(scene.triangles, 2);
    let found = colors(&scene);
    assert!(found.iter().any(|color| near(color[0], 1.0) && near(color[2], 0.0)));
    assert!(found.iter().any(|color| near(color[2], 1.0) && near(color[0], 0.0)));
    let text = "ply\nformat ascii 1.0\nelement vertex 5\nproperty float x\nproperty float y\nproperty float z\nelement tristrips 1\nproperty list int int vertex_indices\nend_header\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n2 2 0\n6 0 1 2 3 -1 4\n";
    assert_eq!(parse(text, "strips.ply").triangles, 2);
}

#[test]
fn ply_splat_colours() {
    let text = "ply\nformat ascii 1.0\nelement vertex 2\nproperty float x\nproperty float y\nproperty float z\nproperty float f_dc_0\nproperty float f_dc_1\nproperty float f_dc_2\nend_header\n0 0 0 0 0 0\n1 1 1 0 0 0\n";
    let scene = parse(text, "splat.ply");
    assert_eq!(point_count(&scene), 2);
    assert!(colors(&scene).iter().all(|color| near(color[0], linear(0.5))));
}

#[test]
fn broken_ply_fails() {
    assert!(fail("ply\nformat ascii 1.0\nelement vertex 1\n", "open.ply").contains("no end"));
    assert!(fail("ply\nelement vertex 0\nend_header\n", "plain.ply").contains("no encoding"));
    assert!(fail("ply\nformat weird 1.0\nend_header\n", "weird.ply").contains("unknown encoding"));
    assert!(fail("ply\nformat ascii 1.0\nelement vertex 1\nproperty quad x\nend_header\n", "kind.ply").contains("unknown property type"));
    assert!(fail("ply\nformat ascii 1.0\nelement vertex 1\nproperty float a\nend_header\n1\n", "nowhere.ply").contains("no positions"));
    assert!(fail("ply\nformat ascii 1.0\nproperty float x\nend_header\n", "orphan.ply").contains("no element"));
    let text = "ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\nelement face 1\nproperty list uchar int vertex_indices\nend_header\n0 0 0\n1 0 0\n0 1 0\n3 0 1 7\n";
    assert!(fail(text, "outside.ply").contains("do not exist"));
    let text = "ply\nformat ascii 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\nend_header\n0 zero 0\n";
    assert!(fail(text, "word.ply").contains("not a number"));
}

#[test]
fn off_files() {
    let cube = common::fixture("cube.off");
    assert_eq!(cube.triangles, 12);
    assert!(near3(cube.low, [-1.0; 3]) && near3(cube.high, [1.0; 3]));
    let inline = parse("OFF 3 1 0\n# a comment\n0 0 0\n1 0 0\n0 1 0 # trailing\n3 0 1 2\n", "inline.off");
    assert_eq!(inline.triangles, 1);
    let headless = parse("3 1 0\n0 0 0\n1 0 0\n0 1 0\n3 0 1 2\n", "headless.off");
    assert_eq!(headless.triangles, 1);
    let normals = parse("NOFF\n3 1 0\n0 0 0 0 0 1\n1 0 0 0 0 1\n0 1 0 0 0 1\n3 0 1 2\n", "normals.off");
    assert!(colors(&normals).iter().all(|color| *color == [1.0; 4]));
}

#[test]
fn off_colours() {
    let whole = parse("COFF\n3 1 0\n0 0 0 255 0 0\n1 0 0 255 0 0\n0 1 0 255 0 0 128\n3 0 1 2\n", "whole.off");
    let found = colors(&whole);
    assert!(found.iter().all(|color| near(color[0], 1.0) && near(color[1], 0.0)), "{found:?}");
    assert!(found.iter().any(|color| (color[3] - 128.0 / 255.0).abs() < 1e-3));
    let fraction = parse("COFF\n3 1 0\n0 0 0 0.5 0.5 0.5\n1 0 0 0.5 0.5 0.5\n0 1 0 0.5 0.5 0.5\n3 0 1 2\n", "fraction.off");
    assert!(colors(&fraction).iter().all(|color| (color[0] - linear(0.5)).abs() < 1e-3));
    let faces = parse("OFF\n4 2 0\n0 0 0\n1 0 0\n1 1 0\n0 1 0\n3 0 1 2 0 0 255\n3 0 2 3 1.0 0.0 0.0\n", "faces.off");
    let found = colors(&faces);
    assert!(found.iter().any(|color| near(color[2], 1.0) && near(color[0], 0.0)));
    assert!(found.iter().any(|color| near(color[0], 1.0) && near(color[2], 0.0)));
}

#[test]
fn broken_off_fails() {
    assert!(fail("", "empty.off").contains("empty"));
    assert!(fail("4OFF\n1 0 0\n0 0 0 0\n", "four.off").contains("not supported"));
    assert!(fail("nOFF\n3\n", "n.off").contains("not supported"));
    assert!(fail("OFF\n3\n", "size.off").contains("how big"));
    assert!(fail("OFF\n3 1 0\n0 0 0\n1 0 0\n", "short.off").contains("cut short"));
    assert!(fail("OFF\n3 1 0\n0 0\n1 0 0\n0 1 0\n3 0 1 2\n", "flat.off").contains("no position"));
    assert!(fail("OFF\n3 1 0\n0 0 0\n1 0 0\n0 1 0\n3 0 1 9\n", "outside.off").contains("do not exist"));
    assert!(fail("OFF\n3 1 0\n0 0 0\n1 0 0\n0 1 0\n5 0 1 2\n", "face.off").contains("cut short"));
    assert!(fail("OFF\n3 0 0\n0 0 0\n1 0 0\n0 1 0\n", "faceless.off").contains("nothing in it"));
}

const QUAD_OBJ: &str = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nvn 0 0 1\nf 1/1/1 2/2/1 3/3/1 4/4/1\n";

#[test]
fn obj_geometry() {
    let scene = parse(QUAD_OBJ, "quad.obj");
    assert_eq!(scene.triangles, 2);
    assert!(near3(scene.low, [0.0; 3]) && near3(scene.high, [1.0, 1.0, 0.0]));
    assert!(points(&scene).iter().all(|vertex| near3(vertex.normal, [0.0, 0.0, 1.0])));
    assert!(near(scene.materials[scene.batches[0].material].base[0], 0.55));
    let folder = Folder::new("obj-uvs");
    folder.write("paint.png", png(1, 1, &[9, 9, 9, 255]));
    folder.write("paint.mtl", "newmtl paint\nmap_Kd paint.png\n");
    folder.write("quad.obj", format!("mtllib paint.mtl\nusemtl paint\n{QUAD_OBJ}"));
    let uvs: Vec<[f32; 2]> = points(&folder.open("quad.obj")).iter().map(|vertex| vertex.uv0).collect();
    assert!(uvs.contains(&[0.0, 1.0]) && uvs.contains(&[1.0, 0.0]), "obj uvs flip v: {uvs:?}");
    let lines = parse("v 0 0 0\nv 1 0 0\nv 1 1 0\nf 1 2 3\nl 1 3\n", "lines.obj");
    assert_eq!(lines.triangles, 1);
    assert_eq!(line_count(&lines), 1);
    let painted = parse("v 0 0 0 1 0 0\nv 1 0 0 1 0 0\nv 0 1 0 1 0 0\nf 1 2 3\n", "painted.obj");
    assert!(colors(&painted).iter().all(|color| near(color[0], 1.0) && near(color[1], 0.0)));
}

const FOLD: &str = "v 0 0 0\nv 0 1 0\nv 1 0 0\nv 0 0 1\n";

fn normals_at(scene: &Scene, position: [f32; 3]) -> Vec<Vec3> {
    let mut normals: Vec<Vec3> = points(scene).iter().filter(|vertex| near3(vertex.position, position)).map(|vertex| Vec3::from(vertex.normal)).collect();
    normals.dedup_by(|a, b| a.distance(*b) < 1e-3);
    normals
}

#[test]
fn obj_objects_can_share_one_list_of_points() {
    let points: String = (0..300).map(|index| format!("v {index} 0 0\nv {index} 1 0\nv {index} 0 1\n")).collect();
    let objects: String = (0..300).map(|index| format!("o part{index}\nusemtl m{}\nf {} {} {}\n", index % 3, index * 3 + 1, index * 3 + 2, index * 3 + 3)).collect();
    let scene = parse(points + &objects, "shared.obj");
    assert_eq!((scene.triangles, scene.vertices), (300, 900));
    assert!(near3(scene.low, [0.0; 3]) && near3(scene.high, [299.0, 1.0, 1.0]));
    assert_eq!(scene.batches.iter().map(|batch| batch.material).collect::<std::collections::BTreeSet<_>>().len(), 3);
}

#[test]
fn obj_smoothing_rounds_only_the_faces_it_covers() {
    let faces = "f 1 2 3\nf 1 4 2\n";
    let smooth = parse(format!("{FOLD}s 1\n{faces}"), "smooth.obj");
    assert_eq!(normals_at(&smooth, [0.0; 3]).len(), 1);
    for off in ["off", "0"] {
        let flat = parse(format!("{FOLD}s {off}\n{faces}"), "flat.obj");
        assert_eq!(normals_at(&flat, [0.0; 3]).len(), 2, "s {off}");
    }
}

#[test]
fn obj_makes_normals_only_where_they_are_missing() {
    let scene = parse(format!("{FOLD}vn 0 1 0\no given\nf 1//1 3//1 2//1\no made\nf 1 2 4\n"), "partly.obj");
    assert!(normals_at(&scene, [1.0, 0.0, 0.0]).iter().all(|normal| near3(*normal, [0.0, 1.0, 0.0])));
    assert!(normals_at(&scene, [0.0, 0.0, 1.0]).iter().all(|normal| near(normal.x.abs(), 1.0)));
}

#[test]
fn obj_texture_coordinates_survive_with_and_without_normals() {
    let folder = Folder::new("obj-uv-sizes");
    folder.write("paint.png", png(1, 1, &[9, 9, 9, 255]));
    folder.write("paint.mtl", "newmtl paint\nmap_Kd paint.png\n");
    for (first, exact) in [("0.25", true), ("0.3", false)] {
        folder.write("both.obj", format!("mtllib paint.mtl\nusemtl paint\n{FOLD}vn 0 0 1\nvt {first} 0.5\nvt 1 0\nvt 0 2\no given\nf 1/1/1 3/2/1 2/3/1\no made\nf 1/3 2/2 4/1\n"));
        let scene = folder.open("both.obj");
        assert!(scene.pieces.iter().all(|piece| piece.uvs.is_empty() == exact));
        let first: f32 = first.parse().unwrap();
        let mut uvs: Vec<[f32; 2]> = common::corners(&scene).iter().map(|vertex| vertex.uv0).collect();
        uvs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(uvs, [[0.0, -1.0], [0.0, -1.0], [first, 0.5], [first, 0.5], [1.0, 1.0], [1.0, 1.0]]);
    }
}

#[test]
fn obj_reads_zbrush_colours() {
    let scene = parse("v 0 0 0\nv 1 0 0\nv 0 1 0\n#MRGB ffff0000ffff0000ffff0000\nf 1 2 3\n", "sculpt.obj");
    assert!(colors(&scene).iter().all(|color| near(color[0], 1.0) && near(color[1], 0.0)));
}

#[test]
fn obj_faces_can_reach_points_far_apart() {
    let points: String = (0..70_000).map(|index| format!("v {index} {} 0\n", index % 2)).collect();
    let scene = parse(points + "f 1 2 3\nf 1 2 69999 70000\n", "far.obj");
    assert_eq!(scene.triangles, 3);
    let mut found: Vec<f32> = common::positions(&scene).iter().map(|point| point.x).collect();
    found.sort_by(f32::total_cmp);
    found.dedup();
    assert_eq!(found, [0.0, 1.0, 2.0, 69998.0, 69999.0]);
}

#[test]
fn obj_lines_run_on_after_a_backslash() {
    for end in ["\n", "\r\n"] {
        let scene = parse(format!("v 0 0 \\{end}0{end}v 1 0 0{end}v 1 1 0{end}v 0 1 0{end}f 1 2 \\{end}3 4{end}"), "continued.obj");
        assert_eq!(scene.triangles, 2);
    }
}

#[test]
fn obj_polylines_draw_every_segment() {
    let scene = parse("v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nl 1 2 3 4\nl 2 4\nl 1\n", "wire.obj");
    assert_eq!((scene.triangles, line_count(&scene)), (0, 4));
}

#[test]
fn obj_faces_before_the_first_material_use_it() {
    let scene = parse(format!("{FOLD}f 1 2 3\nusemtl a\nf 1 4 2\n"), "early.obj");
    assert_eq!((scene.triangles, scene.batches.len()), (2, 1));
}

#[test]
fn obj_skips_collision_and_lower_detail_meshes() {
    let text = "o box\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\no UCX_box\nv 0 0 5\nv 1 0 5\nv 0 1 5\nf 4 5 6\no rock_LOD0\nv 0 0 0\nv 2 0 0\nv 0 2 0\nf 7 8 9\no rock_LOD1\nv 0 0 -9\nv 1 0 -9\nv 0 1 -9\nf 10 11 12\n";
    let scene = parse(text, "choosy.obj");
    assert_eq!(scene.triangles, 2);
    assert!(near(scene.high.z, 0.0) && near(scene.low.z, 0.0));
    let only = parse("o UCX_box\nv 0 0 5\nv 1 0 5\nv 0 1 5\nf 1 2 3\n", "only.obj");
    assert_eq!(only.triangles, 1, "collision meshes still show when nothing else is there");
}

#[test]
fn obj_materials_and_textures_resolve_beside_the_file() {
    let folder = Folder::new("obj-materials");
    folder.write("m.mtl", "newmtl red\nKd 1 0 0\nd 0.5\nnewmtl grey\nKd 0.5 0.5 0.5\nnewmtl pic\nKd 1 1 1\nmap_Kd pic.png\nnewmtl lost\nmap_Kd lost.png\n");
    folder.write("textures/pic.png", common::solid_png(2, 2, [0, 255, 0, 255]));
    let mut text = String::from("mtllib m.mtl\n");
    for (index, name) in ["red", "grey", "pic", "lost"].iter().enumerate() {
        let z = index as f32;
        text += &format!("v 0 0 {z}\nv 1 0 {z}\nv 0 1 {z}\nvt 0 0\nusemtl {name}\nf -3/-1 -2/-1 -1/-1\n");
    }
    folder.write("thing.obj", &text);
    let scene = folder.open("thing.obj");
    assert_eq!(scene.triangles, 4);
    let find = |test: &dyn Fn(&focusviewer::scene::Material) -> bool| scene.materials.iter().any(test);
    assert!(find(&|material| near(material.base[0], 1.0) && near(material.base[1], 0.0) && near(material.base[3], 0.5) && material.alpha == Alpha::Blend));
    assert!(find(&|material| near(material.base[0], linear(0.5))));
    let textured: Vec<_> = scene.materials.iter().filter_map(|material| material.textures[focusviewer::scene::BASE]).collect();
    assert_eq!(textured.len(), 1);
    let image = scene.images[scene.textures[textured[0].texture].image].as_ref().unwrap();
    assert_eq!((image.width, &image.rgba[..4]), (2, &[0, 255, 0, 255][..]));
    assert!(scene.textures[textured[0].texture].srgb);
    assert_eq!(scene.problems.len(), 1, "{:?}", scene.problems);
    assert!(scene.problems[0].contains("lost.png"));
    let names: Vec<String> = scene.files.iter().map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert!(names.contains(&"thing.obj".into()) && names.contains(&"m.mtl".into()) && names.contains(&"pic.png".into()), "{names:?}");
}

#[test]
fn obj_blender_colours_are_already_linear() {
    let folder = Folder::new("obj-blender");
    folder.write("b.mtl", "# Blender 4.2 MTL File\nnewmtl grey\nKd 0.5 0.5 0.5\n");
    folder.write("b.obj", "# Blender 4.2\nmtllib b.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nusemtl grey\nf 1 2 3\n");
    let scene = folder.open("b.obj");
    assert!(near(scene.materials[scene.batches[0].material].base[0], 0.5));
}

#[test]
fn a_model_opens_as_one_swatch_per_material_it_uses() {
    let folder = Folder::new("obj-swatches");
    folder.write("s.mtl", "newmtl red\nKd 1 0 0\nnewmtl spare\nKd 0 1 0\nnewmtl blue\nKd 0 0 1\n");
    folder.write("s.obj", "mtllib s.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nv 0 0 5\nusemtl blue\nf 1 2 3\nusemtl red\nf 1 2 4\nf 2 3 4\n");
    let scene = Scene::open_swatches(&folder.path("s.obj")).unwrap();
    assert_eq!(scene.swatches, ["blue", "red"]);
    assert_eq!(scene.materials.len(), 2);
    assert!(near(scene.materials[0].base[2], 1.0) && near(scene.materials[1].base[0], 1.0));
    assert_eq!(scene.triangles, 24);
    assert!(scene.rig.clips.is_empty());
    let mut cells: Vec<usize> = scene.batches.iter().map(|batch| batch.material).collect();
    cells.dedup();
    assert_eq!(cells, [0, 1]);
    assert_eq!(Scene::open_swatches(&folder.path("s.mtl")).unwrap().swatches, ["red", "spare", "blue"]);
}

#[test]
fn obj_missing_material_library_is_a_problem() {
    let folder = Folder::new("obj-missing-library");
    folder.write("a.obj", "mtllib nope.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nusemtl x\nf 1 2 3\n");
    let scene = folder.open("a.obj");
    assert_eq!(scene.triangles, 1);
    assert!(scene.problems.iter().any(|problem| problem.contains("materials file") && problem.contains("nope.mtl")), "{:?}", scene.problems);
}

#[test]
fn obj_opacity_maps_make_a_blended_texture() {
    let folder = Folder::new("obj-opacity");
    folder.write("o.mtl", "newmtl leaf\nKd 1 1 1\nmap_Kd colour.png\nmap_d mask.png\n");
    folder.write("colour.png", common::solid_png(2, 2, [200, 100, 50, 255]));
    folder.write("mask.png", common::png(1, 1, &[255, 255, 255, 128]));
    folder.write("o.obj", "mtllib o.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nusemtl leaf\nf 1/1 2/1 3/1\n");
    let scene = folder.open("o.obj");
    let material = &scene.materials[scene.batches[0].material];
    assert_eq!(material.alpha, Alpha::Blend);
    let slot = material.textures[focusviewer::scene::BASE].unwrap();
    let image = scene.images[scene.textures[slot.texture].image].as_ref().unwrap();
    assert_eq!(&image.rgba[..4], &[200, 100, 50, 128]);
}

#[test]
fn material_library_alone_shows_swatches() {
    let scene = common::fixture("tex.mtl");
    assert_eq!(scene.swatches, (0..10).map(|index| format!("m{index}")).collect::<Vec<_>>());
    assert_eq!(scene.triangles, 120);
    assert_eq!(scene.images.iter().flatten().count(), 10, "{:?}", scene.problems);
    let scene = parse("newmtl a\nKd 1 0 0\nnewmtl b\nnewmtl a\n", "dupes.mtl");
    assert_eq!(scene.swatches, ["a", "b"]);
    assert_eq!(scene.triangles, 24);
    assert!(fail("# nothing\n", "none.mtl").contains("no materials"));
}

#[test]
fn obj_without_faces_fails() {
    let _ = fail("v 0 0 0\nv 1 0 0\n", "bare.obj");
    let _ = fail("", "empty.obj");
    let _ = fail("\u{0}\u{1}\u{2}garbage", "junk.obj");
}

#[test]
fn every_format_rejects_garbage_without_panicking() {
    let garbage: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    for format in focusviewer::formats::FORMATS {
        for bytes in [Vec::new(), garbage.clone(), b"{}".to_vec(), b"<xml/>".to_vec(), b"PK\x03\x04broken".to_vec()] {
            let path = common::nowhere(&format!("junk.{}", format.extension));
            let outcome = std::panic::catch_unwind(|| focusviewer::scene::Scene::parse(bytes.clone(), Some(&path)));
            let headerless = format.extension == "stl" && bytes.len() > 84;
            assert!(matches!(outcome, Ok(Err(_))) || (headerless && matches!(outcome, Ok(Ok(_)))), ".{} with {} bytes did not fail cleanly", format.extension, bytes.len());
        }
    }
    let outcome = std::panic::catch_unwind(|| focusviewer::scene::Scene::parse(garbage.clone(), None));
    assert!(matches!(outcome, Ok(Err(_))));
}

#[test]
fn unknown_extensions_are_not_models() {
    assert!(focusviewer::formats::is_model(std::path::Path::new("a/b/thing.GLB")));
    assert!(focusviewer::formats::is_model(std::path::Path::new("x.jpm")));
    assert!(!focusviewer::formats::is_model(std::path::Path::new("x.png")));
    assert!(!focusviewer::formats::is_model(std::path::Path::new("glb")));
    assert!(fail("hello", "thing.txt").contains("not a kind of model"));
    assert_eq!(parse(TETRA, "tetra.txt").triangles, 4);
    assert!(near3(size(&parse(TETRA, "tetra")), Vec3::ONE));
}
