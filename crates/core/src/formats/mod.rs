mod bbmodel;
mod builder;
mod collada;
mod fbx;
mod max;
mod mesh;
mod minecraft;
mod obj;
mod off;
mod ply;
mod stl;
mod three_mf;
mod usd;
mod vox;
mod xml;

pub(crate) use builder::linear_color;
pub use minecraft::java::{Strip, strip};

use crate::disk::{Input, Reader};
use crate::gltf::File;
use anyhow::{Context, Result, bail};
use glam::Vec3;
use serde_json::Value;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

const HEAD: usize = 4096;

pub struct Format {
    pub extension: &'static str,
    pub needs_folder: bool,
}

const fn alone(extension: &'static str) -> Format {
    Format { extension, needs_folder: false }
}

const fn linked(extension: &'static str) -> Format {
    Format { extension, needs_folder: true }
}

pub const FORMATS: [Format; 20] = [
    alone("glb"),
    linked("gltf"),
    linked("fbx"),
    linked("obj"),
    linked("mtl"),
    alone("stl"),
    alone("ply"),
    linked("dae"),
    alone("3mf"),
    linked("3ds"),
    alone("off"),
    linked("usd"),
    linked("usda"),
    linked("usdc"),
    alone("usdz"),
    alone("vox"),
    linked("bbmodel"),
    linked("json"),
    linked("jem"),
    linked("jpm"),
];

const MAX_UNPACKED: u64 = 1 << 31;

pub fn is_model(path: &Path) -> bool {
    path.extension().is_some_and(|extension| FORMATS.iter().any(|format| extension.eq_ignore_ascii_case(format.extension)))
}

type Archive = zip::ZipArchive<BufReader<Reader<Input>>>;

fn archive(input: Input) -> Result<Archive> {
    Ok(zip::ZipArchive::new(BufReader::new(Reader::from(input)))?)
}

fn names(archive: &Archive) -> Vec<String> {
    archive.file_names().map(|name| name.map(|name| name.into_owned()).unwrap_or_default()).collect()
}

fn unpack(archive: &mut Archive, name: &str) -> Result<Vec<u8>> {
    let entry = entry(archive, name)?;
    let mut bytes = Vec::with_capacity(entry.get_ref().size().min(MAX_UNPACKED) as usize);
    { entry }.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn entry<'a>(archive: &'a mut Archive, name: &str) -> Result<std::io::Take<zip::read::ZipFile<'a, BufReader<Reader<Input>>>>> {
    let index = names(archive).iter().position(|known| known.trim_start_matches('/').eq_ignore_ascii_case(name.trim_start_matches('/'))).with_context(|| format!("\"{name}\" is missing from the file"))?;
    Ok(archive.by_index(index)?.take(MAX_UNPACKED))
}

fn text(bytes: Vec<u8>) -> String {
    let pairs = |order: fn([u8; 2]) -> u16| bytes[2..].as_chunks::<2>().0.iter().map(|pair| order(*pair)).collect::<Vec<u16>>();
    match bytes[..] {
        [0xff, 0xfe, ..] => String::from_utf16_lossy(&pairs(u16::from_le_bytes)),
        [0xfe, 0xff, ..] => String::from_utf16_lossy(&pairs(u16::from_be_bytes)),
        [0xef, 0xbb, 0xbf, ref rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()),
    }
}

fn json_kind(bytes: &[u8]) -> Option<&'static str> {
    let value = minecraft::bedrock::lenient(&text(bytes.to_vec()))?;
    if minecraft::java::recognises(&value) {
        Some("minecraft")
    } else if minecraft::bedrock::recognises(&value) {
        Some("bedrock")
    } else {
        None
    }
}

pub fn model_json(bytes: &[u8]) -> bool {
    json_kind(bytes).is_some()
}

