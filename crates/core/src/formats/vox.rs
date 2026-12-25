use super::builder::{Builder, Part, extend, linear, moved, placed, surface, z_up};
use crate::geometry::pack_normal;
use crate::gltf::{File, Node};
use anyhow::{Result, anyhow, ensure};
use dot_vox::{DotVoxData, Model, SceneNode};
use glam::{Mat3, Mat4, Quat, Vec3};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};

const DEEPEST: usize = 64;

fn material(data: &DotVoxData, index: u8, builder: &mut Builder) -> usize {
    let color = data.palette[index as usize];
    let base = [color.r, color.g, color.b].map(|value| linear(value as f32 / 255.0));
    let look = data.materials.iter().find(|material| material.id == index as u32 + 1);
    let number = |name: &str| look.and_then(|look| look.properties.get(name)).and_then(|value| value.parse::<f32>().ok());
    let kind = look.and_then(|look| look.material_type()).unwrap_or("_diffuse");
    let alpha = if kind == "_glass" || kind == "_blend" { 1.0 - number("_alpha").or(number("_trans")).or(number("_weight")).unwrap_or(0.5).clamp(0.0, 0.95) } else { 1.0 };
    let metallic = if kind == "_metal" || kind == "_blend" { number("_metal").or(number("_weight")).unwrap_or(1.0) } else { 0.0 };
    let roughness = if kind == "_diffuse" { 0.7 } else { number("_rough").unwrap_or(0.1) };
    let mut material = surface(base, alpha * color.a.max(1) as f32 / 255.0, metallic, roughness);
    if kind == "_emit" {
        let strength = number("_emit").or(number("_weight")).unwrap_or(1.0) * (1.0 + number("_flux").unwrap_or(0.0));
        material.emissive_factor = base;
        extend(&mut material, "KHR_materials_emissive_strength", json!({ "emissiveStrength": strength.max(0.0) * 2.0 }));
    }
    builder.material(material)
}

fn parts(model: &Model, data: &DotVoxData, solid: &[bool], materials: &mut HashMap<u8, usize>, builder: &mut Builder) -> Vec<Part> {
    let size = [model.size.x, model.size.y, model.size.z].map(|side| side as usize);
    let step = [1, size[0], size[0] * size[1]];
    let mut grid = vec![0u16; size.iter().product()];
    for voxel in &model.voxels {
        let place = [voxel.x, voxel.y, voxel.z].map(usize::from);
        if place.iter().zip(size).all(|(at, side)| *at < side) {
            grid[place[0] + place[1] * step[1] + place[2] * step[2]] = voxel.i as u16 + 1;
        }
    }
    let middle = size.map(|side| (side / 2) as f32);
    let mut parts: BTreeMap<u8, Part> = BTreeMap::new();
    for axis in 0..3 {
        let (across, down) = ((axis + 1) % 3, (axis + 2) % 3);
        let mut mask = vec![0u16; size[across] * size[down]];
        for side in [0usize, 1] {
            for layer in 0..size[axis] {
                for v in 0..size[down] {
                    for u in 0..size[across] {
                        let at = layer * step[axis] + u * step[across] + v * step[down];
                        let edge = if side == 1 { layer + 1 == size[axis] } else { layer == 0 };
                        let beside = if edge { 0 } else { grid[if side == 1 { at + step[axis] } else { at - step[axis] }] };
                        let hidden = beside != 0 && (beside == grid[at] || solid[beside as usize - 1]);
                        mask[u + v * size[across]] = if hidden { 0 } else { grid[at] };
                    }
                }
                for v in 0..size[down] {
                    let mut u = 0;
                    while u < size[across] {
                        let color = mask[u + v * size[across]];
                        if color == 0 {
                            u += 1;
                            continue;
                        }
                        let same = |u: usize, v: usize| mask[u + v * size[across]] == color;
                        let wide = (u + 1..size[across]).find(|u| !same(*u, v)).unwrap_or(size[across]) - u;
                        let tall = (v + 1..size[down]).find(|v| !(u..u + wide).all(|u| same(u, *v))).unwrap_or(size[down]) - v;
                        (v..v + tall).for_each(|v| mask[u + v * size[across]..][..wide].fill(0));
                        let index = (color - 1) as u8;
                        let part = parts.entry(index).or_insert_with(|| Part { material: Some(*materials.entry(index).or_insert_with(|| material(data, index, builder))), ..Default::default() });
                        let first = part.positions.len() as u32;
                        let mut normal = [0.0; 3];
                        normal[axis] = side as f32 * 2.0 - 1.0;
                        for (du, dv) in [(0, 0), (wide, 0), (wide, tall), (0, tall)] {
                            let mut place = [0.0; 3];
                            place[axis] = (layer + side) as f32 - middle[axis];
                            place[across] = (u + du) as f32 - middle[across];
                            place[down] = (v + dv) as f32 - middle[down];
                            part.positions.push(place);
                            part.normals.push(pack_normal(normal));
                        }
                        let turn = if side == 1 { [0, 1, 2, 0, 2, 3] } else { [0, 2, 1, 0, 3, 2] };
                        part.indices.extend(turn.map(|corner| first + corner));
                        u += wide;
                    }
                }
            }
        }
    }
    parts.into_values().collect()
}

