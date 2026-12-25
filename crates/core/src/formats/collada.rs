use super::builder::{Builder, Look, Part, Shape, Shift, Track, guess_cutout, linear_color, moved, placed, plain, sheared, surface, z_up};
use super::mesh::{Corners, Layer, Links, strongest, triangulate};
use super::xml::Tags;
use crate::disk::{Input, Reader};
use crate::geometry::{pack_normal, quantize};
use crate::gltf::{File, Material, Node as Placed, percent_decode};
use crate::image::Feed;
use anyhow::{Context, Result, ensure};
use glam::{Mat4, Quat, Vec3};
use roxmltree::{Document, Node};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::f32::consts::FRAC_PI_2;
use std::io::Read;
use std::path::Path;

const DEEPEST: usize = 128;
const MOST_NODES: usize = 200_000;
const WIDEST_TURN: f32 = 60.0;

type Xml<'a> = Node<'a, 'a>;
type MeshKey<'a> = (&'a str, Vec<(&'a str, &'a str)>);

fn all<'a>(node: Xml<'a>, name: &'a str) -> impl Iterator<Item = Xml<'a>> {
    node.children().filter(move |child| child.is_element() && child.tag_name().name() == name)
}

fn one<'a>(node: Xml<'a>, name: &'a str) -> Option<Xml<'a>> {
    all(node, name).next()
}

fn at<'a>(node: Xml<'a>, path: &[&'a str]) -> Option<Xml<'a>> {
    path.iter().try_fold(node, |node, name| one(node, name))
}

fn numbers(node: Xml) -> Vec<f32> {
    node.text().unwrap_or_default().split_ascii_whitespace().map(|word| word.parse().unwrap_or(0.0)).collect()
}

#[derive(Default)]
struct Lists {
    floats: Vec<Vec<f32>>,
    whole: Vec<Vec<u32>>,
}

impl Lists {
    fn skim(from: impl Read) -> Result<(String, Self)> {
        let mut tags = Tags::new(from)?;
        let mut lists = Self::default();
        let mut out = Vec::new();
        while tags.text(&mut out)? {
            let tag = tags.tag()?;
            tag.copy(&mut out);
            let place = match tag.name() {
                b"float_array" if tag.opens() => {
                    let mut list = Vec::new();
                    tags.words(|word| list.push(word.parse().unwrap_or(0.0)))?;
                    list.shrink_to_fit();
                    lists.floats.push(list);
                    lists.floats.len() - 1
                }
                b"p" | b"v" | b"vcount" if tag.opens() => {
                    let mut list = Vec::new();
                    tags.words(|word| list.push(word.parse().unwrap_or(u32::MAX)))?;
                    list.shrink_to_fit();
                    lists.whole.push(list);
                    lists.whole.len() - 1
                }
                _ => continue,
            };
            out.extend_from_slice(place.to_string().as_bytes());
        }
        Ok((String::from_utf8(out).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()), lists))
    }

    fn floats(&self, node: Xml) -> &[f32] {
        node.text().and_then(|place| self.floats.get(place.parse::<usize>().ok()?)).map_or(&[], Vec::as_slice)
    }

    fn whole(&self, node: Xml) -> &[u32] {
        node.text().and_then(|place| self.whole.get(place.parse::<usize>().ok()?)).map_or(&[], Vec::as_slice)
    }
}

fn reference<'a>(node: Xml<'a>, name: &str) -> &'a str {
    node.attribute(name).unwrap_or_default().trim_start_matches('#')
}

struct Source<'a> {
    floats: &'a [f32],
    names: Vec<&'a str>,
    stride: usize,
}

impl<'a> Source<'a> {
    fn rows<const N: usize, T>(&self, turn: impl Fn([f32; N]) -> T) -> Vec<T> {
        (0..self.count() as u32).filter_map(|index| self.row(index)).map(turn).collect()
    }

    fn triples(&self) -> Cow<'a, [[f32; 3]]> {
        if self.stride == 3 { self.floats.as_chunks::<3>().0.into() } else { self.rows(|normal| normal).into() }
    }

    fn row<const N: usize>(&self, index: u32) -> Option<[f32; N]> {
        let start = (index as usize).checked_mul(self.stride)?;
        let row = self.floats.get(start..start + self.stride)?;
        Some(std::array::from_fn(|i| row.get(i).copied().unwrap_or(if i == 3 { 1.0 } else { 0.0 })))
    }

    fn count(&self) -> usize {
        self.floats.len() / self.stride
    }
}

