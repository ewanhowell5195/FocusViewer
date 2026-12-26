use super::builder::Part;
use crate::geometry::pack_normal;
use glam::{Vec2, Vec3};
use rayon::prelude::*;
use std::borrow::Cow;
use std::sync::atomic::{AtomicU32, Ordering};

const WIDEST_FAN: usize = 256;

const CREASE: f32 = 35.0;
const CREASE_MARGIN: f32 = 1e-4;
const SHADED_AT_ONCE: usize = 3 << 18;

pub struct Welded {
    pub ids: Vec<u32>,
    pub firsts: Vec<u32>,
}

fn hash<const N: usize>(row: &[u32; N]) -> u64 {
    let mixed = row.iter().fold(0x9e37_79b9_7f4a_7c15u64, |state, word| (state.rotate_left(23) ^ *word as u64).wrapping_mul(0xff51_afd7_ed55_8ccd));
    mixed ^ mixed >> 32
}

pub struct Welder<const N: usize> {
    table: Vec<u32>,
    count: usize,
}

impl<const N: usize> Welder<N> {
    pub fn new() -> Self {
        Self { table: vec![u32::MAX; 1024], count: 0 }
    }

    pub fn add(&mut self, own: [u32; N], row: impl Fn(u32) -> [u32; N]) -> (u32, bool) {
        if self.count * 3 > self.table.len() * 2 {
            self.grow(&row);
        }
        let last = self.table.len() - 1;
        let mut slot = hash(&own) as usize & last;
        while self.table[slot] != u32::MAX {
            let id = self.table[slot];
            if row(id) == own {
                return (id, false);
            }
            slot = (slot + 1) & last;
        }
        let id = self.count as u32;
        self.table[slot] = id;
        self.count += 1;
        (id, true)
    }

    fn grow(&mut self, row: impl Fn(u32) -> [u32; N]) {
        let size = self.table.len() * 2;
        self.table = Vec::new();
        self.table.resize(size, u32::MAX);
        for id in 0..self.count as u32 {
            let mut slot = hash(&row(id)) as usize & (size - 1);
            while self.table[slot] != u32::MAX {
                slot = (slot + 1) & (size - 1);
            }
            self.table[slot] = id;
        }
    }
}

pub fn weld<const N: usize>(count: usize, row: impl Fn(u32) -> [u32; N]) -> Welded {
    let mut welder = Welder::new();
    let mut firsts = Vec::new();
    let ids = (0..count as u32)
        .map(|index| {
            let (id, fresh) = welder.add(row(index), |id| row(firsts[id as usize]));
            if fresh {
                firsts.push(index);
            }
            id
        })
        .collect();
    Welded { ids, firsts }
}

pub fn place(point: [f32; 3]) -> [u32; 3] {
    point.map(|value| (value + 0.0).to_bits())
}

struct Shading {
    ids: Vec<u32>,
    sparse: bool,
    smooth: Vec<AtomicU32>,
    sharp: Vec<u32>,
}

impl Shading {
    fn id(&self, corner: usize, point: u32) -> usize {
        match point {
            _ if self.sparse => self.ids[corner] as usize,
            point if self.ids.is_empty() => point as usize,
            point => self.ids[point as usize] as usize,
        }
    }

    fn normals(&self) -> impl FnMut(usize, u32) -> u32 {
        let mut sharp = self.sharp.iter();
        move |corner, point| match self.smooth[self.id(corner, point)].load(Ordering::Relaxed) {
            0 => sharp.next().copied().unwrap_or_default(),
            normal => normal,
        }
    }
}

