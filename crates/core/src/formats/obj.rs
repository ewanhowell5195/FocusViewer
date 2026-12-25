use super::builder::{Builder, Part, Shape, linear_color};
use super::fbx::{Import, palette, shown, used};
use super::mesh::{Corners, triangulate, weld};
use crate::gltf::File;
use anyhow::{Context, Result, bail, ensure};
use glam::{DVec3, Mat4, Vec3};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;

const CHUNK: usize = 1 << 20;
const NONE: u32 = u32::MAX;
const HEAD: usize = 200;
const POWERS: [f64; 16] = [1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15];

enum Mark<'a> {
    Object(&'a [u8]),
    Group(&'a [u8]),
    Material(&'a [u8]),
    Library(&'a [u8]),
    Smooth(bool),
}

#[derive(Default)]
struct Chunk<'a> {
    points: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    normals: Vec<[f32; 3]>,
    colors: Vec<[f32; 3]>,
    painted: Vec<[f32; 3]>,
    corners: Vec<[u32; 3]>,
    ends: Vec<u32>,
    marks: Vec<(usize, Mark<'a>)>,
}

struct Run {
    chunk: usize,
    faces: Range<usize>,
    material: Option<usize>,
    smooth: bool,
}

struct Mesh {
    name: String,
    runs: Vec<Run>,
}

struct Geometry {
    points: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    normals: Vec<[f32; 3]>,
    colors: Vec<[f32; 3]>,
    faces: Vec<(Vec<[u32; 3]>, Vec<u32>)>,
    meshes: Vec<Mesh>,
    materials: Vec<Vec<u8>>,
    libraries: Vec<String>,
    smoothed: bool,
}

struct Group<'a> {
    runs: Vec<(&'a Run, usize)>,
    material: usize,
    painted: bool,
}

fn pieces(bytes: &[u8]) -> Vec<&[u8]> {
    let mut rest = bytes;
    let mut out = Vec::new();
    while rest.len() > CHUNK {
        let Some(line) = rest[CHUNK..].iter().position(|byte| *byte == b'\n') else { break };
        let (piece, after) = rest.split_at(CHUNK + line + 1);
        out.push(piece);
        rest = after;
    }
    out.push(rest);
    out
}

fn join_lines(bytes: &mut [u8]) {
    let mut at = 0;
    while let Some(found) = bytes[at..].iter().position(|byte| *byte == b'\\') {
        at += found;
        let length = match bytes[at + 1..] {
            [b'\n', ..] => 2,
            [b'\r', b'\n', ..] => 3,
            _ => 0,
        };
        bytes[at..at + length].fill(b' ');
        at += 1;
    }
}

fn split(line: &[u8]) -> (&[u8], &[u8]) {
    let line = line.trim_ascii();
    line.split_at(line.iter().position(u8::is_ascii_whitespace).unwrap_or(line.len()))
}

fn words(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    text.split(u8::is_ascii_whitespace).filter(|word| !word.is_empty()).take_while(|word| word[0] != b'#')
}

fn name(text: &[u8]) -> &[u8] {
    let end = text.windows(2).position(|pair| pair[0].is_ascii_whitespace() && pair[1] == b'#').unwrap_or(text.len());
    text[..end].trim_ascii()
}

fn real(word: &[u8]) -> Option<f64> {
    let (negative, digits) = match word {
        [b'-', rest @ ..] => (true, rest),
        _ => (false, word),
    };
    let (mut value, mut count, mut point) = (0u64, 0, None);
    for byte in digits {
        match byte {
            b'0'..=b'9' if count < POWERS.len() - 1 => {
                value = value * 10 + (byte - b'0') as u64;
                count += 1;
            }
            b'.' if point.is_none() => point = Some(count),
            _ => return std::str::from_utf8(word).ok()?.parse().ok(),
        }
    }
    let value = value as f64 / POWERS[count - point.unwrap_or(count)];
    (count > 0).then_some(if negative { -value } else { value })
}

fn reals<const N: usize>(words: &mut dyn Iterator<Item = &[u8]>) -> Result<[f64; N]> {
    let mut out = [0.0; N];
    for slot in &mut out {
        let word = words.next().context("a line in this file is cut short")?;
        *slot = real(word).with_context(|| format!("\"{}\" is not a number", String::from_utf8_lossy(word)))?;
    }
    Ok(out)
}

fn index(word: Option<&[u8]>, before: usize) -> u32 {
    let word = word.unwrap_or_default();
    let number = word.iter().filter(|byte| byte.is_ascii_digit()).fold(0usize, |number, byte| number.saturating_mul(10).saturating_add((byte - b'0') as usize));
    let at = if word.starts_with(b"-") { before.checked_sub(number) } else { number.checked_sub(1) };
    at.map_or(NONE, |at| at.min(NONE as usize - 1) as u32)
}

fn count(piece: &[u8]) -> [usize; 3] {
    let mut counts = [0; 3];
    for line in piece.split(|byte| *byte == b'\n') {
        match split(line).0 {
            b"v" => counts[0] += 1,
            b"vt" => counts[1] += 1,
            b"vn" => counts[2] += 1,
            _ => {}
        }
    }
    counts
}

fn baked(text: &[u8]) -> impl Iterator<Item = [f32; 3]> {
    let digit = |byte: u8| (byte as char).to_digit(16).unwrap_or(0) as f32;
    text.as_chunks::<8>().0.iter().map(move |argb| [2, 4, 6].map(|at| (digit(argb[at]) * 16.0 + digit(argb[at + 1])) / 255.0))
}

fn parse<'a>(piece: &'a [u8], before: [usize; 3], sizes: [usize; 3]) -> Result<Chunk<'a>> {
    let mut chunk = Chunk { points: Vec::with_capacity(sizes[0]), uvs: Vec::with_capacity(sizes[1]), normals: Vec::with_capacity(sizes[2]), ..Default::default() };
    for line in piece.split(|byte| *byte == b'\n') {
        let (kind, rest) = split(line);
        let mut words = words(rest);
        let mark = match kind {
            b"v" => {
                chunk.points.push(reals::<3>(&mut words)?.map(|value| value as f32));
                let color: Vec<&[u8]> = words.collect();
                if color.len() >= 3 {
                    chunk.colors.resize(chunk.points.len() - 1, [0.0; 3]);
                    chunk.colors.push(reals::<3>(&mut color.into_iter())?.map(|value| value as f32));
                }
                continue;
            }
            b"vt" => {
                let [u, v] = reals::<2>(&mut words)?;
                chunk.uvs.push([u as f32, (1.0 - v) as f32]);
                continue;
            }
            b"vn" => {
                chunk.normals.push(reals::<3>(&mut words)?.map(|value| value as f32));
                continue;
            }
            b"f" | b"l" => {
                let first = chunk.corners.len();
                for word in words {
                    let mut parts = word.split(|byte| *byte == b'/');
                    let mut next = |slot: usize, known: usize| index(parts.next(), before[slot] + known);
                    let corner = [next(0, chunk.points.len()), next(1, chunk.uvs.len()), next(2, chunk.normals.len())];
                    if kind == b"l" && chunk.corners.len() - first >= 2 {
                        chunk.corners.extend(chunk.corners.last().copied());
                    }
                    chunk.corners.push(corner);
                    if kind == b"l" && (chunk.corners.len() - first).is_multiple_of(2) {
                        chunk.ends.push(chunk.corners.len() as u32);
                    }
                }
                if kind == b"f" {
                    chunk.ends.push(chunk.corners.len() as u32);
                }
                chunk.corners.truncate(chunk.ends.last().map_or(0, |end| *end as usize));
                continue;
            }
            b"o" if !name(rest).is_empty() => Mark::Object(name(rest)),
            b"g" => Mark::Group(name(rest)),
            b"usemtl" => Mark::Material(name(rest)),
            b"mtllib" => Mark::Library(name(rest)),
            b"s" => Mark::Smooth(!matches!(name(rest), b"off" | b"0")),
            b"#MRGB" => {
                chunk.painted.extend(baked(rest.trim_ascii()));
                continue;
            }
            _ => continue,
        };
        chunk.marks.push((chunk.ends.len(), mark));
    }
    Ok(chunk)
}

fn gathered<T>(chunks: &mut [Chunk], list: impl Fn(&mut Chunk) -> Vec<T>) -> Vec<T> {
    let lists: Vec<Vec<T>> = chunks.iter_mut().map(list).collect();
    let mut out = Vec::with_capacity(lists.iter().map(Vec::len).sum());
    lists.into_iter().for_each(|mut list| out.append(&mut list));
    out
}

impl Geometry {
    fn read(bytes: &[u8]) -> Result<Self> {
        let pieces = pieces(bytes);
        let sizes: Vec<[usize; 3]> = pieces.par_iter().map(|piece| count(piece)).collect();
        let mut total = [0; 3];
        let mut starts = Vec::with_capacity(sizes.len());
        for size in &sizes {
            starts.push(total);
            total = [0, 1, 2].map(|slot| total[slot] + size[slot]);
        }
        ensure!(total.iter().all(|count| *count < NONE as usize), "the model is too large");
        let mut chunks = pieces.par_iter().zip(starts).zip(sizes).map(|((piece, start), size)| parse(piece, start, size)).collect::<Result<Vec<_>>>()?;

        let mut out = Geometry { points: Vec::new(), uvs: Vec::new(), normals: Vec::new(), colors: Vec::new(), faces: Vec::new(), meshes: Vec::new(), materials: Vec::new(), libraries: Vec::new(), smoothed: false };
        let zbrush = bytes[..bytes.len().min(HEAD)].windows(23).any(|text| text == b"File exported by ZBrush");
        out.divide(&chunks, zbrush);
        if chunks.iter().any(|chunk| !chunk.painted.is_empty()) {
            out.colors = gathered(&mut chunks, |chunk| std::mem::take(&mut chunk.painted));
            out.colors.resize(total[0], [0.0; 3]);
        } else if chunks.iter().any(|chunk| !chunk.colors.is_empty()) {
            out.colors = gathered(&mut chunks, |chunk| {
                chunk.colors.resize(chunk.points.len(), [0.0; 3]);
                std::mem::take(&mut chunk.colors)
            });
        }
        out.points = gathered(&mut chunks, |chunk| std::mem::take(&mut chunk.points));
        out.uvs = gathered(&mut chunks, |chunk| std::mem::take(&mut chunk.uvs));
        out.normals = gathered(&mut chunks, |chunk| std::mem::take(&mut chunk.normals));
        out.faces = chunks.into_iter().map(|chunk| (chunk.corners, chunk.ends)).collect();
        ensure!(!out.points.is_empty() || out.meshes.is_empty(), "the faces use points that do not exist");

        let last = out.points.len().saturating_sub(1) as u32;
        let (uvs, normals) = (out.uvs.len() as u32, out.normals.len() as u32);
        out.faces.par_iter_mut().flat_map(|(corners, _)| corners).for_each(|[point, uv, normal]| {
            *point = (*point).min(last);
            *uv = if *uv < uvs { *uv } else { NONE };
            *normal = if *normal < normals { *normal } else { NONE };
        });
        Ok(out)
    }

    fn divide(&mut self, chunks: &[Chunk], merge_groups: bool) {
        let mut known: HashMap<&[u8], usize> = HashMap::new();
        let (mut object, mut group): (&[u8], &[u8]) = (b"", b"");
        let (mut material, mut smooth, mut fresh) = (None, false, true);
        for (at, chunk) in chunks.iter().enumerate() {
            let mut from = 0;
            let mut marks = chunk.marks.iter();
            loop {
                let mark = marks.next();
                let to = mark.map_or(chunk.ends.len(), |(face, _)| *face);
                if to > from {
                    if std::mem::take(&mut fresh) {
                        let name = if object.is_empty() && !merge_groups { group } else { object };
                        self.meshes.push(Mesh { name: String::from_utf8_lossy(name).into_owned(), runs: Vec::new() });
                    }
                    if let Some(mesh) = self.meshes.last_mut() {
                        mesh.runs.push(Run { chunk: at, faces: from..to, material, smooth });
                    }
                    from = to;
                }
                match mark {
                    None => break,
                    Some((_, Mark::Object(name))) => (object, fresh) = (name, true),
                    Some((_, Mark::Group(name))) => {
                        group = name;
                        fresh |= object.is_empty() && !merge_groups;
                    }
                    Some((_, Mark::Material(b""))) => material = None,
                    Some((_, Mark::Material(name))) => {
                        material = Some(*known.entry(name).or_insert_with(|| {
                            self.materials.push(name.to_vec());
                            self.materials.len() - 1
                        }));
                    }
                    Some((_, Mark::Library(name))) => self.libraries.push(String::from_utf8_lossy(name).into_owned()),
                    Some((_, Mark::Smooth(on))) => {
                        smooth = *on;
                        self.smoothed = true;
                    }
                }
            }
        }
    }

    fn outlines<'a>(&'a self, run: &'a Run) -> impl Iterator<Item = &'a [[u32; 3]]> {
        let (corners, ends) = &self.faces[run.chunk];
        run.faces.clone().map(move |face| {
            let first = if face == 0 { 0 } else { ends[face - 1] as usize };
            &corners[first..ends[face] as usize]
        })
    }

    fn corners<'a>(&'a self, run: &'a Run) -> &'a [[u32; 3]] {
        let (corners, ends) = &self.faces[run.chunk];
        let first = if run.faces.start == 0 { 0 } else { ends[run.faces.start - 1] as usize };
        &corners[first..ends[run.faces.end - 1] as usize]
    }

    fn colorful(&self, mesh: &Mesh) -> bool {
        !self.colors.is_empty() && mesh.runs.iter().flat_map(|run| self.corners(run)).any(|[point, ..]| self.colors[*point as usize].iter().sum::<f32>() > 0.0)
    }

    fn made_normals(&self, mesh: &Mesh) -> Vec<Vec3> {
        let point = |corner: &[u32; 3]| Vec3::from(self.points[corner[0] as usize]);
        let mut normals = Vec::new();
        let mut shared = Vec::new();
        for run in &mesh.runs {
            for outline in self.outlines(run) {
                let normal: Vec3 = outline.windows(2).skip(1).map(|pair| (point(&pair[0]) - point(&outline[0])).cross(point(&pair[1]) - point(&outline[0]))).sum();
                if run.smooth {
                    shared.extend((normals.len()..).zip(outline).map(|(at, corner)| (at, [corner[0]])));
                }
                normals.extend(outline.iter().map(|_| normal));
            }
        }
        let welded = weld(&shared.iter().map(|(_, row)| *row).collect::<Vec<_>>());
        let mut sums = vec![Vec3::ZERO; welded.firsts.len()];
        shared.iter().zip(&welded.ids).for_each(|((at, _), id)| sums[*id as usize] += normals[*at]);
        shared.iter().zip(&welded.ids).for_each(|((at, _), id)| normals[*at] = sums[*id as usize]);
        normals.iter_mut().for_each(|normal| *normal = normal.normalize_or_zero());
        normals
    }

    fn creased(&self, group: &Group) -> Part {
        let mut corners = Corners::default();
        for (run, _) in &group.runs {
            for outline in self.outlines(run) {
                self.triangles(outline, |triangle| {
                    for [point, uv, _] in triangle.map(|at| outline[at]) {
                        corners.vertex.push(point);
                        corners.uvs.push(self.uvs.get(uv as usize).copied().unwrap_or_default());
                        if group.painted {
                            corners.colors.push(self.tint(point));
                        }
                    }
                });
            }
        }
        corners.part(&self.points, group.material).0
    }

    fn shaded(&self, group: &Group, made: &[Vec3]) -> Part {
        let size = group.runs.iter().map(|(run, _)| self.corners(run).len()).sum();
        let mut rows: Vec<[u32; 6]> = Vec::with_capacity(size);
        let mut corners: Vec<u32> = Vec::with_capacity(size / 2 * 3);
        for (run, first) in &group.runs {
            let mut at = *first;
            for outline in self.outlines(run) {
                let start = rows.len() as u32;
                self.triangles(outline, |triangle| corners.extend(triangle.map(|corner| start + corner as u32)));
                for (corner, [point, uv, normal]) in outline.iter().enumerate().filter(|_| outline.len() > 2) {
                    let [u, v] = self.uvs.get(*uv as usize).copied().unwrap_or_default().map(f32::to_bits);
                    let [x, y, z] = self.normals.get(*normal as usize).copied().unwrap_or_else(|| made[at + corner].to_array()).map(f32::to_bits);
                    rows.push([*point, u, v, x, y, z]);
                }
                at += outline.len();
            }
        }
        let welded = weld(&rows);
        let kept = || welded.firsts.iter().map(|first| rows[*first as usize]);
        Part {
            positions: kept().map(|[point, ..]| self.points[point as usize]).collect(),
            uvs: if self.uvs.is_empty() { Vec::new() } else { kept().map(|[_, u, v, ..]| [u, v].map(f32::from_bits)).collect() },
            normals: kept().map(|[.., x, y, z]| [x, y, z].map(f32::from_bits)).collect(),
            colors: if group.painted { kept().map(|[point, ..]| self.tint(point)).collect() } else { Vec::new() },
            indices: corners.into_iter().map(|corner| welded.ids[corner as usize]).collect(),
            material: Some(group.material),
            ..Default::default()
        }
    }

    fn lines(&self, group: &Group) -> Part {
        let ends = group.runs.iter().flat_map(|(run, _)| self.outlines(run)).filter(|outline| outline.len() == 2).flatten();
        let positions: Vec<[f32; 3]> = ends.map(|corner| self.points[corner[0] as usize]).collect();
        Part { indices: (0..positions.len() as u32).collect(), positions, shape: Shape::Lines, material: Some(group.material), ..Default::default() }
    }

    fn tint(&self, point: u32) -> [f32; 4] {
        let [r, g, b] = linear_color(self.colors[point as usize]);
        [r, g, b, 1.0]
    }

    fn triangles(&self, outline: &[[u32; 3]], mut emit: impl FnMut([usize; 3])) {
        let point = |at: usize| Vec3::from(self.points[outline[at][0] as usize]);
        match outline.len() {
            0..=2 => {}
            3 => emit([0, 1, 2]),
            4 => halves([0, 1, 2, 3].map(|at| point(at).as_dvec3())).into_iter().for_each(emit),
            count => triangulate(&(0..count).map(point).collect::<Vec<_>>(), emit),
        }
    }

    fn parts(&self, mesh: &Mesh, groups: &[Group]) -> Vec<Part> {
        let corners = || mesh.runs.iter().flat_map(|run| self.corners(run));
        let lacking = corners().any(|corner| corner[2] == NONE);
        let creased = lacking && !self.smoothed && corners().all(|corner| corner[2] == NONE);
        let made = if lacking && !creased { self.made_normals(mesh) } else { Vec::new() };
        groups.par_iter().flat_map_iter(|group| [if creased { self.creased(group) } else { self.shaded(group, &made) }, self.lines(group)]).collect()
    }

    fn groups<'a>(&self, mesh: &'a Mesh, import: &mut Import, palette: &[&ufbx::Material]) -> Vec<Group<'a>> {
        let colorful = self.colorful(mesh);
        let mut places: HashMap<Option<usize>, usize> = HashMap::new();
        let mut groups: Vec<Group> = Vec::new();
        let mut first = 0;
        let fallback = mesh.runs.iter().find_map(|run| run.material);
        for run in &mesh.runs {
            let material = run.material.or(fallback);
            let place = *places.entry(material).or_insert_with(|| {
                let source = material.map(|material| palette[material]);
                let painted = colorful && !source.is_some_and(|material| used(&material.pbr.base_color).is_some());
                let material = match source {
                    Some(source) => import.material(source, painted),
                    None => import.default_material(painted),
                };
                groups.push(Group { runs: Vec::new(), material, painted });
                groups.len() - 1
            });
            groups[place].runs.push((run, first));
            first += self.corners(run).len();
        }
        groups
    }
}