struct Group<'a> {
    symbol: &'a str,
    corners: Corners<'a>,
    lines: Vec<u32>,
}

struct Mesh<'a> {
    points: Cow<'a, [[f32; 3]]>,
    groups: Vec<Group<'a>>,
}

struct Skin<'a> {
    bind: Mat4,
    joints: Vec<&'a str>,
    inverse: Vec<Mat4>,
    weights: Vec<([u16; 4], [f32; 4])>,
}

struct Curve {
    times: Vec<f32>,
    values: Vec<f32>,
    stride: usize,
    step: bool,
    tangents: Option<(Vec<f32>, Vec<f32>)>,
}

impl Curve {
    fn sample(&self, time: f32, component: usize) -> f32 {
        let value = |key: usize| self.values.get(key * self.stride + component).copied().unwrap_or(0.0);
        let next = self.times.partition_point(|key| *key <= time);
        if next == 0 || next == self.times.len() || self.step {
            return value(next.saturating_sub(1));
        }
        let key = next - 1;
        let (start, end) = (self.times[key], self.times[next]);
        if let Some((into, out)) = &self.tangents {
            let x = [start, out[key * 2], into[next * 2], end];
            let y = [value(key), out[key * 2 + 1], into[next * 2 + 1], value(next)];
            let at = |p: [f32; 4], t: f32| (1.0 - t).powi(3) * p[0] + 3.0 * t * (1.0 - t).powi(2) * p[1] + 3.0 * t * t * (1.0 - t) * p[2] + t.powi(3) * p[3];
            let (mut low, mut high) = (0.0f32, 1.0f32);
            for _ in 0..24 {
                let middle = (low + high) / 2.0;
                if at(x, middle) < time { low = middle } else { high = middle }
            }
            return at(y, (low + high) / 2.0);
        }
        value(key) + (value(next) - value(key)) * (time - start) / (end - start).max(1e-9)
    }
}

struct Channel<'a> {
    sid: &'a str,
    member: &'a str,
    curve: Curve,
}

fn rows(values: &[f32]) -> Mat4 {
    <[f32; 16]>::try_from(values).map_or(Mat4::IDENTITY, |values| Mat4::from_cols_array(&values).transpose())
}

fn step_matrix(kind: &str, v: &[f32]) -> Option<Mat4> {
    let get = |i: usize| v.get(i).copied().unwrap_or(0.0);
    Some(match kind {
        "matrix" => rows(v),
        "translate" => Mat4::from_translation(Vec3::new(get(0), get(1), get(2))),
        "scale" => Mat4::from_scale(Vec3::new(get(0), get(1), get(2))),
        "rotate" => Vec3::new(get(0), get(1), get(2)).try_normalize().map_or(Mat4::IDENTITY, |axis| Mat4::from_axis_angle(axis, get(3).to_radians())),
        "lookat" => Mat4::look_at_rh(Vec3::new(get(0), get(1), get(2)), Vec3::new(get(3), get(4), get(5)), Vec3::new(get(6), get(7), get(8))).inverse(),
        _ => return None,
    })
}

fn steps(node: Xml<'_>) -> Vec<(&str, &str, Vec<f32>)> {
    node.children().filter(|child| matches!(child.tag_name().name(), "matrix" | "translate" | "scale" | "rotate" | "lookat")).map(|child| (child.tag_name().name(), child.attribute("sid").unwrap_or_default(), numbers(child))).collect()
}

fn slots(kind: &str, member: &str) -> Vec<usize> {
    if let Some(cell) = member.strip_prefix('(') {
        let numbers: Vec<usize> = cell.split(['(', ')']).filter_map(|word| word.parse().ok()).collect();
        return match numbers[..] {
            [column, row] => vec![row * 4 + column],
            [only] => vec![only],
            _ => Vec::new(),
        };
    }
    match member.to_ascii_uppercase().as_str() {
        "X" => vec![0],
        "Y" => vec![1],
        "Z" => vec![2],
        "ANGLE" => vec![3],
        _ if kind == "matrix" => (0..16).collect(),
        _ if kind == "rotate" => (0..4).collect(),
        _ => (0..3).collect(),
    }
}

