use super::builder::Part;
use glam::{Vec2, Vec3};
use rayon::prelude::*;

const WIDEST_FAN: usize = 256;

const CREASE: f32 = 35.0;

pub struct Welded {
    pub ids: Vec<u32>,
    pub firsts: Vec<u32>,
}

fn hash<const N: usize>(row: &[u32; N]) -> u64 {
    let mixed = row.iter().fold(0x9e37_79b9_7f4a_7c15u64, |state, word| (state.rotate_left(23) ^ *word as u64).wrapping_mul(0xff51_afd7_ed55_8ccd));
    mixed ^ mixed >> 32
}

pub fn weld<const N: usize>(rows: &[[u32; N]]) -> Welded {
    let size = (rows.len() * 2).next_power_of_two().max(16);
    let mut table = vec![u32::MAX; size];
    let mut firsts = Vec::new();
    let ids = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let mut slot = hash(row) as usize & (size - 1);
            loop {
                let id = table[slot];
                if id == u32::MAX {
                    table[slot] = firsts.len() as u32;
                    firsts.push(index as u32);
                    return table[slot];
                }
                if rows[firsts[id as usize] as usize] == *row {
                    return id;
                }
                slot = (slot + 1) & (size - 1);
            }
        })
        .collect();
    Welded { ids, firsts }
}

pub fn weld_points(points: &[[f32; 3]]) -> Welded {
    let rows: Vec<[u32; 3]> = points.par_iter().map(|point| point.map(|value| (value + 0.0).to_bits())).collect();
    weld(&rows)
}

fn shade(points: &[[f32; 3]], vertex: &[u32], crease: f32) -> Vec<[f32; 3]> {
    let (ids, count) = if points.len() > vertex.len() {
        let welded = weld_points(&pick(points, vertex.iter().map(|vertex| *vertex as usize)));
        (welded.ids, welded.firsts.len())
    } else {
        let welded = weld_points(points);
        (vertex.par_iter().map(|vertex| welded.ids[*vertex as usize]).collect(), welded.firsts.len())
    };
    let faces: Vec<(Vec3, Vec3)> = vertex
        .as_chunks::<3>()
        .0
        .par_iter()
        .map(|triangle| {
            let [a, b, c] = triangle.map(|vertex| Vec3::from(points[vertex as usize]));
            let cross = (b - a).cross(c - a);
            (cross, cross.normalize_or_zero())
        })
        .collect();
    let mut starts = vec![0u32; count + 1];
    ids.iter().for_each(|id| starts[*id as usize + 1] += 1);
    for i in 0..count {
        starts[i + 1] += starts[i];
    }
    let mut at = starts.clone();
    let mut around = vec![0u32; ids.len()];
    for (corner, id) in ids.iter().enumerate() {
        let slot = &mut at[*id as usize];
        around[*slot as usize] = corner as u32;
        *slot += 1;
    }
    let limit = crease.to_radians().cos();
    let fan = |id: u32| &around[starts[id as usize] as usize..starts[id as usize + 1] as usize];
    ids.par_iter()
        .enumerate()
        .map(|(corner, id)| {
            let own = faces[corner / 3].1;
            let fan = fan(*id);
            if fan.len() > WIDEST_FAN {
                return own.to_array();
            }
            let total: Vec3 = fan.iter().map(|other| faces[*other as usize / 3]).filter(|(_, normal)| normal.dot(own) >= limit).map(|(cross, _)| cross).sum();
            let normal = total.normalize_or_zero();
            if normal == Vec3::ZERO { own.to_array() } else { normal.to_array() }
        })
        .collect()
}

#[derive(Default)]
pub struct Corners {
    pub vertex: Vec<u32>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub colors: Vec<[f32; 4]>,
}

impl Corners {
    pub fn part(mut self, points: &[[f32; 3]], material: usize) -> (Part, Vec<u32>) {
        if self.normals.len() != self.vertex.len() {
            self.normals = shade(points, &self.vertex, CREASE);
        }
        let rows: Vec<[u32; 8]> = (0..self.vertex.len())
            .into_par_iter()
            .map(|corner| {
                let [x, y, z] = self.normals[corner].map(f32::to_bits);
                let [u, v] = self.uvs.get(corner).copied().unwrap_or_default().map(f32::to_bits);
                let [r, g, b, a] = self.colors.get(corner).copied().unwrap_or_default().map(|value| (value * 65535.0) as u16 as u32);
                [self.vertex[corner], x, y, z, u, v, r << 16 | g, b << 16 | a]
            })
            .collect();
        let welded = weld(&rows);
        let at = || welded.firsts.iter().map(|corner| *corner as usize);
        let vertex = pick(&self.vertex, at());
        let part = Part {
            positions: vertex.iter().map(|vertex| points[*vertex as usize]).collect(),
            normals: pick(&self.normals, at()),
            uvs: pick(&self.uvs, at()),
            colors: pick(&self.colors, at()),
            indices: welded.ids,
            material: Some(material),
            ..Default::default()
        };
        (part, vertex)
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

pub fn pick<T: Copy>(from: &[T], at: impl Iterator<Item = usize>) -> Vec<T> {
    if from.is_empty() { Vec::new() } else { at.map(|index| from[index]).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(weld_points(&shade(&p, &triangles, 30.0)).firsts.len(), 2);
        assert_eq!(weld_points(&shade(&p, &triangles, 100.0)).firsts.len(), 4);
        let corners = Corners { vertex: triangles.to_vec(), ..Default::default() };
        assert_eq!(corners.part(&p, 0).0.positions.len(), 8);
    }
}