fn halves([a, b, c, d]: [DVec3; 4]) -> [[usize; 3]; 2] {
    let (across, over) = (c - a, d - b);
    let facing = |line: DVec3, one: DVec3, other: DVec3| line.cross(one).normalize_or_zero().dot(line.cross(other).normalize_or_zero());
    let (first, second) = (facing(across, b - a, a - d), facing(over, b - a, c - b));
    let split = if first < 0.0 || second < 0.0 { first >= second } else { across.length_squared() <= over.length_squared() };
    if split { [[0, 1, 2], [2, 3, 0]] } else { [[1, 2, 3], [3, 0, 1]] }
}

fn library(names: &[String], builder: &mut Builder) -> Vec<u8> {
    let mut out = Vec::new();
    for line in names {
        let names = if builder.find(line).is_some() { vec![line.as_str()] } else { line.split_ascii_whitespace().collect() };
        for name in names {
            match builder.find(name).map(crate::disk::read) {
                Some(Ok(library)) => {
                    out.extend(library);
                    out.push(b'\n');
                }
                _ => builder.missing("The materials file", name),
            }
        }
    }
    out
}

fn from_blender(text: &[u8]) -> bool {
    text[..text.len().min(HEAD)].windows(7).any(|word| word == b"Blender")
}

fn build(geometry: Geometry, library: &[u8], builder: Builder, linear: bool) -> Result<File> {
    let palette = palette(&geometry.materials, library)?;
    let mut materials: Vec<Option<&ufbx::Material>> = vec![None; geometry.materials.len()];
    for node in &palette.nodes {
        if let (Ok(at), Some(material)) = (node.element.name.parse::<usize>(), node.materials.iter().next()) {
            materials[at] = Some(material);
        }
    }
    let materials = materials.into_iter().collect::<Option<Vec<_>>>().context("the materials could not be read")?;
    let mut import = Import::new(&palette, builder, true, linear);

    let names: HashSet<String> = geometry.meshes.iter().map(|mesh| mesh.name.to_ascii_lowercase()).collect();
    let choosy = geometry.meshes.iter().any(|mesh| shown(&mesh.name, &names));
    let meshes: Vec<&Mesh> = geometry.meshes.iter().filter(|mesh| !choosy || shown(&mesh.name, &names)).collect();
    let groups: Vec<Vec<Group>> = meshes.iter().map(|mesh| geometry.groups(mesh, &mut import, &materials)).collect();
    let parts: Vec<Vec<Part>> = meshes.par_iter().zip(&groups).map(|(mesh, groups)| geometry.parts(mesh, groups)).collect();
    drop(groups);
    drop(geometry);
    let mut builder = import.builder;
    parts.into_iter().for_each(|parts| builder.show(0, parts));
    Ok(builder.finish())
}