struct Import<'a> {
    builder: Builder,
    lists: &'a Lists,
    root: Xml<'a>,
    ids: HashMap<&'a str, Xml<'a>>,
    sids: HashMap<&'a str, usize>,
    nodes: HashMap<&'a str, (usize, Xml<'a>)>,
    materials: HashMap<&'a str, usize>,
    meshes: HashMap<MeshKey<'a>, usize>,
    skinned: Vec<(usize, Xml<'a>)>,
    default: Option<usize>,
    count: usize,
}

impl<'a> Import<'a> {
    fn source(&self, id: &str) -> Option<Source<'a>> {
        let node = *self.ids.get(id)?;
        let stride = at(node, &["technique_common", "accessor"]).and_then(|accessor| accessor.attribute("stride")?.parse().ok()).unwrap_or(1).max(1);
        let floats = one(node, "float_array").map(|node| self.lists.floats(node)).unwrap_or_default();
        let names = node.children().find(|child| matches!(child.tag_name().name(), "Name_array" | "IDREF_array")).and_then(|child| child.text()).map(|text| text.split_ascii_whitespace().collect()).unwrap_or_default();
        Some(Source { floats, names, stride })
    }

    fn input(&self, node: Xml<'a>, semantic: &str) -> Option<Source<'a>> {
        let input = all(node, "input").find(|input| input.attribute("semantic") == Some(semantic))?;
        self.source(reference(input, "source"))
    }

    fn mesh(&self, id: &str) -> Option<Mesh<'a>> {
        let node = one(*self.ids.get(id)?, "mesh")?;
        let vertices = one(node, "vertices")?;
        let points = self.input(vertices, "POSITION")?;
        let mut out = Mesh { points: points.triples(), groups: Vec::new() };
        for shape in node.children().filter(|child| child.is_element()) {
            let kind = shape.tag_name().name();
            if !matches!(kind, "triangles" | "polylist" | "polygons" | "trifans" | "tristrips" | "lines" | "linestrips") {
                continue;
            }
            let inputs: Vec<(&str, usize, &str)> = all(shape, "input").map(|input| (input.attribute("semantic").unwrap_or_default(), input.attribute("offset").and_then(|offset| offset.parse().ok()).unwrap_or(0), reference(input, "source"))).collect();
            let step = inputs.iter().map(|(_, offset, _)| offset + 1).max().unwrap_or(1);
            let find = |semantic: &str| {
                let own = inputs.iter().find(|(name, ..)| *name == semantic).map(|(_, offset, source)| (*offset, *source));
                let shared = || all(vertices, "input").find(|input| input.attribute("semantic") == Some(semantic)).and_then(|input| Some((inputs.iter().find(|(name, ..)| *name == "VERTEX")?.1, reference(input, "source"))));
                own.or_else(shared).and_then(|(offset, source)| Some((offset, self.source(source)?))).filter(|(_, source)| !source.floats.is_empty())
            };
            let Some((place, ..)) = inputs.iter().find(|(name, ..)| *name == "VERTEX").map(|(_, offset, _)| (*offset, ())) else { continue };
            let (normals, uvs, colors) = (find("NORMAL"), find("TEXCOORD"), find("COLOR"));
            let mut group = Group { symbol: shape.attribute("material").unwrap_or_default(), corners: Corners::default(), lines: Vec::new() };
            let counts = one(shape, "vcount").map(|node| self.lists.whole(node)).unwrap_or_default();
            let lists: Vec<&[u32]> = shape.children().filter_map(|child| if child.tag_name().name() == "ph" { one(child, "p") } else { Some(child).filter(|child| child.tag_name().name() == "p") }).map(|list| self.lists.whole(list)).collect();
            let inside = |index: u32| (index as usize) < out.points.len();
            let offsets = [&normals, &uvs, &colors].map(|layer| layer.as_ref().map(|(offset, _)| *offset));
            let mut links: [Links; 3] = std::array::from_fn(|_| Links::Own(Vec::new()));
            let straight = match lists[..] {
                [list] if kind == "triangles" => Some(&list[..list.len() / step / 3 * 3 * step]).filter(|list| list.iter().skip(place).step_by(step).all(|index| inside(*index))),
                _ => None,
            };
            if let Some(rows) = straight {
                group.corners.vertex = rows.iter().skip(place).step_by(step).copied().collect();
                links = offsets.map(|offset| Links::Column { rows, width: step, column: offset.unwrap_or(0) });
            }
            for indices in lists.iter().copied().filter(|_| straight.is_none()) {
                let total = indices.len() / step;
                let vertex = |corner: usize| indices[corner * step + place];
                let mut outline: Vec<Vec3> = Vec::new();
                let mut add = |ring: &[usize]| {
                    if !ring.iter().all(|corner| inside(vertex(*corner))) {
                        return;
                    }
                    outline.clear();
                    outline.extend(ring.iter().map(|corner| Vec3::from(out.points[vertex(*corner) as usize])));
                    triangulate(&outline, |triangle| {
                        for corner in triangle.map(|corner| ring[corner]) {
                            group.corners.vertex.push(vertex(corner));
                            for (links, offset) in links.iter_mut().zip(offsets) {
                                if let (Links::Own(links), Some(offset)) = (links, offset) {
                                    links.push(indices[corner * step + offset]);
                                }
                            }
                        }
                    });
                };
                match kind {
                    "triangles" => (0..total / 3).for_each(|i| add(&[i * 3, i * 3 + 1, i * 3 + 2])),
                    "polylist" => {
                        let (mut start, mut ring) = (0usize, Vec::new());
                        for count in counts {
                            let end = start.saturating_add(*count as usize);
                            if end > total {
                                break;
                            }
                            ring.clear();
                            ring.extend(start..end);
                            add(&ring);
                            start = end;
                        }
                    }
                    "polygons" => add(&(0..total).collect::<Vec<_>>()),
                    "trifans" => (2..total).for_each(|i| add(&[0, i - 1, i])),
                    "tristrips" => (2..total).for_each(|i| add(&if i % 2 == 0 { [i - 2, i - 1, i] } else { [i - 1, i - 2, i] })),
                    "lines" => group.lines.extend((0..total / 2).map(|i| [vertex(i * 2), vertex(i * 2 + 1)]).filter(|pair| pair.iter().all(|index| inside(*index))).flatten()),
                    _ => group.lines.extend((1..total).map(|i| [vertex(i - 1), vertex(i)]).filter(|pair| pair.iter().all(|index| inside(*index))).flatten()),
                }
            }
            let [normal_links, uv_links, color_links] = links;
            if let Some((_, source)) = &normals {
                group.corners.normals = Layer::Linked { list: source.rows(|normal: [f32; 3]| pack_normal(normal)).into(), links: normal_links, rest: 0 };
            }
            if let Some((_, source)) = &uvs {
                group.corners.uvs = Layer::Linked { list: source.rows(|[u, v]| [u, 1.0 - v]).into(), links: uv_links, rest: [0.0, 1.0] };
            }
            if let Some((_, source)) = &colors {
                let tint = |[r, g, b, a]: [f32; 4]| {
                    let [r, g, b] = linear_color([r, g, b]);
                    [r, g, b, a].map(quantize)
                };
                group.corners.colors = Layer::Linked { list: source.rows(tint).into(), links: color_links, rest: [u16::MAX; 4] };
            }
            out.groups.push(group);
        }
        Some(out)
    }

    fn skin(&self, node: Xml<'a>) -> Option<Skin<'a>> {
        let joints = one(node, "joints")?;
        let names = self.input(joints, "JOINT")?.names;
        let inverse = self.input(joints, "INV_BIND_MATRIX")?.floats.as_chunks::<16>().0.iter().map(|values| rows(values)).collect();
        let list = one(node, "vertex_weights")?;
        let offset = |semantic: &str| all(list, "input").find(|input| input.attribute("semantic") == Some(semantic)).and_then(|input| input.attribute("offset")?.parse::<usize>().ok());
        let (joint, weight) = (offset("JOINT")?, offset("WEIGHT")?);
        let step = all(list, "input").filter_map(|input| input.attribute("offset")?.parse::<usize>().ok()).max()? + 1;
        let values = self.input(list, "WEIGHT")?.floats;
        let indices = self.lists.whole(one(list, "v")?);
        let spare = names.len() as u16;
        let mut start = 0usize;
        let weights = self.lists.whole(one(list, "vcount")?)
            .iter()
            .map(|count| {
                let end = start.saturating_add(*count as usize);
                let pairs = (start..end.min(indices.len() / step)).map(|i| (indices[i * step + joint], indices[i * step + weight])).filter(|(joint, _)| (*joint as usize) < names.len()).map(|(joint, weight)| (joint as u16, values.get(weight as usize).copied().unwrap_or(0.0))).collect();
                start = end;
                strongest(pairs, spare)
            })
            .collect();
        Some(Skin { bind: one(node, "bind_shape_matrix").map_or(Mat4::IDENTITY, |node| rows(&numbers(node))), joints: names, inverse, weights })
    }

    fn picture(&mut self, effect: Xml<'a>, slot: Xml<'a>) -> Option<usize> {
        let name = one(slot, "texture")?.attribute("texture")?;
        let param = |sid: &str| effect.descendants().find(|node| node.tag_name().name() == "newparam" && node.attribute("sid") == Some(sid));
        let sampler = param(name).and_then(|param| one(param, "sampler2D"));
        let id = sampler
            .and_then(|sampler| {
                let direct = one(sampler, "instance_image").map(|image| reference(image, "url"));
                direct.or_else(|| at(param(one(sampler, "source")?.text()?.trim())?, &["surface", "init_from"])?.text().map(str::trim))
            })
            .unwrap_or(name);
        let from = one(*self.ids.get(id)?, "init_from")?;
        let path = one(from, "ref").unwrap_or(from).text()?.trim();
        let path = percent_decode(path.strip_prefix("file:///").or_else(|| path.strip_prefix("file://")).unwrap_or(path));
        Some(self.builder.file(&[&path]))
    }

    fn material(&mut self, id: &'a str) -> usize {
        if let Some(known) = self.materials.get(id) {
            return *known;
        }
        let effect = self.ids.get(id).and_then(|material| one(*material, "instance_effect")).and_then(|instance| self.ids.get(reference(instance, "url")).copied());
        let mut material = effect.and_then(|effect| self.effect(effect)).unwrap_or_else(plain);
        material.name = Some(id.to_string());
        let index = self.builder.material(material);
        self.materials.insert(id, index);
        index
    }

    fn effect(&mut self, effect: Xml<'a>) -> Option<Material> {
        let profile = one(effect, "profile_COMMON")?;
        let technique = one(profile, "technique")?;
        let model = technique.children().find(|child| matches!(child.tag_name().name(), "lambert" | "phong" | "blinn" | "constant"))?;
        let color = |name: &'a str| at(model, &[name, "color"]).map(numbers).filter(|color| color.len() >= 3).map(|color| (linear_color([color[0], color[1], color[2]]), [color[0], color[1], color[2], color.get(3).copied().unwrap_or(1.0)]));
        let float = |name: &'a str| at(model, &[name, "float"]).and_then(|node| numbers(node).first().copied());
        let constant = model.tag_name().name() == "constant";
        let base = one(model, "diffuse").and_then(|slot| self.picture(effect, slot));
        let glow = one(model, "emission").and_then(|slot| self.picture(effect, slot));
        let clear = one(model, "transparent");
        let mask = clear.and_then(|slot| self.picture(effect, slot));
        let zero = clear.and_then(|node| node.attribute("opaque")) == Some("RGB_ZERO");
        let amount = float("transparency").unwrap_or(1.0);
        let alpha = match color("transparent") {
            Some((_, [r, g, b, _])) if zero => 1.0 - (r * 0.212 + g * 0.716 + b * 0.072) * amount,
            Some((_, [.., a])) => a * amount,
            None => 1.0,
        };
        let alpha = if alpha < 0.01 || mask.is_some() { 1.0 } else { alpha.min(1.0) };
        let shine = float("shininess").map(|shine| if shine <= 1.0 { shine * 128.0 } else { shine });
        let roughness = shine.map_or(0.65, |shine| (2.0 / (shine + 2.0)).powf(0.25)).clamp(0.15, 1.0);
        let fill = if base.is_some() { [1.0; 3] } else { color("diffuse").map_or(if constant { [0.0; 3] } else { [0.55; 3] }, |(color, _)| color) };
        let mut material = surface(fill, alpha, 0.0, roughness);
        material.emissive_factor = if glow.is_some() { [1.0; 3] } else { color("emission").map_or([0.0; 3], |(color, _)| color) };
        if let Some(mut image) = base {
            match mask {
                Some(mask) if mask != image && !self.builder.is_missing(image) => {
                    image = self.builder.with_alpha(image, Feed::Opacity(mask));
                    material.alpha_mode = Some("BLEND".into());
                }
                Some(_) => material.alpha_mode = Some("BLEND".into()),
                None => guess_cutout(&mut material),
            }
            material.pbr_metallic_roughness.base_color_texture = Some(self.builder.texture(image, Look::default()));
        }
        if let Some(image) = glow {
            material.emissive_texture = Some(self.builder.texture(image, Look::default()));
        }
        if let Some(image) = effect.descendants().find(|node| matches!(node.tag_name().name(), "bump" | "normal")).and_then(|slot| self.picture(effect, slot)) {
            let image = self.builder.bump(image);
            material.normal_texture = Some(self.builder.texture(image, Look::default()));
        }
        Some(material)
    }

    fn bindings(&self, instance: Xml<'a>) -> Vec<(&'a str, &'a str)> {
        at(instance, &["bind_material", "technique_common"]).map(|list| all(list, "instance_material").map(|bound| (bound.attribute("symbol").unwrap_or_default(), reference(bound, "target"))).collect()).unwrap_or_default()
    }

    fn shown(&mut self, instance: Xml<'a>) -> Option<(usize, Option<Skin<'a>>, Vec<f32>)> {
        let url = reference(instance, "url");
        let bound = self.bindings(instance);
        let (mut geometry, mut skin, mut morph) = (url, None, None);
        while let Some(controller) = self.ids.get(geometry).filter(|node| node.tag_name().name() == "controller" && (skin.is_none() || morph.is_none())) {
            if let Some(node) = one(*controller, "skin") {
                skin = Some(self.skin(node)?);
                geometry = reference(node, "source");
            } else {
                let node = one(*controller, "morph")?;
                let targets = one(node, "targets")?;
                morph = Some((node.attribute("method") == Some("RELATIVE"), self.input(targets, "MORPH_TARGET")?.names, self.input(targets, "MORPH_WEIGHT").map(|weights| weights.floats.to_vec()).unwrap_or_default()));
                geometry = reference(node, "source");
            }
        }
        let weights = morph.as_ref().map(|(.., weights)| weights.clone()).unwrap_or_default();
        let key = (url, bound.clone());
        if let Some(known) = self.meshes.get(&key) {
            return Some((*known, skin, weights));
        }
        let mesh = self.mesh(geometry)?;
        let shapes: Vec<Vec<[f32; 3]>> = morph
            .iter()
            .flat_map(|(relative, names, _)| names.iter().map(move |name| (*relative, *name)))
            .map(|(relative, name)| {
                let points = self.mesh(name).map(|mesh| mesh.points).unwrap_or_default();
                mesh.points.iter().enumerate().map(|(index, base)| points.get(index).map_or([0.0; 3], |point| if relative { *point } else { [0, 1, 2].map(|axis| point[axis] - base[axis]) })).collect()
            })
            .collect();
        let mut parts = Vec::new();
        for group in mesh.groups {
            let target = bound.iter().find(|(symbol, _)| *symbol == group.symbol).map(|(_, target)| *target).unwrap_or(group.symbol);
            let material = if self.ids.contains_key(target) {
                self.material(target)
            } else {
                *self.default.get_or_insert_with(|| self.builder.material(plain()))
            };
            if !group.lines.is_empty() {
                parts.push(Part { positions: group.lines.iter().map(|index| mesh.points[*index as usize]).collect(), indices: (0..group.lines.len() as u32).collect(), shape: Shape::Lines, material: Some(material), ..Default::default() });
            }
            let (mut part, from) = group.corners.part(&mesh.points, material);
            part.targets = shapes.iter().map(|shape| Shift { positions: from.iter().map(|vertex| shape[*vertex as usize]).collect(), normals: Vec::new() }).collect();
            if let Some(skin) = &skin {
                let spare = ([skin.joints.len() as u16, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]);
                (part.joints, part.weights) = from.iter().map(|vertex| skin.weights.get(*vertex as usize).copied().unwrap_or(spare)).unzip();
            }
            parts.push(part);
        }
        let index = self.builder.mesh(parts)?;
        self.meshes.insert(key, index);
        Some((index, skin, weights))
    }

    fn visit(&mut self, node: Xml<'a>, parent: usize, depth: usize) -> Result<()> {
        self.count += 1;
        ensure!(depth < DEEPEST && self.count < MOST_NODES, "the scene is nested too deeply");
        let matrix = steps(node).iter().filter_map(|(kind, _, values)| step_matrix(kind, values)).fold(Mat4::IDENTITY, |all, step| all * step);
        let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
        let index = self.builder.node(parent, if sheared(matrix) { placed(matrix) } else { moved(translation, rotation, scale) });
        for name in [node.attribute("sid"), node.attribute("name"), node.attribute("id")].into_iter().flatten() {
            self.sids.entry(name).or_insert(index);
        }
        if let Some(id) = node.attribute("id") {
            self.nodes.entry(id).or_insert((index, node));
        }
        for child in node.children().filter(|child| child.is_element()) {
            match child.tag_name().name() {
                "node" => self.visit(child, index, depth + 1)?,
                "instance_node" => {
                    if let Some(target) = self.ids.get(reference(child, "url")).copied() {
                        self.visit(target, index, depth + 1)?;
                    }
                }
                "instance_geometry" => {
                    if let Some((mesh, ..)) = self.shown(child) {
                        self.builder.node(index, Placed { mesh: Some(mesh), ..Default::default() });
                    }
                }
                "instance_controller" => self.skinned.push((index, child)),
                _ => {}
            }
        }
        Ok(())
    }

    fn attach(&mut self, parent: usize, instance: Xml<'a>) {
        let Some((mesh, skin, weights)) = self.shown(instance) else { return };
        let skin = skin.map(|skin| {
            let mut joints: Vec<usize> = skin.joints.iter().map(|name| self.sids.get(name).copied().unwrap_or(parent)).collect();
            let mut inverse: Vec<Mat4> = skin.inverse.iter().map(|inverse| *inverse * skin.bind).collect();
            inverse.resize(joints.len(), skin.bind);
            joints.push(parent);
            inverse.push(skin.bind);
            self.builder.skin(joints, &inverse)
        });
        self.builder.node(parent, Placed { mesh: Some(mesh), skin, weights, ..Default::default() });
    }

    fn curve(&self, animation: Xml<'a>, channel: Xml<'a>) -> Option<Curve> {
        let sampler = *self.ids.get(reference(channel, "source")).filter(|node| node.tag_name().name() == "sampler").or(one(animation, "sampler").as_ref())?;
        let (times, values) = (self.input(sampler, "INPUT")?, self.input(sampler, "OUTPUT")?);
        let kind = self.input(sampler, "INTERPOLATION").and_then(|source| source.names.first().copied());
        let (into, out) = (self.input(sampler, "IN_TANGENT"), self.input(sampler, "OUT_TANGENT"));
        let full = times.floats.len() * 2;
        let tangents = into.zip(out).map(|(into, out)| (into.floats.to_vec(), out.floats.to_vec())).filter(|(into, out)| kind == Some("BEZIER") && values.stride == 1 && into.len() == full && out.len() == full);
        (!times.floats.is_empty()).then_some(Curve { times: times.floats.to_vec(), values: values.floats.to_vec(), stride: values.stride, step: kind == Some("STEP"), tangents })
    }

    fn animate(&mut self) {
        let mut moving: BTreeMap<&'a str, Vec<Channel<'a>>> = BTreeMap::new();
        for animation in self.root.descendants().filter(|node| node.tag_name().name() == "animation") {
            for channel in all(animation, "channel") {
                let Some((id, rest)) = channel.attribute("target").and_then(|target| target.split_once('/')) else { continue };
                let cut = rest.find(['.', '(']).unwrap_or(rest.len());
                let Some(curve) = self.curve(animation, channel) else { continue };
                moving.entry(id).or_default().push(Channel { sid: &rest[..cut], member: rest[cut..].trim_start_matches('.'), curve });
            }
        }
        let mut tracks = Vec::new();
        for (id, channels) in moving {
            let Some((node, source)) = self.nodes.get(id).copied() else { continue };
            let steps = steps(source);
            let mut times: Vec<f32> = channels.iter().flat_map(|channel| channel.curve.times.iter().copied()).collect();
            let wide = channels.iter().any(|channel| channel.curve.tangents.is_some() || (channel.member.eq_ignore_ascii_case("angle") && channel.curve.values.windows(2).any(|pair| (pair[1] - pair[0]).abs() > WIDEST_TURN)));
            times.sort_by(f32::total_cmp);
            if let (true, Some(first), Some(last)) = (wide, times.first().copied(), times.last().copied()) {
                times.extend((0..((last - first) * 30.0).min(20_000.0) as usize).map(|frame| first + frame as f32 / 30.0));
                times.sort_by(f32::total_cmp);
            }
            times.dedup();
            let (mut translations, mut rotations, mut scales) = (Vec::new(), Vec::new(), Vec::new());
            for time in &times {
                let mut matrix = Mat4::IDENTITY;
                for (kind, sid, values) in &steps {
                    let mut values = values.clone();
                    for channel in channels.iter().filter(|channel| channel.sid == *sid) {
                        for (component, slot) in slots(kind, channel.member).into_iter().enumerate() {
                            if let Some(value) = values.get_mut(slot) {
                                *value = channel.curve.sample(*time, component);
                            }
                        }
                    }
                    matrix *= step_matrix(kind, &values).unwrap_or(Mat4::IDENTITY);
                }
                let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
                translations.extend(translation.to_array());
                rotations.extend(rotation.to_array());
                scales.extend(scale.to_array());
            }
            if self.builder.node_mut(node).matrix.is_some() {
                *self.builder.node_mut(node) = Placed { children: std::mem::take(&mut self.builder.node_mut(node).children), ..moved(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE) };
            }
            for (path, values) in [("translation", translations), ("rotation", rotations), ("scale", scales)] {
                tracks.push(Track { node, path, step: false, times: times.clone(), values });
            }
        }
        self.builder.clip(None, tracks);
    }
}

