use super::builder::{Builder, Part, Shape, colored, linear, plain};
use super::mesh::{Corners, Layer, triangulate};
use crate::disk::Input;
use crate::geometry::{pack_normal, quantize};
use crate::gltf::File;
use anyhow::{Context, Result, bail, ensure};
use glam::{Mat4, Vec3};
use std::borrow::Cow;

const LONGEST_HEADER: usize = 1 << 20;
const BLOCK: usize = 1 << 20;
const AHEAD: usize = 1024;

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

struct Values<'a> {
    input: &'a Input,
    start: usize,
    block: Cow<'a, [u8]>,
    at: usize,
    encoding: Encoding,
}

impl Values<'_> {
    fn left(&self) -> usize {
        self.input.len() - self.start - self.at
    }

    fn fill(&mut self) -> Result<()> {
        if self.block.len() - self.at < AHEAD && self.start + self.block.len() < self.input.len() {
            self.start += self.at;
            self.at = 0;
            self.block = self.input.part(self.start, BLOCK.min(self.input.len() - self.start))?;
        }
        Ok(())
    }

    fn next(&mut self, kind: Kind) -> Result<f64> {
        self.fill()?;
        if self.encoding == Encoding::Ascii {
            while self.block.get(self.at).is_some_and(u8::is_ascii_whitespace) {
                self.at += 1;
                self.fill()?;
            }
            let rest = &self.block[self.at..];
            ensure!(!rest.is_empty(), "the file is cut short");
            let length = rest.iter().position(u8::is_ascii_whitespace).unwrap_or(rest.len());
            self.at += length;
            return std::str::from_utf8(&rest[..length])?.parse().context("a value is not a number");
        }
        let size = kind.size();
        let mut raw = [0u8; 8];
        raw[..size].copy_from_slice(self.block.get(self.at..self.at + size).context("the file is cut short")?);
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
    normals: Vec<u32>,
    colors: Vec<[u16; 4]>,
}

const SPLAT_BAND: f32 = 0.282_094_8;

fn read_vertices(input: &mut Values, element: &Element) -> Result<Vertices> {
    let find = |names: &[&str]| element.properties.iter().position(|property| property.count.is_none() && names.contains(&property.name.as_str()));
    let place = [find(&["x"]), find(&["y"]), find(&["z"])];
    let normal = [find(&["nx", "normal_x"]), find(&["ny", "normal_y"]), find(&["nz", "normal_z"])];
    let color = [find(&["red", "r", "diffuse_red"]), find(&["green", "g", "diffuse_green"]), find(&["blue", "b", "diffuse_blue"])];
    let alpha = find(&["alpha", "a", "diffuse_alpha"]);
    let grey = find(&["intensity", "gray", "grey"]);
    let splat = [find(&["f_dc_0"]), find(&["f_dc_1"]), find(&["f_dc_2"])];
    ensure!(place.iter().all(Option::is_some), "the vertices have no positions");
    let room = |wanted: bool| if wanted { element.count.min(input.left()) } else { 0 };
    let has_normals = normal.iter().all(Option::is_some);
    let has_colors = color.iter().all(Option::is_some) || splat.iter().all(Option::is_some) || grey.is_some();
    let mut out = Vertices { positions: Vec::with_capacity(room(true)), normals: Vec::with_capacity(room(has_normals)), colors: Vec::with_capacity(room(has_colors)) };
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
        if has_normals {
            out.normals.push(pack_normal(three(normal)));
        }
        if let [Some(r), Some(g), Some(b)] = color {
            out.colors.push([tint(r), tint(g), tint(b), alpha.map_or(1.0, |slot| (row[slot] / element.properties[slot].kind.full()) as f32)].map(quantize));
        } else if splat.iter().all(Option::is_some) {
            let [r, g, b] = three(splat).map(|value| linear((0.5 + SPLAT_BAND * value).clamp(0.0, 1.0)));
            out.colors.push([r, g, b, 1.0].map(quantize));
        } else if let Some(grey) = grey {
            out.colors.push([tint(grey), tint(grey), tint(grey), 1.0].map(quantize));
        }
    }
    if out.normals.iter().all(|normal| *normal == 0) {
        out.normals = Vec::new();
    }
    Ok(out)
}

#[derive(Default)]
struct Faces {
    indices: Vec<u32>,
    colors: Vec<[u16; 4]>,
}

fn read_faces(input: &mut Values, element: &Element, points: &[[f32; 3]], strips: bool) -> Result<Faces> {
    let mut out = Faces { indices: Vec::with_capacity(element.count.saturating_mul(3).min(input.left())), colors: Vec::new() };
    let (mut ring, mut outline): (Vec<u32>, Vec<Vec3>) = Default::default();
    for _ in 0..element.count {
        ring.clear();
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
            ensure!(count >= 0.0 && count < input.input.len() as f64, "a face has an impossible number of corners");
            for _ in 0..count as usize {
                let value = input.next(property.kind)?;
                if matches!(property.name.as_str(), "vertex_indices" | "vertex_index") {
                    ring.push(if value < 0.0 { u32::MAX } else { value as u32 });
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
        outline.clear();
        outline.extend(ring.iter().map(|index| Vec3::from(points[*index as usize])));
        triangulate(&outline, |triangle| {
            out.indices.extend(triangle.map(|corner| ring[corner]));
            out.colors.extend(color.map(|color| color.map(quantize)));
        });
    }
    ensure!(out.indices.iter().all(|index| (*index as usize) < points.len()), "a face uses vertices that do not exist");
    Ok(out)
}

pub fn read(input: Input) -> Result<File> {
    let (encoding, elements, start) = header(&input.head(LONGEST_HEADER)?)?;
    let mut input = Values { input: &input, start, block: Cow::default(), at: 0, encoding };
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
    let Vertices { positions, normals, colors } = vertices;
    let triangles = faces.indices;
    let part = if triangles.is_empty() {
        Part { positions, normals, colors, shape: Shape::Points, material: Some(material), ..Default::default() }
    } else if !normals.is_empty() && faces.colors.is_empty() {
        Part { positions, normals, colors, indices: triangles, material: Some(material), ..Default::default() }
    } else {
        let colors = if faces.colors.is_empty() { Layer::Points(colors.into()) } else { Layer::Faces(faces.colors) };
        Corners { normals: Layer::Points(normals.into()), colors, vertex: triangles, ..Default::default() }.part(&positions, material).0
    };
    builder.show(0, vec![part]);
    Ok(builder.finish())
}