pub fn read(mut bytes: Vec<u8>, folder: Option<&Path>) -> Result<File> {
    join_lines(&mut bytes);
    let mut builder = Builder::new(folder, Mat4::IDENTITY);
    let geometry = Geometry::read(&bytes)?;
    let library = library(&geometry.libraries, &mut builder);
    let linear = from_blender(&bytes) || from_blender(&library);
    drop(bytes);
    build(geometry, &library, builder, linear)
}

fn swatches(names: &[String]) -> String {
    let faces = [(Vec3::Z, Vec3::X, Vec3::Y), (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y), (Vec3::X, Vec3::NEG_Z, Vec3::Y), (Vec3::NEG_X, Vec3::Z, Vec3::Y), (Vec3::Y, Vec3::X, Vec3::NEG_Z), (Vec3::NEG_Y, Vec3::X, Vec3::Z)];
    let mut text = String::from("vt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\n");
    for (normal, ..) in faces {
        text += &format!("vn {} {} {}\n", normal.x, normal.y, normal.z);
    }
    for (index, name) in names.iter().enumerate() {
        let center = Vec3::Y * 0.5;
        text += &format!("o {name}\nusemtl {name}\n");
        for (normal, across, up) in faces {
            for (u, v) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let point = center + (normal + across * u + up * v) * 0.5;
                text += &format!("v {} {} {}\n", point.x, point.y, point.z);
            }
        }
        for (face, _) in faces.iter().enumerate() {
            let corners: Vec<String> = (0..4).map(|corner| format!("{}/{}/{}", (index * 6 + face) * 4 + corner + 1, corner + 1, face + 1)).collect();
            text += &format!("f {}\n", corners.join(" "));
        }
    }
    text
}