fn shade(points: &[[f32; 3]], vertex: &[u32], crease: f32) -> Shading {
    let sparse = points.len() > vertex.len();
    let welded = if sparse { weld(vertex.len(), |corner| place(points[vertex[corner as usize] as usize])) } else { weld(points.len(), |point| place(points[point as usize])) };
    let count = welded.firsts.len();
    let ids = if sparse || count < points.len() { welded.ids } else { Vec::new() };
    drop(welded.firsts);
    let mut shading = Shading { ids, sparse, smooth: Vec::new(), sharp: Vec::new() };
    let face = |corner: usize| {
        let first = corner / 3 * 3;
        let [a, b, c] = [0, 1, 2].map(|at| Vec3::from(points[vertex[first + at] as usize]));
        let cross = (b - a).cross(c - a);
        (cross, cross.normalize_or_zero())
    };
    let mut starts = vec![0u32; count + 1];
    let mut totals = vec![Vec3::ZERO; count];
    for (triangle, points) in vertex.as_chunks::<3>().0.iter().enumerate() {
        let cross = face(triangle * 3).0;
        for (corner, point) in (triangle * 3..).zip(points) {
            let id = shading.id(corner, *point);
            starts[id] += 1;
            totals[id] += cross;
        }
    }
    let half = (crease.to_radians() / 2.0).cos() + CREASE_MARGIN;
    shading.smooth = totals.iter().zip(&starts).map(|(total, fan)| if *fan as usize > WIDEST_FAN { 0 } else { pack_normal(total.normalize_or_zero()) }.into()).collect();
    vertex.as_chunks::<3>().0.par_iter().enumerate().for_each(|(triangle, points)| {
        let own = face(triangle * 3).1;
        for (corner, point) in (triangle * 3..).zip(points) {
            let id = shading.id(corner, *point);
            let agrees = own.dot(totals[id]) >= half * totals[id].length();
            if own == Vec3::ZERO || !agrees {
                shading.smooth[id].store(0, Ordering::Relaxed);
            }
        }
    });
    drop(totals);
    let is_sharp = |corner: &usize| shading.smooth[shading.id(*corner, vertex[*corner])].load(Ordering::Relaxed) == 0;
    let mut total = 0;
    for (start, normal) in starts.iter_mut().zip(shading.smooth.iter().map(Some).chain([None])) {
        if normal.is_some_and(|normal| normal.load(Ordering::Relaxed) == 0) {
            total += *start;
        }
        *start = total;
    }
    let mut around = vec![0u32; total as usize];
    for corner in (0..vertex.len()).rev().filter(is_sharp) {
        let start = &mut starts[shading.id(corner, vertex[corner])];
        *start -= 1;
        around[*start as usize] = corner as u32;
    }
    let limit = crease.to_radians().cos();
    let normal = |corner: usize| {
        let own = face(corner).1;
        let id = shading.id(corner, vertex[corner]);
        let fan = &around[starts[id] as usize..starts[id + 1] as usize];
        if fan.len() > WIDEST_FAN {
            return pack_normal(own);
        }
        let total: Vec3 = fan.iter().map(|other| face(*other as usize)).filter(|(_, normal)| normal.dot(own) >= limit).map(|(cross, _)| cross).sum();
        let normal = total.normalize_or_zero();
        pack_normal(if normal == Vec3::ZERO { own } else { normal })
    };
    let mut sharp = Vec::with_capacity(total as usize);
    for first in (0..vertex.len()).step_by(SHADED_AT_ONCE) {
        let block = first..vertex.len().min(first + SHADED_AT_ONCE);
        sharp.extend(block.into_par_iter().filter(is_sharp).map(normal).collect::<Vec<u32>>());
    }
    shading.sharp = sharp;
    shading
}

#[derive(Default)]
pub enum Layer<'a, T: Clone> {
    #[default]
    None,
    Corners(Vec<T>),
    Faces(Vec<T>),
    Points(Cow<'a, [T]>),
    Linked { list: Cow<'a, [T]>, links: Links<'a>, rest: T },
}

pub enum Links<'a> {
    Own(Vec<u32>),
    Column { rows: &'a [u32], width: usize, column: usize },
}

impl Links<'_> {
    fn at(&self, corner: usize) -> usize {
        match self {
            Self::Own(list) => list[corner] as usize,
            Self::Column { rows, width, column } => rows[corner * width + column] as usize,
        }
    }
}

impl<T: Copy + Default> Layer<'_, T> {
    fn filled(self) -> Self {
        if self.is_none() { Self::None } else { self }
    }

    pub fn is_none(&self) -> bool {
        match self {
            Self::None => true,
            Self::Corners(list) | Self::Faces(list) => list.is_empty(),
            Self::Points(list) => list.is_empty(),
            Self::Linked { links, .. } => matches!(links, Links::Own(links) if links.is_empty()),
        }
    }

    pub fn at(&self, corner: usize, point: u32) -> T {
        match self {
            Self::None => T::default(),
            Self::Corners(list) => list[corner],
            Self::Faces(list) => list[corner / 3],
            Self::Points(list) => list[point as usize],
            Self::Linked { list, links, rest } => list.get(links.at(corner)).copied().unwrap_or(*rest),
        }
    }
}

#[derive(Default)]
pub struct Corners<'a> {
    pub vertex: Vec<u32>,
    pub normals: Layer<'a, u32>,
    pub uvs: Layer<'a, [f32; 2]>,
    pub colors: Layer<'a, [u16; 4]>,
}

