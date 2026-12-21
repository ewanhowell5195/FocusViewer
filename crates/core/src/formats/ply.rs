use super::builder::{Builder, Part, Shape, colored, linear, plain};
use super::mesh::{Corners, pick, triangulate};
use crate::gltf::File;
use anyhow::{Context, Result, bail, ensure};
use glam::{Mat4, Vec3};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl Kind {
    fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "char" | "int8" => Self::I8,
            "uchar" | "uint8" => Self::U8,
            "short" | "int16" => Self::I16,
            "ushort" | "uint16" => Self::U16,
            "int" | "int32" => Self::I32,
            "uint" | "uint32" => Self::U32,
            "float" | "float32" => Self::F32,
            "double" | "float64" => Self::F64,
            other => bail!("unknown property type {other}"),
        })
    }

    fn size(self) -> usize {
        match self {
            Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
            Self::F64 => 8,
        }
    }

    fn full(self) -> f64 {
        match self {
            Self::I8 => 127.0,
            Self::U8 => 255.0,
            Self::I16 => 32767.0,
            Self::U16 => 65535.0,
            _ => 1.0,
        }
    }
}

struct Property {
    name: String,
    kind: Kind,
    count: Option<Kind>,
}

struct Element {
    name: String,
    count: usize,
    properties: Vec<Property>,
}

#[derive(Clone, Copy, PartialEq)]
enum Encoding {
    Ascii,
    Little,
    Big,
}

struct Input<'a> {
    bytes: &'a [u8],
    at: usize,
    encoding: Encoding,
}

impl Input<'_> {
    fn next(&mut self, kind: Kind) -> Result<f64> {
        if self.encoding == Encoding::Ascii {
            let rest = &self.bytes[self.at..];
            let start = rest.iter().position(|byte| !byte.is_ascii_whitespace()).context("the file is cut short")?;
            let length = rest[start..].iter().position(u8::is_ascii_whitespace).unwrap_or(rest.len() - start);
            self.at += start + length;
            return std::str::from_utf8(&rest[start..start + length])?.parse().context("a value is not a number");
        }
        let size = kind.size();
        let mut raw = [0u8; 8];
        raw[..size].copy_from_slice(self.bytes.get(self.at..self.at + size).context("the file is cut short")?);
        self.at += size;
        if self.encoding == Encoding::Big {
            raw[..size].reverse();
        }
        let whole = u64::from_le_bytes(raw);
        Ok(match kind {
            Kind::I8 => whole as i8 as f64,
            Kind::I16 => whole as i16 as f64,
            Kind::I32 => whole as i32 as f64,
            Kind::U8 | Kind::U16 | Kind::U32 => whole as f64,
            Kind::F32 => f32::from_bits(whole as u32) as f64,
            Kind::F64 => f64::from_bits(whole),
        })
    }
}

fn header(bytes: &[u8]) -> Result<(Encoding, Vec<Element>, usize)> {
    let mut encoding = None;
    let mut elements: Vec<Element> = Vec::new();
    let mut at = 0;
    loop {
        let rest = bytes.get(at..).filter(|rest| !rest.is_empty()).context("the header has no end")?;
        let length = rest.iter().position(|byte| *byte == b'\n' || *byte == b'\r').context("the header has no end")?;
        let line = String::from_utf8_lossy(&rest[..length]).into_owned();
        at += length + if rest[length..].starts_with(b"\r\n") { 2 } else { 1 };
        let words: Vec<&str> = line.split_ascii_whitespace().collect();
        match words[..] {
            ["format", name, ..] => {
                encoding = Some(match name {
                    "ascii" => Encoding::Ascii,
                    "binary_little_endian" => Encoding::Little,
                    "binary_big_endian" => Encoding::Big,
                    other => bail!("unknown encoding {other}"),
                })
            }
            ["element", name, count] => elements.push(Element { name: name.into(), count: count.parse()?, properties: Vec::new() }),
            ["property", "list", count, kind, name] => elements.last_mut().context("a property has no element")?.properties.push(Property { name: name.into(), kind: Kind::parse(kind)?, count: Some(Kind::parse(count)?) }),
            ["property", kind, name] => elements.last_mut().context("a property has no element")?.properties.push(Property { name: name.into(), kind: Kind::parse(kind)?, count: None }),
            ["end_header", ..] => return Ok((encoding.context("the header names no encoding")?, elements, at)),
            _ => {}
        }
    }
}

#[derive(Default)]
struct Vertices {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    colors: Vec<[f32; 4]>,
}

const SPLAT_BAND: f32 = 0.282_094_8;