fn orientation(packed: u8) -> Option<Mat3> {
    let (first, second) = ((packed & 3) as usize, (packed >> 2 & 3) as usize);
    if first == second || first > 2 || second > 2 {
        return None;
    }
    let row = |axis: usize, bit: u8| if packed >> bit & 1 == 1 { -Vec3::AXES[axis] } else { Vec3::AXES[axis] };
    Some(Mat3::from_cols(row(first, 4), row(second, 5), row(3 - first - second, 6)).transpose())
}

struct Walk<'a> {
    data: &'a DotVoxData,
    meshes: Vec<Option<usize>>,
}

impl Walk<'_> {
    fn visit(&self, builder: &mut Builder, index: u32, parent: usize, depth: usize) -> Result<()> {
        ensure!(depth < DEEPEST, "the scene is nested too deeply");
        match self.data.scenes.get(index as usize) {
            Some(SceneNode::Transform { attributes, frames, child, layer_id }) => {
                let off = |value: Option<&String>| value.is_some_and(|value| value == "1");
                if off(attributes.get("_hidden")) || self.data.layers.get(*layer_id as usize).is_some_and(|layer| layer.hidden()) {
                    return Ok(());
                }
                let frame = frames.first();
                let shift = frame.and_then(|frame| frame.position()).map_or(Vec3::ZERO, |at| Vec3::new(at.x as f32, at.y as f32, at.z as f32));
                let turn = frame.and_then(|frame| frame.attributes.get("_r")).and_then(|turn| orientation(turn.parse().ok()?)).unwrap_or(Mat3::IDENTITY);
                let matrix = Mat4::from_translation(shift) * Mat4::from_mat3(turn);
                let node = builder.node(parent, placed(matrix));
                self.visit(builder, *child, node, depth + 1)
            }
            Some(SceneNode::Group { children, .. }) => children.iter().try_for_each(|child| self.visit(builder, *child, parent, depth + 1)),
            Some(SceneNode::Shape { models, .. }) => {
                if let Some(mesh) = models.first().and_then(|model| *self.meshes.get(model.model_id as usize)?) {
                    builder.node(parent, Node { mesh: Some(mesh), ..Default::default() });
                }
                Ok(())
            }
            None => Ok(()),
        }
    }
}

pub fn read(bytes: &[u8]) -> Result<File> {
    let data = dot_vox::load_bytes(bytes).map_err(|error| anyhow!("{error}"))?;
    ensure!(data.palette.len() >= 256, "the palette is cut short");
    let solid: Vec<bool> = (0..256u32).map(|index| !data.materials.iter().any(|material| material.id == index + 1 && matches!(material.material_type(), Some("_glass" | "_blend")))).collect();
    let mut builder = Builder::new(None, z_up());
    let mut materials = HashMap::new();
    let meshes = data.models.iter().map(|model| parts(model, &data, &solid, &mut materials, &mut builder)).collect::<Vec<_>>();
    let meshes: Vec<Option<usize>> = meshes.into_iter().map(|parts| builder.mesh(parts)).collect();
    if data.scenes.is_empty() {
        for mesh in &meshes {
            builder.node(0, Node { mesh: *mesh, ..moved(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE) });
        }
    } else {
        Walk { data: &data, meshes }.visit(&mut builder, 0, 0, 0)?;
    }
    Ok(builder.finish())
}