impl Corners<'_> {
    pub fn part(self, points: &[[f32; 3]], material: usize) -> (Part, Vec<u32>) {
        let mut vertex = self.vertex;
        let (normals, uvs, colors) = (self.normals.filled(), self.uvs.filled(), self.colors.filled());
        let made = normals.is_none().then(|| shade(points, &vertex, CREASE));
        let mut made_normals = made.as_ref().map(Shading::normals);
        let plain = uvs.is_none() && colors.is_none();
        let row = |corner: usize, point: u32, normal: u32| {
            let [u, v] = uvs.at(corner, point).map(f32::to_bits);
            let [r, g, b, a] = colors.at(corner, point).map(u32::from);
            [point, normal, u, v, r << 16 | g, b << 16 | a]
        };
        let mut welder = Welder::new();
        let (mut from, mut firsts, mut kept) = (Vec::new(), Vec::new(), Vec::new());
        for (corner, slot) in vertex.iter_mut().enumerate() {
            let point = *slot;
            let own = made_normals.as_mut().map_or_else(|| normals.at(corner, point), |normal| normal(corner, point));
            let first = |id: u32| if plain { 0 } else { firsts[id as usize] as usize };
            let (id, fresh) = welder.add(row(corner, point, own), |id| row(first(id), from[id as usize], kept[id as usize]));
            if fresh {
                from.push(point);
                if !plain {
                    firsts.push(corner as u32);
                }
                kept.push(own);
            }
            *slot = id;
        }
        drop((welder, made_normals));
        drop(made);
        let rows = || firsts.iter().zip(&from).map(|(corner, point)| (*corner as usize, *point));
        let part = Part {
            uvs: if uvs.is_none() { Vec::new() } else { rows().map(|(corner, point)| uvs.at(corner, point)).collect() },
            colors: if colors.is_none() { Vec::new() } else { rows().map(|(corner, point)| colors.at(corner, point)).collect() },
            normals: kept,
            positions: from.iter().map(|point| points[*point as usize]).collect(),
            indices: vertex,
            material: Some(material),
            ..Default::default()
        };
        (part, from)
    }
}

fn normal_of(points: &[Vec3]) -> Vec3 {
    (0..points.len()).map(|i| points[i].cross(points[(i + 1) % points.len()])).sum::<Vec3>()
}

pub fn triangulate(points: &[Vec3], mut emit: impl FnMut([usize; 3])) {
    let count = points.len();
    if count < 3 {
        return;
    }
    let middle = points.iter().sum::<Vec3>() / count as f32;
    let local: Vec<Vec3> = points.iter().map(|point| *point - middle).collect();
    let normal = normal_of(&local).normalize_or_zero();
    if count == 3 || normal == Vec3::ZERO {
        (1..count - 1).for_each(|i| emit([0, i, i + 1]));
        return;
    }
    let (right, up) = normal.any_orthonormal_pair();
    let flat: Vec<Vec2> = local.iter().map(|point| Vec2::new(point.dot(right), point.dot(up))).collect();
    let turn = |a: usize, b: usize, c: usize| (flat[b] - flat[a]).perp_dot(flat[c] - flat[a]);
    if count == 4 {
        let first = turn(0, 1, 2) >= 0.0 && turn(0, 2, 3) >= 0.0;
        let pair = if first { [[0, 1, 2], [0, 2, 3]] } else { [[1, 2, 3], [1, 3, 0]] };
        pair.into_iter().for_each(emit);
        return;
    }
    if (0..count).all(|i| turn(i, (i + 1) % count, (i + 2) % count) >= 0.0) && (1..count - 1).all(|i| turn(0, i, i + 1) >= 0.0) {
        (1..count - 1).for_each(|i| emit([0, i, i + 1]));
        return;
    }
    let mut ring: Vec<usize> = (0..count).collect();
    while ring.len() > 3 {
        let size = ring.len();
        let ear = (0..size).find(|i| {
            let (a, b, c) = (ring[(i + size - 1) % size], ring[*i], ring[(i + 1) % size]);
            turn(a, b, c) > 0.0 && ring.iter().filter(|p| ![a, b, c].contains(p)).all(|p| turn(a, b, *p) < 0.0 || turn(b, c, *p) < 0.0 || turn(c, a, *p) < 0.0)
        });
        let at = ear.unwrap_or(1);
        emit([ring[(at + size - 1) % size], ring[at], ring[(at + 1) % size]]);
        ring.remove(at);
    }
    emit([ring[0], ring[1], ring[2]]);
}

