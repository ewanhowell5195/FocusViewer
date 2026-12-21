mod common;

use common::{Folder, colors, fail, line_count, near, near3, parse, point_count};
use focusviewer::scene::{Alpha, BASE, Motion, OCCLUSION};
use std::io::Write;

const QUAD: &str = r#"
    def Mesh "Quad"
    {
        int[] faceVertexCounts = [4, 3]
        int[] faceVertexIndices = [0, 1, 2, 3, 0, 2, 4]
        point3f[] points = [(0, 0, 0), (100, 0, 0), (100, 100, 0), (0, 100, 0), (50, 50, 100)]
    }
"#;

fn stage(header: &str, body: &str) -> String {
    format!("#usda 1.0\n(\n{header}\n)\n{body}\n")
}

#[test]
fn units_default_to_centimetres_and_axes_follow_the_stage() {
    let plain = parse(stage("", QUAD), "plain.usda");
    assert_eq!(plain.triangles, 3);
    assert!(near3(plain.low, [0.0, 0.0, 0.0]) && near3(plain.high, [1.0, 1.0, 1.0]), "{:?} {:?}", plain.low, plain.high);
    let metres = parse(stage("    metersPerUnit = 0.5\n    upAxis = \"Z\"", QUAD), "metres.usda");
    assert!(near3(metres.low, [0.0, 0.0, -50.0]) && near3(metres.high, [50.0, 50.0, 0.0]), "{:?} {:?}", metres.low, metres.high);
    let sideways = parse(stage("    metersPerUnit = 1\n    upAxis = \"X\"", QUAD), "x.usda");
    assert!(near3(sideways.low, [-100.0, 0.0, 0.0]) && near3(sideways.high, [0.0, 100.0, 100.0]), "{:?} {:?}", sideways.low, sideways.high);
}

#[test]
fn display_colours_opacity_and_hidden_prims() {
    let body = r#"
def Xform "W"
{
    def Mesh "Painted"
    {
        int[] faceVertexCounts = [3]
        int[] faceVertexIndices = [0, 1, 2]
        point3f[] points = [(0, 0, 0), (1, 0, 0), (0, 1, 0)]
        color3f[] primvars:displayColor = [(1, 0, 0), (0, 1, 0), (0, 0, 1)] (
            interpolation = "vertex"
        )
    }
    def Mesh "Clear"
    {
        int[] faceVertexCounts = [3]
        int[] faceVertexIndices = [0, 1, 2]
        point3f[] points = [(0, 0, 1), (1, 0, 1), (0, 1, 1)]
        color3f[] primvars:displayColor = [(1, 1, 0)]
        float[] primvars:displayOpacity = [0.25]
    }
    def Cube "Hidden"
    {
        token visibility = "invisible"
        double size = 50
    }
    def Cube "Guide"
    {
        uniform token purpose = "guide"
        double size = 50
    }
    def Cube "Proxy"
    {
        uniform token purpose = "proxy"
        double size = 50
    }
    def Xform "Gone"
    {
        token visibility = "invisible"
        def Cube "Child"
        {
            double size = 50
        }
    }
}
"#;
    let scene = parse(stage("    metersPerUnit = 1", body), "paint.usda");
    assert_eq!(scene.triangles, 2);
    assert!(near3(scene.high, [1.0, 1.0, 1.0]));
    let found = colors(&scene);
    assert!(found.iter().any(|color| near(color[0], 1.0) && near(color[1], 0.0) && near(color[2], 0.0)));
    assert!(found.iter().any(|color| near(color[2], 1.0) && near(color[0], 0.0)));
    assert!(found.iter().any(|color| near(color[0], 1.0) && near(color[1], 1.0) && (color[3] - 0.25).abs() < 1e-3));
    assert!(scene.materials.iter().any(|material| material.alpha == Alpha::Blend));
}

