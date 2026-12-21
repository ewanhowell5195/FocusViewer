use super::builder::{Builder, Look, Part, guess_cutout, linear_color, plain, shift_uv, surface, z_up};
use super::mesh::{Corners, pick};
use crate::gltf::{File, TextureInfo};
use crate::image::Feed;
use anyhow::{Context, Result, ensure};
use glam::Vec3;
use std::collections::HashMap;
use std::path::Path;

const HEADER: usize = 6;

struct Chunks<'a> {
    data: &'a [u8],
}

impl<'a> Iterator for Chunks<'a> {
    type Item = (u16, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let kind = u16::from_le_bytes(self.data.get(..2)?.try_into().ok()?);
        let size = u32::from_le_bytes(self.data.get(2..6)?.try_into().ok()?) as usize;
        if size < HEADER {
            return None;
        }
        let end = size.min(self.data.len());
        let body = &self.data[HEADER..end];
        self.data = &self.data[end..];
        Some((kind, body))
    }
}

fn chunks(data: &[u8]) -> Chunks<'_> {
    Chunks { data }
}

fn name(data: &[u8]) -> (String, &[u8]) {
    let end = data.iter().position(|byte| *byte == 0).unwrap_or(data.len());
    (String::from_utf8_lossy(&data[..end]).into_owned(), data.get(end + 1..).unwrap_or_default())
}