pub fn strongest(mut pairs: Vec<(u16, f32)>, spare: u16) -> ([u16; 4], [f32; 4]) {
    pairs.sort_by(|a, b| b.1.total_cmp(&a.1));
    pairs.truncate(4);
    let total: f32 = pairs.iter().map(|(_, weight)| weight).sum();
    if total <= 0.0 {
        return ([spare, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]);
    }
    let get = |i: usize| pairs.get(i).copied().unwrap_or_default();
    ([0, 1, 2, 3].map(|i| get(i).0), [0, 1, 2, 3].map(|i| get(i).1 / total))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn area(points: &[Vec3]) -> f32 {
        let mut total = 0.0;
        triangulate(points, |[a, b, c]| total += (points[b] - points[a]).cross(points[c] - points[a]).z / 2.0);
        total
    }

    #[test]
    fn triangles_fill_the_shape() {
        let shape = |points: &[[f32; 2]]| points.iter().map(|[x, y]| Vec3::new(*x, *y, 5.0)).collect::<Vec<_>>();
        assert_eq!(area(&shape(&[[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]])), 4.0);
        assert_eq!(area(&shape(&[[0.0, 0.0], [4.0, 0.0], [1.0, 1.0], [0.0, 4.0]])), 4.0);
        assert_eq!(area(&shape(&[[1.0, 1.0], [0.0, 4.0], [0.0, 0.0], [4.0, 0.0]])), 4.0);
        assert!((area(&shape(&[[0.0, 0.0], [3.0, 0.0], [3.0, 3.0], [2.0, 3.0], [2.0, 1.0], [1.0, 1.0], [1.0, 3.0], [0.0, 3.0]])) - 7.0).abs() < 1e-5);
    }

    #[test]
    fn creases_stay_sharp() {
        let p = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0], [1.0, 0.0, 1.0], [1.0, 1.0, 1.0]];
        let triangles = [0u32, 1, 2, 0, 2, 3, 1, 4, 5, 1, 5, 2];
        let normals = |crease| {
            let shading = shade(&p, &triangles, crease);
            let mut normal = shading.normals();
            triangles.iter().enumerate().map(|(corner, point)| normal(corner, *point)).collect::<HashSet<u32>>().len()
        };
        assert_eq!((normals(30.0), normals(100.0)), (2, 4));
        let corners = Corners { vertex: triangles.to_vec(), ..Default::default() };
        assert_eq!(corners.part(&p, 0).0.positions.len(), 8);
    }

    #[test]
    fn shared_normals_match_shading_each_corner_alone() {
        let side = 24u32;
        let points: Vec<[f32; 3]> = (0..side * side).map(|at| [(at % side) as f32, (at / side) as f32, ((at * 2_654_435_761u32.wrapping_mul(at)) >> 24) as f32 / if at % side < side / 2 { 900.0 } else { 90.0 }]).collect();
        let triangles: Vec<u32> = (0..side * (side - 1)).filter(|at| at % side < side - 1).flat_map(|at| [at, at + 1, at + side, at + side, at + 1, at + side + 1]).collect();
        let cross = |corner: usize| {
            let [a, b, c] = [0, 1, 2].map(|at| Vec3::from(points[triangles[corner / 3 * 3 + at] as usize]));
            (b - a).cross(c - a)
        };
        let shading = shade(&points, &triangles, CREASE);
        let mut normal = shading.normals();
        let (mut shared, mut split) = (0, 0);
        for (corner, point) in triangles.iter().enumerate() {
            let own = cross(corner).normalize();
            let near: Vec<Vec3> = (0..triangles.len()).filter(|other| triangles[*other] == *point).map(cross).collect();
            let agreeing: Vec<&Vec3> = near.iter().filter(|other| other.normalize().dot(own) >= CREASE.to_radians().cos()).collect();
            if agreeing.len() == near.len() { shared += 1 } else { split += 1 }
            let expected = agreeing.into_iter().sum::<Vec3>().normalize();
            let found = crate::geometry::unpack(normal(corner, *point)).0;
            assert!(found.distance(expected) < 1e-3, "corner {corner}: {found} is not {expected}");
        }
        assert!(shared > 500 && split > 500, "{shared} {split}");
    }

    #[test]
    fn welding_finds_every_repeat() {
        let rows: Vec<[u32; 2]> = (0..50_000u32).map(|i| [i * 7919 % 9_000, i % 3]).collect();
        let welded = weld(rows.len(), |at| rows[at as usize]);
        assert_eq!(welded.firsts.len(), rows.iter().collect::<HashSet<_>>().len());
        assert!(rows.iter().zip(&welded.ids).all(|(row, id)| rows[welded.firsts[*id as usize] as usize] == *row));
        assert!(welded.firsts.iter().enumerate().all(|(id, first)| welded.ids[*first as usize] == id as u32));
    }
}