pub fn read(input: Input, folder: Option<&Path>) -> Result<File> {
    let (text, lists) = Lists::skim(Reader::from(input))?;
    let document = Document::parse(&text)?;
    let root = document.root_element();
    ensure!(root.tag_name().name() == "COLLADA", "this is not a COLLADA file");
    let asset = one(root, "asset");
    let unit: f32 = asset.and_then(|asset| one(asset, "unit")?.attribute("meter")?.parse().ok()).filter(|unit| *unit > 0.0).unwrap_or(1.0);
    let up = match asset.and_then(|asset| one(asset, "up_axis")?.text()).map(str::trim) {
        Some("Z_UP") => z_up(),
        Some("X_UP") => Mat4::from_rotation_z(FRAC_PI_2),
        _ => Mat4::IDENTITY,
    };
    let ids = root.descendants().filter_map(|node| Some((node.attribute("id")?, node))).collect();
    let mut import = Import { builder: Builder::new(folder, up * Mat4::from_scale(Vec3::splat(unit))), lists: &lists, root, ids, sids: HashMap::new(), nodes: HashMap::new(), materials: HashMap::new(), meshes: HashMap::new(), skinned: Vec::new(), default: None, count: 0 };
    let scene = at(root, &["scene", "instance_visual_scene"]).and_then(|scene| import.ids.get(reference(scene, "url")).copied());
    let scene = scene.or_else(|| at(root, &["library_visual_scenes", "visual_scene"])).context("the file has no scene in it")?;
    for node in all(scene, "node") {
        import.visit(node, 0, 0)?;
    }
    for (parent, instance) in std::mem::take(&mut import.skinned) {
        import.attach(parent, instance);
    }
    import.animate();
    Ok(import.builder.finish())
}