#[test]
fn preview_surfaces_subsets_and_textures() {
    let folder = Folder::new("usd-materials");
    folder.write("maps/base.png", common::solid_png(2, 2, [200, 100, 50, 255]));
    folder.write("maps/orm.png", common::solid_png(2, 2, [255, 128, 0, 255]));
    let body = r#"
def Xform "W"
{
    def Mesh "Box" (
        prepend apiSchemas = ["MaterialBindingAPI"]
    )
    {
        int[] faceVertexCounts = [3, 3]
        int[] faceVertexIndices = [0, 1, 2, 0, 2, 3]
        point3f[] points = [(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0)]
        texCoord2f[] primvars:st = [(0, 0), (1, 0), (1, 1), (0, 1)] (
            interpolation = "vertex"
        )
        rel material:binding = </W/Textured>
        def GeomSubset "second"
        {
            uniform token elementType = "face"
            uniform token familyName = "materialBind"
            int[] indices = [1]
            rel material:binding = </W/Shiny>
        }
    }
    def Material "Shiny"
    {
        token outputs:surface.connect = </W/Shiny/S.outputs:surface>
        def Shader "S"
        {
            uniform token info:id = "UsdPreviewSurface"
            color3f inputs:diffuseColor = (0.25, 0.5, 0.75)
            color3f inputs:emissiveColor = (2, 0, 0)
            float inputs:roughness = 0.2
            float inputs:metallic = 0.9
            float inputs:opacity = 0.5
            float inputs:clearcoat = 0.7
            float inputs:ior = 1.33
            token outputs:surface
        }
    }
    def Material "Textured"
    {
        token outputs:surface.connect = </W/Textured/S.outputs:surface>
        def Shader "S"
        {
            uniform token info:id = "UsdPreviewSurface"
            color3f inputs:diffuseColor.connect = </W/Textured/T.outputs:rgb>
            float inputs:occlusion.connect = </W/Textured/O.outputs:r>
            float inputs:roughness.connect = </W/Textured/O.outputs:g>
            float inputs:metallic.connect = </W/Textured/O.outputs:b>
            normal3f inputs:normal.connect = </W/Textured/N.outputs:rgb>
            token outputs:surface
        }
        def Shader "T"
        {
            uniform token info:id = "UsdUVTexture"
            asset inputs:file = @maps/base.png@
            token inputs:wrapS = "clamp"
            float3 outputs:rgb
        }
        def Shader "O"
        {
            uniform token info:id = "UsdUVTexture"
            asset inputs:file = @maps/orm.png@
            float outputs:r
            float outputs:g
            float outputs:b
        }
        def Shader "N"
        {
            uniform token info:id = "UsdUVTexture"
            asset inputs:file = @maps/lost_normal.png@
            float3 outputs:rgb
        }
    }
}
"#;
    folder.write("look.usda", stage("    metersPerUnit = 1", body));
    let scene = folder.open("look.usda");
    assert_eq!(scene.triangles, 2);
    let used = common::used_materials(&scene);
    assert_eq!(used.len(), 2);
    let shiny = scene.materials.iter().find(|material| near(material.base[1], 0.5)).unwrap();
    assert_eq!((shiny.base, shiny.alpha), ([0.25, 0.5, 0.75, 0.5], Alpha::Blend), "preview surface colours are already linear");
    assert_eq!((shiny.roughness, shiny.metallic, shiny.emissive, shiny.clearcoat), (0.2, 0.9, [2.0, 0.0, 0.0], 0.7));
    assert!(near(shiny.f0[0], ((1.33f32 - 1.0) / 2.33).powi(2)));
    let textured = scene.materials.iter().find(|material| material.textures[BASE].is_some()).unwrap();
    assert_eq!((textured.roughness, textured.metallic), (1.0, 1.0));
    assert!(textured.textures[OCCLUSION].is_some() && textured.textures[focusviewer::scene::SURFACE].is_some());
    assert!(textured.textures[focusviewer::scene::NORMAL].is_none());
    let base = textured.textures[BASE].unwrap();
    assert!(scene.textures[base.texture].sampling.wrap[0] == focusviewer::scene::Wrap::Clamp);
    assert_eq!(scene.problems.len(), 1, "{:?}", scene.problems);
    assert!(scene.problems[0].contains("lost_normal.png"));
}

#[test]
fn transform_time_samples_animate() {
    let body = r#"
def Xform "Mover"
{
    double3 xformOp:translate.timeSamples = {
        12: (0, 0, 0),
        36: (4, 0, 0),
    }
    uniform token[] xformOpOrder = ["xformOp:translate"]
    def Mesh "Tri"
    {
        int[] faceVertexCounts = [3]
        int[] faceVertexIndices = [0, 1, 2]
        point3f[] points = [(0, 0, 0), (1, 0, 0), (0, 1, 0)]
    }
}
def Xform "Still"
{
    double3 xformOp:translate = (0, 5, 0)
    uniform token[] xformOpOrder = ["xformOp:translate"]
    def Cube "Box"
    {
        double size = 1
    }
}
"#;
    let scene = parse(stage("    metersPerUnit = 1\n    startTimeCode = 12\n    endTimeCode = 36\n    timeCodesPerSecond = 24", body), "anim.usda");
    assert_eq!(scene.rig.clips.len(), 1);
    assert_eq!((scene.rig.clips[0].name.as_str(), scene.rig.clips[0].duration), ("Animation 1", 1.0));
    let moved = |time: f32| scene.rig.pose(Some((0, time))).globals.iter().map(|matrix| matrix.w_axis.x).fold(0.0f32, f32::max);
    assert!(near(moved(0.0), 0.0) && near(moved(0.5), 2.0) && near(moved(1.0), 4.0));
    assert_eq!(scene.batches.iter().filter(|batch| batch.motion == Motion::Still).count(), 1);
    assert_eq!(scene.triangles, 1 + 12);
}

