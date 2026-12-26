use super::builder::{Builder, Part, Shape, linear_color};
use super::fbx::{Import, palette, shown, used};
use super::mesh::{Corners, Layer, Links, Welder, triangulate, weld};
use crate::disk::Input;
use crate::geometry::{half_uvs, pack_normal, quantize, whole};
use crate::gltf::File;
use anyhow::{Context, Result, bail, ensure};
use glam::{DVec3, Mat4, Vec3};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, OnceLock};

const AT_ONCE: usize = 32;
const NONE: u32 = u32::MAX;
const NARROW: u32 = u16::MAX as u32;
const HEAD: usize = 200;
const POWERS: [f64; 16] = [1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15];

enum Mark {
    Object(Vec<u8>),
    Group(Vec<u8>),
    Material(Vec<u8>),
    Library(Vec<u8>),
    Smooth(bool),
}

enum List {
    Narrow(Arc<Vec<u16>>, u32),
    Wide(Arc<Vec<u32>>),
}

struct Faces {
    points: List,
    uvs: List,
    normals: List,
    ends: Vec<u32>,
    every: usize,
    count: usize,
}

#[derive(Default)]
struct Chunk {
    points: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    normals: Vec<u32>,
    colors: Vec<[f32; 3]>,
    painted: Vec<[f32; 3]>,
    corners: Vec<[u32; 3]>,
    ends: Vec<u32>,
    marks: Vec<(usize, Mark)>,
}

struct Run {
    chunk: Arc<Faces>,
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
    halves: Vec<[u16; 2]>,
    wide: OnceLock<Vec<[f32; 2]>>,
    normals: Vec<u32>,
    colors: Vec<[u16; 4]>,
    faces: Vec<Arc<Faces>>,
    meshes: Vec<Mesh>,
    materials: Vec<Vec<u8>>,
    libraries: Vec<String>,
    smoothed: bool,
}

