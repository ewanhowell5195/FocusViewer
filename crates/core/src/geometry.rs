use bytemuck::{NoUninit, cast_slice, cast_slice_mut};
use glam::{Vec2, Vec3};
use std::ops::{Deref, DerefMut};

const NARROW: usize = u16::MAX as usize;
const SHORT: usize = 3 << 12;
const MIDDLE: f32 = 16383.0;

pub const POSITION: usize = 0;
pub const NORMAL: usize = 1;
pub const TANGENT: usize = 2;
pub const UV: usize = 3;
pub const SECOND_UV: usize = 4;
pub const COLORS: usize = 5;
pub const SKIN: usize = 6;
pub const STREAMS: usize = 7;
pub const STRIDES: [usize; STREAMS] = [12, 4, 4, 8, 8, 8, 16];
pub const HALF_UV_STRIDE: usize = 4;

#[repr(C)]
#[derive(Clone, Copy, Default, NoUninit)]
pub struct SkinVertex {
    pub joints: [u16; 4],
    pub weights: [u16; 4],
}

// model.hlsl unpacks these
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    None = 0,
    Right = 1,
    Left = 2,
    Shade = 3,
}

pub fn quantize(value: f32) -> u16 {
    (value.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16
}

pub fn half(value: f32) -> Option<u16> {
    let bits = value.to_bits();
    let sign = (bits >> 16 & 0x8000) as u16;
    let power = (bits >> 23 & 0xff) as i32 - 112;
    match power {
        _ if value == 0.0 => Some(sign),
        1..=30 if bits & 0x1fff == 0 => Some(sign | (power as u16) << 10 | (bits >> 13 & 0x3ff) as u16),
        _ => None,
    }
}

pub fn whole(half: u16) -> f32 {
    let sign = (half as u32 & 0x8000) << 16;
    let size = (half as u32 & 0x7fff) << 13;
    f32::from_bits(if size == 0 { sign } else { sign | (size + (112 << 23)) })
}

pub fn half_uvs(uvs: &[[f32; 2]]) -> Option<Vec<[u16; 2]>> {
    let exact = uvs.iter().flatten().all(|value| half(*value).is_some());
    exact.then(|| uvs.iter().map(|uv| uv.map(|value| half(value).unwrap_or_default())).collect())
}

pub fn pack(direction: Vec3, kind: Kind) -> u32 {
    let reach = direction.abs().element_sum();
    if kind == Kind::None || !reach.is_finite() || reach <= 0.0 {
        return 0;
    }
    let flat = direction / reach;
    let mut at = flat.truncate();
    if flat.z < 0.0 {
        at = (Vec2::ONE - Vec2::new(at.y.abs(), at.x.abs())) * Vec2::ONE.copysign(at);
    }
    let [x, y] = at.to_array().map(|value| (value * MIDDLE + MIDDLE).round() as u32);
    x | y << 15 | (kind as u32) << 30
}

pub fn pack_normal(direction: impl Into<Vec3>) -> u32 {
    pack(direction.into(), Kind::Right)
}

pub fn unpack(packed: u32) -> (Vec3, Kind) {
    let kind = match packed >> 30 {
        0 => return (Vec3::ZERO, Kind::None),
        1 => Kind::Right,
        2 => Kind::Left,
        _ => Kind::Shade,
    };
    let at = Vec2::new((packed & 0x7fff) as f32, (packed >> 15 & 0x7fff) as f32) / MIDDLE - 1.0;
    let deep = 1.0 - at.x.abs() - at.y.abs();
    let fold = Vec2::splat((-deep).max(0.0)) * Vec2::ONE.copysign(at);
    ((at - fold).extend(deep).normalize(), kind)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Span {
    pub first: u32,
    pub count: u32,
    pub base: u32,
    pub wide: bool,
}

impl Span {
    pub fn add_to(self, spans: &mut Vec<Span>) {
        match spans.last_mut().filter(|last| (last.base, last.wide, last.first + last.count) == (self.base, self.wide, self.first)) {
            Some(last) => last.count += self.count,
            None => spans.push(self),
        }
    }
}

#[derive(Default)]
pub struct Halves {
    words: Vec<u32>,
    count: usize,
}

impl Halves {
    fn pack(mut words: Vec<u32>, spans: &[Span]) -> Self {
        let count = words.len();
        for span in spans {
            for at in span.first as usize..(span.first + span.count) as usize {
                let value = (words[at] - span.base) as u16;
                cast_slice_mut::<u32, u16>(&mut words)[at] = value;
            }
        }
        words.truncate(count.div_ceil(2));
        words.shrink_to_fit();
        Self { words, count }
    }
}

impl Deref for Halves {
    type Target = [u16];

    fn deref(&self) -> &[u16] {
        &cast_slice(&self.words)[..self.count]
    }
}

impl DerefMut for Halves {
    fn deref_mut(&mut self) -> &mut [u16] {
        &mut cast_slice_mut(&mut self.words)[..self.count]
    }
}

pub enum Indices {
    Narrow(Halves, Vec<Span>),
    Wide(Vec<u32>),
}

impl Default for Indices {
    fn default() -> Self {
        Self::Narrow(Halves::default(), Vec::new())
    }
}

fn windows(indices: &[u32], corners: usize) -> Option<Vec<Span>> {
    let mut spans = Vec::new();
    let (mut first, mut low, mut high) = (0, u32::MAX, 0);
    for (at, group) in indices.chunks_exact(corners).enumerate() {
        let (under, over) = group.iter().fold((low, high), |(low, high), index| (low.min(*index), high.max(*index)));
        if (over - under) as usize >= NARROW {
            spans.push(Span { first: first as u32, count: (at * corners - first) as u32, base: low, wide: false });
            if spans.len() * SHORT > at * corners + NARROW {
                return None;
            }
            first = at * corners;
            (low, high) = group.iter().fold((u32::MAX, 0), |(low, high), index| (low.min(*index), high.max(*index)));
            if (high - low) as usize >= NARROW {
                return None;
            }
        } else {
            (low, high) = (under, over);
        }
    }
    spans.push(Span { first: first as u32, count: (indices.len() - first) as u32, base: low, wide: false });
    Some(spans)
}

impl Indices {
    pub fn new(indices: Vec<u32>, corners: usize, count: usize) -> Self {
        let spans = match count {
            _ if indices.is_empty() => return Self::default(),
            0..=NARROW => vec![Span { first: 0, count: indices.len() as u32, base: 0, wide: false }],
            _ => match windows(&indices, corners) {
                Some(spans) => spans,
                None => return Self::Wide(indices),
            },
        };
        Self::Narrow(Halves::pack(indices, &spans), spans)
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Narrow(indices, _) => indices.len(),
            Self::Wide(indices) => indices.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = u32> {
        let (narrow, spans, wide): (&[u16], &[Span], &[u32]) = match self {
            Self::Narrow(indices, spans) => (indices, spans, &[]),
            Self::Wide(indices) => (&[], &[], indices),
        };
        let narrow = spans.iter().flat_map(|span| narrow[span.first as usize..(span.first + span.count) as usize].iter().map(|index| *index as u32 + span.base));
        narrow.chain(wide.iter().copied())
    }

    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Narrow(indices, _) => cast_slice(indices),
            Self::Wide(indices) => cast_slice(indices),
        }
    }

    pub fn size(&self) -> usize {
        self.bytes().len()
    }

    pub fn place(&mut self, first: u32, count: usize, end: usize, shared: &mut Option<u32>) -> usize {
        match self {
            Self::Narrow(indices, spans) if count <= NARROW => {
                let base = *shared.get_or_insert(first);
                let base = if (first - base) as usize + count <= NARROW { base } else { *shared.insert(first) };
                indices.iter_mut().for_each(|index| *index += (first - base) as u16);
                spans.iter_mut().for_each(|span| span.base = base);
                end
            }
            Self::Narrow(_, spans) => {
                *shared = None;
                spans.iter_mut().for_each(|span| span.base += first);
                end
            }
            Self::Wide(indices) => {
                *shared = None;
                indices.iter_mut().for_each(|index| *index += first);
                end.next_multiple_of(4)
            }
        }
    }

    pub fn spans(&self, start: usize) -> Vec<Span> {
        match self {
            Self::Narrow(_, spans) => spans.iter().map(|span| Span { first: (start / 2) as u32 + span.first, ..*span }).collect(),
            Self::Wide(indices) => vec![Span { first: (start / 4) as u32, count: indices.len() as u32, base: 0, wide: true }],
        }
    }

    pub fn triangle(&self, at: usize) -> [u32; 3] {
        let first = at * 3;
        match self {
            Self::Narrow(indices, spans) => {
                let base = spans[spans.partition_point(|span| span.first as usize <= first) - 1].base;
                [0, 1, 2].map(|corner| indices[first + corner] as u32 + base)
            }
            Self::Wide(indices) => [0, 1, 2].map(|corner| indices[first + corner]),
        }
    }

    pub fn triangles(&self) -> impl Iterator<Item = [u32; 3]> {
        let mut indices = self.iter();
        std::iter::from_fn(move || Some([indices.next()?, indices.next()?, indices.next()?]))
    }
}

#[derive(Default)]
pub struct Geometry {
    pub count: usize,
    pub first: u32,
    pub index_start: usize,
    pub batch: usize,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<u32>,
    pub tangents: Vec<u32>,
    pub uvs: Vec<[f32; 2]>,
    pub half_uvs: Vec<[u16; 2]>,
    pub second_uvs: Vec<[f32; 2]>,
    pub colors: Vec<[u16; 4]>,
    pub skin: Vec<SkinVertex>,
    pub indices: Indices,
}

impl Geometry {
    pub fn uv(&self, at: usize) -> Option<[f32; 2]> {
        self.half_uvs.get(at).map(|uv| uv.map(whole)).or_else(|| self.uvs.get(at).copied())
    }

    pub fn widen_uvs(&mut self) {
        let halves = std::mem::take(&mut self.half_uvs);
        self.uvs.extend(halves.into_iter().map(|uv| uv.map(whole)));
    }

    pub fn stream(&self, stream: usize) -> &[u8] {
        match stream {
            POSITION => cast_slice(&self.positions),
            NORMAL => cast_slice(&self.normals),
            TANGENT => cast_slice(&self.tangents),
            UV if !self.half_uvs.is_empty() => cast_slice(&self.half_uvs),
            UV => cast_slice(&self.uvs),
            SECOND_UV => cast_slice(&self.second_uvs),
            COLORS => cast_slice(&self.colors),
            _ => cast_slice(&self.skin),
        }
    }

    pub fn free(&mut self, stream: usize) {
        match stream {
            POSITION => self.positions = Vec::new(),
            NORMAL => self.normals = Vec::new(),
            TANGENT => self.tangents = Vec::new(),
            UV => (self.uvs, self.half_uvs) = Default::default(),
            SECOND_UV => self.second_uvs = Vec::new(),
            COLORS => self.colors = Vec::new(),
            _ => self.skin = Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directions_survive_packing() {
        for axis in [Vec3::X, Vec3::NEG_X, Vec3::Y, Vec3::NEG_Y, Vec3::Z, Vec3::NEG_Z] {
            assert_eq!(unpack(pack(axis, Kind::Right)), (axis, Kind::Right));
        }
        for i in 0..20_000 {
            let y = 1.0 - 2.0 * (i as f32 + 0.5) / 20_000.0;
            let around = Vec2::from_angle(i as f32 * 2.399_963) * (1.0 - y * y).sqrt();
            let direction = Vec3::new(around.x, y, around.y);
            let (back, kind) = unpack(pack(direction * 3.0, Kind::Left));
            assert_eq!(kind, Kind::Left);
            assert!(back.distance(direction) < 2e-4, "{direction} {back}");
        }
        assert_eq!(unpack(pack(Vec3::Y, Kind::Shade)), (Vec3::Y, Kind::Shade));
        assert_eq!(unpack(pack(Vec3::ZERO, Kind::Right)), (Vec3::ZERO, Kind::None));
        assert_eq!(unpack(pack(Vec3::NAN, Kind::Right)), (Vec3::ZERO, Kind::None));
    }

    #[test]
    fn halves_are_exact_or_refused() {
        for bits in 0..=u16::MAX {
            let value = whole(bits);
            if bits >> 10 & 31 == 0 && bits & 0x7fff != 0 || bits >> 10 & 31 == 31 {
                continue;
            }
            assert_eq!(half(value), Some(bits), "{value}");
        }
        assert_eq!([0.0, 0.5, 1.0, -2.0, 65504.0].map(|value| half(value).map(whole)), [0.0, 0.5, 1.0, -2.0, 65504.0].map(Some));
        assert_eq!([0.1, 65536.0, 1e-9, f32::NAN, f32::INFINITY, 2049.0].map(half), [None; 6]);
    }

    #[test]
    fn indices_come_back_the_same_from_every_shape() {
        let strip = |count: u32| -> Vec<u32> { (0..count).flat_map(|i| [i, i + 1, i + 2]).collect() };
        for (list, count, narrow, spans) in [(strip(100), 102, true, 1), (strip(65_533), 65_535, true, 1), (strip(65_534), 65_536, true, 2), (strip(200_000), 200_002, true, 4), ((0..60_000).flat_map(|i| [i, 199_999 - i, i + 1]).collect(), 200_000, false, 0)] {
            let kept = Indices::new(list.clone(), 3, count);
            assert!(kept.iter().eq(list.iter().copied()), "{count}");
            assert!(kept.triangles().flatten().eq(list.iter().copied()), "{count}");
            assert!((0..list.len() / 3).all(|at| kept.triangle(at) == list[at * 3..at * 3 + 3]), "{count}");
            assert_eq!(kept.len(), list.len());
            match kept {
                Indices::Narrow(_, found) => assert!(narrow && found.len() == spans, "{count} {}", found.len()),
                Indices::Wide(_) => assert!(!narrow, "{count}"),
            }
        }
        assert!(Indices::new(Vec::new(), 3, 0).is_empty());
    }
}