fn read_vertices(input: &mut Input, element: &Element) -> Result<Vertices> {
    let find = |names: &[&str]| element.properties.iter().position(|property| property.count.is_none() && names.contains(&property.name.as_str()));
    let place = [find(&["x"]), find(&["y"]), find(&["z"])];
    let normal = [find(&["nx", "normal_x"]), find(&["ny", "normal_y"]), find(&["nz", "normal_z"])];
    let uv = [find(&["s", "u", "texture_u", "s0", "u0"]), find(&["t", "v", "texture_v", "t0", "v0"])];
    let color = [find(&["red", "r", "diffuse_red"]), find(&["green", "g", "diffuse_green"]), find(&["blue", "b", "diffuse_blue"])];
    let alpha = find(&["alpha", "a", "diffuse_alpha"]);
    let grey = find(&["intensity", "gray", "grey"]);
    let splat = [find(&["f_dc_0"]), find(&["f_dc_1"]), find(&["f_dc_2"])];
    ensure!(place.iter().all(Option::is_some), "the vertices have no positions");
    let mut out = Vertices::default();
    let mut row = vec![0.0f64; element.properties.len()];
    for _ in 0..element.count {
        for (value, property) in row.iter_mut().zip(&element.properties) {
            match property.count {
                None => *value = input.next(property.kind)?,
                Some(count) => {
                    for _ in 0..input.next(count)? as usize {
                        input.next(property.kind)?;
                    }
                }
            }
        }
        let three = |slots: [Option<usize>; 3]| slots.map(|slot| row[slot.unwrap_or(0)] as f32);
        let tint = |slot: usize| linear((row[slot] / element.properties[slot].kind.full()) as f32);
        out.positions.push(three(place));
        if normal.iter().all(Option::is_some) {
            out.normals.push(three(normal));
        }
        if let [Some(u), Some(v)] = uv {
            out.uvs.push([row[u] as f32, 1.0 - row[v] as f32]);
        }
        if let [Some(r), Some(g), Some(b)] = color {
            out.colors.push([tint(r), tint(g), tint(b), alpha.map_or(1.0, |slot| (row[slot] / element.properties[slot].kind.full()) as f32)]);
        } else if splat.iter().all(Option::is_some) {
            let [r, g, b] = three(splat).map(|value| linear((0.5 + SPLAT_BAND * value).clamp(0.0, 1.0)));
            out.colors.push([r, g, b, 1.0]);
        } else if let Some(grey) = grey {
            out.colors.push([tint(grey), tint(grey), tint(grey), 1.0]);
        }
    }
    if out.normals.iter().all(|normal| *normal == [0.0; 3]) {
        out.normals.clear();
    }
    Ok(out)
}

#[derive(Default)]
struct Faces {
    indices: Vec<u32>,
    uvs: Vec<[f32; 2]>,
    colors: Vec<[f32; 4]>,
}

fn read_faces(input: &mut Input, element: &Element, points: &[[f32; 3]], strips: bool) -> Result<Faces> {
    let mut out = Faces::default();
    let mut ring: Vec<u32> = Vec::new();
    let mut corners: Vec<f32> = Vec::new();
    for _ in 0..element.count {
        ring.clear();
        corners.clear();
        let mut color = None;
        for property in &element.properties {
            let Some(count) = property.count else {
                let value = input.next(property.kind)?;
                let slot = match property.name.as_str() {
                    "red" => 0,
                    "green" => 1,
                    "blue" => 2,
                    _ => continue,
                };
                color.get_or_insert([1.0f32; 4])[slot] = linear((value / property.kind.full()) as f32);
                continue;
            };
            let count = input.next(count)?;
            ensure!(count >= 0.0 && count < input.bytes.len() as f64, "a face has an impossible number of corners");
            for _ in 0..count as usize {
                let value = input.next(property.kind)?;
                match property.name.as_str() {
                    "vertex_indices" | "vertex_index" => ring.push(if value < 0.0 { u32::MAX } else { value as u32 }),
                    "texcoord" => corners.push(value as f32),
                    _ => {}
                }
            }
        }
        if strips {
            for strip in ring.split(|index| *index == u32::MAX) {
                out.indices.extend(strip.windows(3).enumerate().flat_map(|(i, t)| if i % 2 == 0 { [t[0], t[1], t[2]] } else { [t[1], t[0], t[2]] }));
            }
            continue;
        }
        ensure!(ring.iter().all(|index| (*index as usize) < points.len()), "a face uses vertices that do not exist");
        let outline: Vec<Vec3> = ring.iter().map(|index| Vec3::from(points[*index as usize])).collect();
        triangulate(&outline, |triangle| {
            out.indices.extend(triangle.map(|corner| ring[corner]));
            if corners.len() == ring.len() * 2 {
                out.uvs.extend(triangle.map(|corner| [corners[corner * 2], 1.0 - corners[corner * 2 + 1]]));
            }
            out.colors.extend(color);
        });
    }
    ensure!(out.indices.iter().all(|index| (*index as usize) < points.len()), "a face uses vertices that do not exist");
    Ok(out)
}

pub fn read(bytes: &[u8]) -> Result<File> {
    let (encoding, elements, at) = header(bytes)?;
    let mut input = Input { bytes, at, encoding };
    let mut vertices = Vertices::default();
    let mut faces = Faces::default();
    for element in &elements {
        match element.name.as_str() {
            "vertex" => vertices = read_vertices(&mut input, element)?,
            "face" => faces = read_faces(&mut input, element, &vertices.positions, false)?,
            "tristrips" => faces = read_faces(&mut input, element, &vertices.positions, true)?,
            _ if faces.indices.is_empty() => drop(read_faces(&mut input, element, &[], true)),
            _ => break,
        }
    }
    let mut builder = Builder::new(None, Mat4::IDENTITY);
    let painted = !vertices.colors.is_empty() || !faces.colors.is_empty();
    let material = builder.material(if painted { colored() } else { plain() });
    let Vertices { positions, normals, uvs, colors } = vertices;
    let triangles = faces.indices;
    let part = if triangles.is_empty() {
        Part { positions, normals, uvs, colors, shape: Shape::Points, material: Some(material), ..Default::default() }
    } else if !normals.is_empty() && faces.uvs.is_empty() && faces.colors.is_empty() {
        Part { positions, normals, uvs, colors, indices: triangles, material: Some(material), ..Default::default() }
    } else {
        let source = || triangles.iter().map(|index| *index as usize);
        let uvs = if faces.uvs.len() == triangles.len() { faces.uvs } else { pick(&uvs, source()) };
        let colors = if faces.colors.is_empty() { pick(&colors, source()) } else { (0..triangles.len()).map(|corner| faces.colors[corner / 3]).collect() };
        Corners { normals: pick(&normals, source()), uvs, colors, vertex: triangles }.part(&positions, material).0
    };
    builder.show(0, vec![part]);
    Ok(builder.finish())
}