fn short(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn float(data: &[u8], at: usize) -> Option<f32> {
    Some(f32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn floats<const N: usize>(data: &[u8]) -> Vec<[f32; N]> {
    let count = short(data, 0).unwrap_or(0) as usize;
    let values: Vec<f32> = data.get(2..).unwrap_or_default().as_chunks::<4>().0.iter().map(|bytes| f32::from_le_bytes(*bytes)).collect();
    values.as_chunks::<N>().0.iter().take(count).copied().collect()
}

fn color(data: &[u8]) -> Option<[f32; 3]> {
    chunks(data).find_map(|(kind, body)| match kind {
        0x0010 | 0x0013 => Some([float(body, 0)?, float(body, 4)?, float(body, 8)?]),
        0x0011 | 0x0012 => Some([*body.first()?, *body.get(1)?, *body.get(2)?].map(|value| value as f32 / 255.0)),
        _ => None,
    })
}

fn percent(data: &[u8]) -> Option<f32> {
    chunks(data).find_map(|(kind, body)| match kind {
        0x0030 => Some(short(body, 0)? as f32 / 100.0),
        0x0031 => float(body, 0),
        _ => None,
    })
}

fn texture(data: &[u8], builder: &mut Builder) -> Option<(usize, TextureInfo)> {
    let (mut file, mut scale, mut offset) = (None, [1.0f32; 2], [0.0f32; 2]);
    for (kind, body) in chunks(data) {
        let value = float(body, 0);
        match kind {
            0xa300 => file = Some(name(body).0),
            0xa354 => scale[1] = value?,
            0xa356 => scale[0] = value?,
            0xa358 => offset[0] = value?,
            0xa35a => offset[1] = value?,
            _ => {}
        }
    }
    let image = builder.file(&[&file.filter(|file| !file.is_empty())?]);
    let mut info = builder.texture(image, Look::default());
    shift_uv(&mut info, [[scale[0], 0.0, offset[0]], [0.0, scale[1], offset[1]]]);
    Some((image, info))
}

fn material(data: &[u8], builder: &mut Builder) -> (String, usize) {
    let mut title = String::new();
    let (mut base, mut glow, mut shine, mut through) = ([0.6; 3], 0.0, 0.25, 0.0);
    let (mut skin, mut mask, mut bump) = (None, None, None);
    for (kind, body) in chunks(data) {
        match kind {
            0xa000 => title = name(body).0,
            0xa020 => base = linear_color(color(body).unwrap_or(base)),
            0xa040 => shine = percent(body).unwrap_or(shine),
            0xa050 => through = percent(body).unwrap_or(through),
            0xa084 => glow = percent(body).unwrap_or(glow),
            0xa200 => skin = texture(body, builder),
            0xa210 => mask = texture(body, builder),
            0xa230 => bump = texture(body, builder),
            _ => {}
        }
    }
    if skin.is_some() {
        base = [1.0; 3];
    }
    let mut out = surface(base, 1.0 - through.clamp(0.0, 0.95), 0.0, (1.0 - shine * 0.8).clamp(0.2, 1.0));
    out.emissive_factor = base.map(|value| value * glow);
    if let Some((image, mut info)) = skin {
        match mask {
            Some((mask, _)) if !builder.is_missing(image) => {
                let image = builder.with_alpha(image, Feed::Opacity(mask));
                info.index = builder.texture(image, Look::default()).index;
                out.alpha_mode = Some("BLEND".into());
            }
            _ => guess_cutout(&mut out),
        }
        if glow > 0.0 {
            out.emissive_texture = Some(info.clone());
        }
        out.pbr_metallic_roughness.base_color_texture = Some(info);
    }
    if let Some((image, mut info)) = bump {
        let image = builder.bump(image);
        info.index = builder.texture(image, Look::default()).index;
        out.normal_texture = Some(info);
    }
    out.name = Some(title.clone());
    (title, builder.material(out))
}

fn object(data: &[u8], materials: &HashMap<String, usize>, default: usize) -> Vec<Part> {
    let (mut points, mut uvs, mut faces, mut smoothing, mut groups) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (kind, body) in chunks(data) {
        match kind {
            0x4110 => points = floats::<3>(body),
            0x4140 => uvs = floats::<2>(body),
            0x4120 => {
                let count = short(body, 0).unwrap_or(0) as usize;
                let rows = body.get(2..).unwrap_or_default();
                faces = rows.as_chunks::<8>().0.iter().take(count).map(|row| [0, 2, 4].map(|at| u16::from_le_bytes([row[at], row[at + 1]]) as u32)).collect::<Vec<_>>();
                for (kind, body) in chunks(rows.get(count * 8..).unwrap_or_default()) {
                    match kind {
                        0x4130 => {
                            let (title, rest) = name(body);
                            let count = short(rest, 0).unwrap_or(0) as usize;
                            groups.push((materials.get(&title).copied().unwrap_or(default), (0..count).filter_map(|i| short(rest, 2 + i * 2)).map(usize::from).collect::<Vec<_>>()));
                        }
                        0x4150 => smoothing = body.as_chunks::<4>().0.iter().map(|row| u32::from_le_bytes(*row)).collect(),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    let mut taken = vec![false; faces.len()];
    groups.iter().flat_map(|(_, list)| list).for_each(|face| {
        if let Some(slot) = taken.get_mut(*face) {
            *slot = true;
        }
    });
    groups.push((default, (0..faces.len()).filter(|face| !taken[*face]).collect()));

    let corner = |index: u32| points.get(index as usize).copied();
    let smooth = smoothing.iter().any(|mask| *mask != 0);
    let mut around: HashMap<u32, Vec<usize>> = HashMap::new();
    let cross: Vec<Vec3> = faces
        .iter()
        .map(|face| match face.map(corner) {
            [Some(a), Some(b), Some(c)] => (Vec3::from(b) - Vec3::from(a)).cross(Vec3::from(c) - Vec3::from(a)),
            _ => Vec3::ZERO,
        })
        .collect();
    if smooth {
        faces.iter().enumerate().for_each(|(index, face)| face.iter().for_each(|vertex| around.entry(*vertex).or_default().push(index)));
    }
    groups
        .into_iter()
        .map(|(material, list)| {
            let list: Vec<usize> = list.into_iter().filter(|face| faces.get(*face).is_some_and(|face| face.iter().all(|index| corner(*index).is_some()))).collect();
            let vertex: Vec<u32> = list.iter().flat_map(|face| faces[*face]).collect();
            let mut normals = Vec::new();
            for face in list.iter().filter(|_| smooth) {
                let own = smoothing.get(*face).copied().unwrap_or(0);
                for vertex in faces[*face] {
                    let total: Vec3 = around[&vertex].iter().filter(|other| *other == face || smoothing.get(**other).copied().unwrap_or(0) & own != 0).map(|other| cross[*other]).sum();
                    normals.push(total.normalize_or_zero().to_array());
                }
            }
            let uvs = if uvs.len() == points.len() { pick(&uvs, vertex.iter().map(|index| *index as usize)) } else { Vec::new() };
            let uvs = uvs.into_iter().map(|[u, v]| [u, 1.0 - v]).collect();
            Corners { vertex, normals, uvs, ..Default::default() }.part(&points, material).0
        })
        .collect()
}

pub fn read(bytes: &[u8], folder: Option<&Path>) -> Result<File> {
    let (kind, main) = chunks(bytes).next().context("the file is cut short")?;
    ensure!(kind == 0x4d4d, "this is not a 3DS file");
    let mut builder = Builder::new(folder, z_up());
    let default = builder.material(plain());
    let edit: Vec<(u16, &[u8])> = chunks(main).filter(|(kind, _)| *kind == 0x3d3d).flat_map(|(_, body)| chunks(body)).collect();
    let materials: HashMap<String, usize> = edit.iter().filter(|(kind, _)| *kind == 0xafff).map(|(_, body)| material(body, &mut builder)).collect();
    for (_, body) in edit.iter().filter(|(kind, _)| *kind == 0x4000) {
        for (_, mesh) in chunks(name(body).1).filter(|(kind, _)| *kind == 0x4100) {
            builder.show(0, object(mesh, &materials, default));
        }
    }
    Ok(builder.finish())
}