struct Group {
    runs: Vec<(Run, usize)>,
    material: usize,
    painted: bool,
    textured: bool,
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

fn parse(piece: &[u8], before: [usize; 3], sizes: [usize; 3]) -> Result<Chunk> {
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
                chunk.normals.push(pack_normal(reals::<3>(&mut words)?.map(|value| value as f32)));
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
            b"o" if !name(rest).is_empty() => Mark::Object(name(rest).to_vec()),
            b"g" => Mark::Group(name(rest).to_vec()),
            b"usemtl" => Mark::Material(name(rest).to_vec()),
            b"mtllib" => Mark::Library(name(rest).to_vec()),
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

fn known(index: u32, count: usize) -> u32 {
    if (index as usize) < count { index } else { NONE }
}

fn tint(color: [f32; 3]) -> [u16; 4] {
    let [r, g, b] = linear_color(color);
    [r, g, b, 1.0].map(quantize)
}

fn piece(input: &Input, block: &Range<usize>) -> Result<Vec<u8>> {
    let mut piece = input.part(block.start, block.len())?.into_owned();
    join_lines(&mut piece);
    Ok(piece)
}

impl List {
    fn new(values: impl Iterator<Item = u32> + Clone) -> Self {
        let (low, high) = values.clone().filter(|value| *value != NONE).fold((NONE, 0), |(low, high), value| (low.min(value), high.max(value)));
        match high.saturating_sub(low) {
            _ if low == NONE => Self::Wide(Arc::default()),
            0..NARROW => Self::Narrow(Arc::new(values.map(|value| if value == NONE { NARROW } else { value - low } as u16).collect()), low),
            _ => Self::Wide(Arc::new(values.collect())),
        }
    }

    fn share(self, other: &Self) -> Self {
        match (self, other) {
            (Self::Narrow(list, low), Self::Narrow(known, _)) if list == *known => Self::Narrow(known.clone(), low),
            (Self::Wide(list), Self::Wide(known)) if list == *known => Self::Wide(known.clone()),
            (list, _) => list,
        }
    }

    fn at(&self, corner: usize) -> u32 {
        match self {
            Self::Narrow(list, low) => match list[corner] as u32 {
                NARROW => NONE,
                value => low + value,
            },
            Self::Wide(list) => list.get(corner).copied().unwrap_or(NONE),
        }
    }
}

impl Faces {
    fn new(corners: Vec<[u32; 3]>, mut ends: Vec<u32>, total: [usize; 3]) -> Self {
        let last = total[0].saturating_sub(1) as u32;
        let list = |slot: usize| List::new(corners.iter().map(move |corner| known(corner[slot], total[slot])));
        let count = ends.len();
        let every = ends.first().map_or(0, |end| *end as usize);
        let even = ends.iter().enumerate().all(|(face, end)| (face + 1) * every == *end as usize);
        if even {
            ends = Vec::new();
        }
        ends.shrink_to_fit();
        let points = List::new(corners.iter().map(|corner| corner[0].min(last)));
        let uvs = list(1).share(&points);
        let normals = list(2).share(&points).share(&uvs);
        Self { points, uvs, normals, ends, every: if even { every } else { 0 }, count }
    }

    fn end(&self, faces: usize) -> usize {
        match faces.checked_sub(1) {
            Some(last) if self.every == 0 => self.ends[last] as usize,
            _ => faces * self.every,
        }
    }
}

impl Run {
    fn corners(&self) -> Range<usize> {
        self.chunk.end(self.faces.start)..self.chunk.end(self.faces.end)
    }

    fn outlines(&self) -> impl Iterator<Item = Range<usize>> {
        self.faces.clone().map(|face| self.chunk.end(face)..self.chunk.end(face + 1))
    }
}

impl Geometry {
    fn read(input: &Input) -> Result<Self> {
        let blocks = input.blocks()?;
        let sizes = blocks.par_iter().map(|block| Ok(count(&piece(input, block)?))).collect::<Result<Vec<[usize; 3]>>>()?;
        let mut total = [0; 3];
        let mut starts = Vec::with_capacity(sizes.len());
        for size in &sizes {
            starts.push(total);
            total = [0, 1, 2].map(|slot| total[slot] + size[slot]);
        }
        ensure!(total.iter().all(|count| *count < NONE as usize), "the model is too large");

        let mut out = Geometry { points: Vec::with_capacity(total[0]), uvs: Vec::with_capacity(total[1]), halves: Vec::new(), wide: OnceLock::new(), normals: Vec::with_capacity(total[2]), colors: Vec::new(), faces: Vec::with_capacity(blocks.len()), meshes: Vec::new(), materials: Vec::new(), libraries: Vec::new(), smoothed: false };
        let mut painted = Vec::new();
        let mut marks = Vec::with_capacity(blocks.len());
        let blocks: Vec<_> = blocks.into_iter().zip(starts).zip(sizes).collect();
        for group in blocks.chunks(AT_ONCE) {
            let chunks = group
                .par_iter()
                .map(|((block, start), size)| {
                    let mut chunk = parse(&piece(input, block)?, *start, *size)?;
                    let faces = Faces::new(std::mem::take(&mut chunk.corners), std::mem::take(&mut chunk.ends), total);
                    Ok((chunk, faces))
                })
                .collect::<Result<Vec<_>>>()?;
            for (chunk, faces) in chunks {
                if !chunk.colors.is_empty() {
                    out.colors.resize(out.points.len(), [0, 0, 0, u16::MAX]);
                    out.colors.extend(chunk.colors.into_iter().map(tint));
                }
                out.points.extend(chunk.points);
                out.uvs.extend(chunk.uvs);
                out.normals.extend(chunk.normals);
                out.faces.push(Arc::new(faces));
                painted.extend(chunk.painted.into_iter().map(tint));
                marks.push(chunk.marks);
            }
        }
        if !painted.is_empty() {
            out.colors = painted;
        }
        if !out.colors.is_empty() {
            out.colors.resize(total[0], [0, 0, 0, u16::MAX]);
        }
        if let Some(halves) = half_uvs(&out.uvs).filter(|_| total[2] > 0) {
            (out.halves, out.uvs) = (halves, Vec::new());
        }
        let zbrush = input.head(HEAD)?.windows(23).any(|text| text == b"File exported by ZBrush");
        out.divide(&marks, zbrush);
        ensure!(!out.points.is_empty() || out.meshes.is_empty(), "the faces use points that do not exist");
        Ok(out)
    }

    fn divide(&mut self, chunks: &[Vec<(usize, Mark)>], merge_groups: bool) {
        let mut known: HashMap<&[u8], usize> = HashMap::new();
        let (mut object, mut group): (&[u8], &[u8]) = (b"", b"");
        let (mut material, mut smooth, mut fresh) = (None, false, true);
        for (faces, chunk) in std::mem::take(&mut self.faces).into_iter().zip(chunks) {
            let mut from = 0;
            let mut marks = chunk.iter();
            loop {
                let mark = marks.next();
                let to = mark.map_or(faces.count, |(face, _)| *face);
                if to > from {
                    if std::mem::take(&mut fresh) {
                        let name = if object.is_empty() && !merge_groups { group } else { object };
                        self.meshes.push(Mesh { name: String::from_utf8_lossy(name).into_owned(), runs: Vec::new() });
                    }
                    if let Some(mesh) = self.meshes.last_mut() {
                        mesh.runs.push(Run { chunk: faces.clone(), faces: from..to, material, smooth });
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
                    Some((_, Mark::Material(name))) if name.is_empty() => material = None,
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

    fn colorful(&self, mesh: &Mesh) -> bool {
        !self.colors.is_empty() && mesh.runs.iter().any(|run| run.corners().any(|corner| self.colors[run.chunk.points.at(corner) as usize][..3] != [0; 3]))
    }

    fn made_normals(&self, groups: &[Group]) -> Vec<u32> {
        let point = |index: u32| Vec3::from(self.points[index as usize]);
        let mut runs: Vec<&(Run, usize)> = groups.iter().flat_map(|group| &group.runs).collect();
        runs.sort_by_key(|(_, first)| *first);
        let mut normals = Vec::with_capacity(runs.iter().map(|(run, _)| run.corners().len()).sum());
        let mut shared = Vec::new();
        for (run, _) in runs {
            let points = &run.chunk.points;
            for outline in run.outlines() {
                let first = if outline.is_empty() { Vec3::ZERO } else { point(points.at(outline.start)) };
                let normal: Vec3 = (outline.start + 2..outline.end).map(|corner| (point(points.at(corner - 1)) - first).cross(point(points.at(corner)) - first)).sum();
                if run.smooth {
                    shared.extend((normals.len() as u32..).zip(outline.clone().map(|corner| points.at(corner))));
                }
                normals.extend(outline.map(|_| normal));
            }
        }
        let welded = weld(shared.len(), |at| [shared[at as usize].1]);
        let mut sums = vec![Vec3::ZERO; welded.firsts.len()];
        shared.iter().zip(&welded.ids).for_each(|((at, _), id)| sums[*id as usize] += normals[*at as usize]);
        shared.iter().zip(&welded.ids).for_each(|((at, _), id)| normals[*at as usize] = sums[*id as usize]);
        normals.into_iter().map(|normal| pack_normal(normal.normalize_or_zero())).collect()
    }

    fn uv(&self, spot: u32) -> [f32; 2] {
        self.halves.get(spot as usize).map(|uv| uv.map(whole)).or_else(|| self.uvs.get(spot as usize).copied()).unwrap_or_default()
    }

    fn wide_uvs(&self) -> &[[f32; 2]] {
        if self.halves.is_empty() { &self.uvs } else { self.wide.get_or_init(|| self.halves.iter().map(|uv| uv.map(whole)).collect()) }
    }

    fn creased(&self, group: Group) -> Part {
        let list = if group.textured { self.wide_uvs() } else { &[] };
        let (mut vertex, mut uvs) = (Vec::new(), Vec::new());
        for (run, _) in group.runs {
            for outline in run.outlines() {
                self.triangles(&run.chunk, outline.clone(), |triangle| {
                    let corners = triangle.map(|corner| outline.start + corner);
                    vertex.extend(corners.map(|corner| run.chunk.points.at(corner)));
                    if !list.is_empty() {
                        uvs.extend(corners.map(|corner| run.chunk.uvs.at(corner)));
                    }
                });
            }
        }
        let colors = if group.painted { Layer::Points(self.colors.as_slice().into()) } else { Layer::None };
        Corners { vertex, uvs: Layer::Linked { list: list.into(), links: Links::Own(uvs), rest: [0.0; 2] }, colors, ..Default::default() }.part(&self.points, group.material).0
    }

    fn shaded(&self, group: Group, made: &[u32]) -> Part {
        let with_uvs = group.textured && !(self.uvs.is_empty() && self.halves.is_empty());
        let mut welder = Welder::new();
        let corners: usize = group.runs.iter().flat_map(|(run, _)| run.outlines()).map(|outline| outline.len().saturating_sub(2) * 3).sum();
        let (mut indices, mut ids) = (Vec::with_capacity(corners), Vec::new());
        let (mut from, mut spots, mut normals): (Vec<u32>, Vec<u32>, Vec<u32>) = Default::default();
        for (run, first) in group.runs {
            let start = run.corners().start;
            for outline in run.outlines() {
                ids.clear();
                for corner in outline.clone() {
                    let point = run.chunk.points.at(corner);
                    let spot = if with_uvs { run.chunk.uvs.at(corner) } else { NONE };
                    let normal = self.normals.get(run.chunk.normals.at(corner) as usize).map_or_else(|| made[first + corner - start], |normal| *normal);
                    let row = |point: u32, uv: [f32; 2], normal: u32| [point, uv[0].to_bits(), uv[1].to_bits(), normal];
                    let (id, fresh) = welder.add(row(point, self.uv(spot), normal), |id| row(from[id as usize], if with_uvs { self.uv(spots[id as usize]) } else { [0.0; 2] }, normals[id as usize]));
                    if fresh {
                        from.push(point);
                        normals.push(normal);
                        if with_uvs {
                            spots.push(spot);
                        }
                    }
                    ids.push(id);
                }
                self.triangles(&run.chunk, outline, |triangle| indices.extend(triangle.map(|corner| ids[corner])));
            }
        }
        drop(welder);
        spots.shrink_to_fit();
        from.shrink_to_fit();
        normals.shrink_to_fit();
        indices.shrink_to_fit();
        Part {
            positions: from.iter().map(|point| self.points[*point as usize]).collect(),
            uvs: if self.halves.is_empty() { spots.iter().map(|spot| self.uv(*spot)).collect() } else { Vec::new() },
            half_uvs: if self.halves.is_empty() { Vec::new() } else { spots.iter().map(|spot| self.halves.get(*spot as usize).copied().unwrap_or_default()).collect() },
            normals,
            colors: if group.painted { from.iter().map(|point| self.colors[*point as usize]).collect() } else { Vec::new() },
            indices,
            material: Some(group.material),
            ..Default::default()
        }
    }

    fn lines(&self, group: &Group) -> Part {
        let ends = group.runs.iter().flat_map(|(run, _)| run.outlines().filter(|outline| outline.len() == 2).flatten().map(|corner| run.chunk.points.at(corner)));
        let positions: Vec<[f32; 3]> = ends.map(|point| self.points[point as usize]).collect();
        Part { indices: (0..positions.len() as u32).collect(), positions, shape: Shape::Lines, material: Some(group.material), ..Default::default() }
    }

    fn triangles(&self, faces: &Faces, outline: Range<usize>, mut emit: impl FnMut([usize; 3])) {
        let point = |at: usize| Vec3::from(self.points[faces.points.at(outline.start + at) as usize]);
        match outline.len() {
            0..=2 => {}
            3 => emit([0, 1, 2]),
            4 => halves([0, 1, 2, 3].map(|at| point(at).as_dvec3())).into_iter().for_each(emit),
            count => triangulate(&(0..count).map(point).collect::<Vec<_>>(), emit),
        }
    }

    fn parts(&self, groups: Vec<Group>) -> Vec<Part> {
        let (mut total, mut bare) = (0, 0);
        for (run, _) in groups.iter().flat_map(|group| &group.runs) {
            total += run.corners().len();
            bare += run.corners().filter(|corner| run.chunk.normals.at(*corner) == NONE).count();
        }
        let creased = bare > 0 && !self.smoothed && bare == total;
        let made = if bare > 0 && !creased { self.made_normals(&groups) } else { Vec::new() };
        groups
            .into_par_iter()
            .flat_map_iter(|group| {
                let lines = self.lines(&group);
                [if creased { self.creased(group) } else { self.shaded(group, &made) }, lines].map(Part::narrowed)
            })
            .collect()
    }

    fn groups(&self, mesh: Mesh, import: &mut Import, palette: &[&ufbx::Material]) -> Vec<Group> {
        let colorful = self.colorful(&mesh);
        let mut places: HashMap<Option<usize>, usize> = HashMap::new();
        let mut groups: Vec<Group> = Vec::new();
        let mut first = 0;
        let fallback = mesh.runs.iter().find_map(|run| run.material);
        for run in mesh.runs {
            let material = run.material.or(fallback);
            let place = *places.entry(material).or_insert_with(|| {
                let source = material.map(|material| palette[material]);
                let painted = colorful && !source.is_some_and(|material| used(&material.pbr.base_color).is_some());
                let material = match source {
                    Some(source) => import.material(source, painted),
                    None => import.default_material(painted),
                };
                groups.push(Group { runs: Vec::new(), material, painted, textured: import.builder.textured(material) });
                groups.len() - 1
            });
            let corners = run.corners().len();
            groups[place].runs.push((run, first));
            first += corners;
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

fn build(mut geometry: Geometry, library: &[u8], builder: Builder, linear: bool) -> Result<File> {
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
    let meshes = std::mem::take(&mut geometry.meshes).into_iter().filter(|mesh| !choosy || shown(&mesh.name, &names));
    let groups: Vec<Vec<Group>> = meshes.map(|mesh| geometry.groups(mesh, &mut import, &materials)).collect();
    let parts: Vec<Vec<Part>> = groups.into_par_iter().map(|groups| geometry.parts(groups)).collect();
    drop(geometry);
    let mut builder = import.builder;
    parts.into_iter().for_each(|parts| builder.show(0, parts));
    Ok(builder.finish())
}

pub fn read(input: Input, folder: Option<&Path>) -> Result<File> {
    let mut builder = Builder::new(folder, Mat4::IDENTITY);
    let geometry = Geometry::read(&input)?;
    let library = library(&geometry.libraries, &mut builder);
    let linear = from_blender(&input.head(HEAD)?) || from_blender(&library);
    drop(input);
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
    let geometry = Geometry::read(&Input::Memory(swatches(&names).into_bytes()))?;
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
        let input = Input::Memory(text.into_bytes());
        assert!(input.blocks().unwrap().len() > 1);
        let geometry = Geometry::read(&input).unwrap();
        assert_eq!(geometry.meshes.len(), 1);
        let used: Vec<u32> = geometry.meshes[0].runs.iter().flat_map(|run| run.corners().map(|corner| run.chunk.points.at(corner))).collect();
        assert!(used.iter().copied().eq(0..180_000));
        assert!(geometry.points.iter().enumerate().all(|(at, point)| point[0] == (at / 3) as f32));
    }
}