pub fn read_library(bytes: &[u8], folder: Option<&Path>) -> Result<File> {
    let mut names: Vec<String> = String::from_utf8_lossy(bytes).lines().filter_map(|line| line.trim().strip_prefix("newmtl")).map(|name| name.trim().to_string()).filter(|name| !name.is_empty()).collect();
    let mut seen = HashSet::new();
    names.retain(|name| seen.insert(name.clone()));
    if names.is_empty() {
        bail!("this materials file has no materials in it");
    }
    let geometry = Geometry::read(swatches(&names).as_bytes())?;
    let mut file = build(geometry, bytes, Builder::new(folder, Mat4::IDENTITY), from_blender(bytes))?;
    file.swatches = names;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_the_same_as_the_standard_parser() {
        for text in ["0", "-0.5", "1.", ".25", "123.456789", "-189.75", "0.000000001", "1e-3", "-2.5E+4", "+7", "12345678901234567890.5", "0.1234567890123456789"] {
            assert_eq!(real(text.as_bytes()), Some(text.parse().unwrap()), "{text}");
        }
        for text in ["", "-", ".", "1.2.3", "abc", "1x"] {
            assert_eq!(real(text.as_bytes()), None, "{text}");
        }
    }

    #[test]
    fn a_file_reads_the_same_across_pieces() {
        let mut text = String::new();
        for i in 0..60_000 {
            text += &format!("v {i}.0 0.0 0.0\nv {i}.0 1.0 0.0\nv {i}.0 0.0 1.0\nf -3 -2 -1\n");
        }
        assert!(pieces(text.as_bytes()).len() > 1);
        let geometry = Geometry::read(text.as_bytes()).unwrap();
        assert_eq!(geometry.meshes.len(), 1);
        let used: Vec<u32> = geometry.meshes[0].runs.iter().flat_map(|run| geometry.corners(run)).map(|corner| corner[0]).collect();
        assert!(used.iter().copied().eq(0..180_000));
        assert!(geometry.points.iter().enumerate().all(|(at, point)| point[0] == (at / 3) as f32));
    }
}