#[test]
fn points_curves_and_solids() {
    let body = r#"
def Points "Cloud"
{
    point3f[] points = [(0, 0, 0), (1, 0, 0), (2, 0, 0)]
}
def BasisCurves "Hair"
{
    uniform token type = "linear"
    int[] curveVertexCounts = [3, 2]
    point3f[] points = [(0, 1, 0), (1, 1, 0), (2, 1, 0), (0, 2, 0), (0, 3, 0)]
}
def Cube "Box"
{
    double size = 2
    double3 xformOp:translate = (10, 0, 0)
    uniform token[] xformOpOrder = ["xformOp:translate"]
}
def Sphere "Ball"
{
    double radius = 3
    double3 xformOp:translate = (-10, 0, 0)
    uniform token[] xformOpOrder = ["xformOp:translate"]
}
"#;
    let scene = parse(stage("    metersPerUnit = 1", body), "shapes.usda");
    assert_eq!(point_count(&scene), 3);
    assert_eq!(line_count(&scene), 3);
    assert!(near(scene.high.x, 11.0) && near(scene.low.x, -13.0), "{:?} {:?}", scene.low, scene.high);
    assert!(near(scene.high.y, 3.0) && near(scene.low.y, -3.0));
}

fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in entries {
        writer.start_file(*name, options).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[test]
fn usdz_packages_resolve_their_own_files() {
    let body = r#"
def Mesh "Card" (
    prepend apiSchemas = ["MaterialBindingAPI"]
)
{
    int[] faceVertexCounts = [3]
    int[] faceVertexIndices = [0, 1, 2]
    point3f[] points = [(0, 0, 0), (1, 0, 0), (0, 1, 0)]
    texCoord2f[] primvars:st = [(0, 0), (1, 0), (0, 1)] (
        interpolation = "vertex"
    )
    rel material:binding = </M>
}
def Material "M"
{
    token outputs:surface.connect = </M/S.outputs:surface>
    def Shader "S"
    {
        uniform token info:id = "UsdPreviewSurface"
        color3f inputs:diffuseColor.connect = </M/T.outputs:rgb>
        token outputs:surface
    }
    def Shader "T"
    {
        uniform token info:id = "UsdUVTexture"
        asset inputs:file = @textures/skin.png@
        float3 outputs:rgb
    }
}
def "Part" (
    prepend references = @parts/tri.usda@
)
{
}
"#;
    let part = stage("    defaultPrim = \"T\"", "def Mesh \"T\"\n{\n    int[] faceVertexCounts = [3]\n    int[] faceVertexIndices = [0, 1, 2]\n    point3f[] points = [(0, 0, 5), (1, 0, 5), (0, 1, 5)]\n}");
    let picture = common::solid_png(1, 1, [7, 8, 9, 255]);
    let main = stage("    metersPerUnit = 1", body);
    let package = zip(&[("scene.usda", main.as_bytes()), ("textures/skin.png", &picture), ("parts/tri.usda", part.as_bytes())]);
    let scene = parse(package.clone(), "pack.usdz");
    assert_eq!(scene.triangles, 2);
    assert!(scene.problems.is_empty(), "{:?}", scene.problems);
    let material = scene.materials.iter().position(|material| material.textures[BASE].is_some()).unwrap();
    let slot = scene.materials[material].textures[BASE].unwrap();
    assert_eq!(scene.images[scene.textures[slot.texture].image].as_ref().unwrap().rgba, [7, 8, 9, 255]);
    assert_eq!(parse(package, "renamed.zip").triangles, 2, "a usdz is found inside a zip by its contents");
    assert!(fail(zip(&[("readme.txt", b"hi")]), "empty.usdz").contains("no model"));
}

#[test]
fn broken_usd_fails() {
    let _ = fail("#usda 1.0\ndef Mesh \"A\" {", "cut.usda");
    assert!(fail("#usda 1.0\n", "empty.usda").contains("nothing in it"));
    assert!(!fail(b"PXR-USDC\0\0\0\0\0\0\0\0".to_vec(), "cut.usdc").is_empty());
}

#[test]
fn usd_fixtures() {
    let scene = common::fixture("usd/scene.usda");
    assert_eq!(scene.triangles, 9950);
    assert_eq!(scene.problems, ["A part of the scene could not be read: unresolved Reference layer @parts/nothere.usda@ at /W/Lost"]);
    assert!(near(scene.low.y, 0.0) && near(scene.high.y, 3.0), "hidden and guide cubes are left out: {:?} {:?}", scene.low, scene.high);
    let card = scene.materials.iter().find(|material| material.alpha == Alpha::Mask).unwrap();
    assert_eq!(card.base, [0.9, 0.8, 0.2, 1.0]);
    assert!(card.textures[BASE].is_some());
    assert!(scene.materials.iter().any(|material| material.base == [0.8, 0.05, 0.05, 1.0]));
    assert!(scene.materials.iter().any(|material| material.textures[OCCLUSION].is_some()));
    for name in ["moving.usd", "moving.usdc", "moving.usdz"] {
        let moving = common::fixture(name);
        assert_eq!(moving.triangles, 1144, "{name}");
        assert_eq!(moving.rig.clips.len(), 1);
        assert!((moving.rig.clips[0].duration - 2.4583333).abs() < 1e-3);
        assert_eq!((moving.rig.skins.len(), moving.morphs.len()), (2, 1));
        assert_eq!(moving.batches.iter().filter(|batch| matches!(batch.motion, Motion::Skin(_))).count(), 2);
        assert!(moving.problems.is_empty());
    }
}