fn recognise(head: &[u8], length: usize, extension: &str) -> &'static str {
    let holds = |what: &[u8]| head.windows(what.len()).any(|window| window == what);
    let start = head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(head).trim_ascii_start();
    match start {
        _ if head.starts_with(b"glTF") => "glb",
        _ if extension == "jem" || extension == "jpm" => "optifine",
        _ if extension == "bbmodel" || start.starts_with(b"<lz>") || (start.starts_with(b"{") && holds(b"\"model_format\"")) => "bbmodel",
        _ if head.starts_with(b"Kaydara FBX") => "fbx",
        _ if head.starts_with(b"VOX ") => "vox",
        _ if head.starts_with(b"PXR-USDC") => "usdc",
        _ if head.starts_with(b"#usda") => "usda",
        _ if head.starts_with(b"PK\x03\x04") => if extension == "3mf" || holds(b"3dmodel") || holds(b"[Content_Types]") { "3mf" } else { "usdz" },
        _ if head.starts_with(b"ply\n") || head.starts_with(b"ply\r") => "ply",
        _ if stl::is_binary(head, length) => "stl",
        [b'{', ..] if extension == "json" || !holds(b"\"asset\"") => "json",
        [b'{', ..] => "gltf",
        [b'<', ..] => "dae",
        _ if start.starts_with(b"solid") && extension != "obj" => "stl",
        _ => FORMATS.iter().map(|format| format.extension).find(|known| *known == extension).unwrap_or(if off::is_off(start) { "off" } else { "" }),
    }
}

fn pack_root(path: &Path, inside: &str) -> Option<PathBuf> {
    path.ancestors().skip(1).find(|folder| folder.file_name().is_some_and(|name| name.eq_ignore_ascii_case(inside))).and_then(Path::parent).map(Path::to_path_buf)
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value.get(key).and_then(Value::as_array).map_or(&[][..], Vec::as_slice)
}

fn number(value: &Value, key: &str, default: f32) -> f32 {
    value.get(key).and_then(Value::as_f64).map_or(default, |number| number as f32)
}

fn flag(value: &Value, key: &str) -> Option<bool> {
    value.get(key).and_then(Value::as_bool)
}

fn floats<const N: usize>(value: Option<&Value>, default: [f32; N]) -> [f32; N] {
    let Some(list) = value.and_then(Value::as_array) else { return default };
    std::array::from_fn(|at| list.get(at).and_then(Value::as_f64).map_or(default[at], |number| number as f32))
}

fn triple(value: Option<&Value>, default: Vec3) -> Vec3 {
    Vec3::from_array(floats(value, default.to_array()))
}

fn facing(direction: &str) -> Vec3 {
    match direction {
        "north" => Vec3::NEG_Z,
        "south" => Vec3::Z,
        "east" => Vec3::X,
        "west" => Vec3::NEG_X,
        "up" => Vec3::Y,
        _ => Vec3::NEG_Y,
    }
}

fn cube_facing(direction: &str, from: Vec3, to: Vec3) -> Vec3 {
    let facing = facing(direction);
    let sides = Vec3::select(facing.cmpne(Vec3::ZERO), Vec3::ONE, to - from);
    if sides.element_product() < 0.0 { -facing } else { facing }
}

pub fn read(input: Input, path: Option<&Path>) -> Result<File> {
    let extension = path.and_then(Path::extension).map(|extension| extension.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let folder = path.and_then(Path::parent);
    let mut kind = recognise(&input.head(HEAD)?, input.len(), &extension);
    match kind {
        "glb" => return File::parse(input, folder),
        "obj" => return obj::read(input, folder),
        "stl" => return stl::read(input),
        "ply" => return ply::read(input),
        "off" => return off::read(input),
        "3mf" => return three_mf::read(input),
        "dae" => return collada::read(input, folder),
        "usd" | "usda" | "usdc" | "usdz" => return usd::read(input, path),
        _ => {}
    }
    let bytes = input.all()?;
    if kind == "json" {
        kind = json_kind(&bytes).unwrap_or("gltf");
    }
    match kind {
        "gltf" => File::parse(Input::Memory(bytes), folder),
        "fbx" => fbx::read(&bytes, folder),
        "mtl" => obj::read_library(&bytes, folder),
        "3ds" => max::read(&bytes, folder),
        "vox" => vox::read(&bytes),
        "bbmodel" => bbmodel::read(&text(bytes), folder),
        "minecraft" => minecraft::java::read(&text(bytes), path),
        "optifine" => minecraft::optifine::read(&text(bytes), path),
        "bedrock" => minecraft::bedrock::read(&text(bytes), path),
        _ => bail!("this is not a kind of model that can be opened"),
    }
}
