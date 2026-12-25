use super::builder::{Builder, Edge, Look, Part, colored, linear_color, placed, plain, z_up};
use super::mesh::{Corners, Layer};
use super::xml::{Tag, Tags};
use super::{Archive, archive, entry, names, unpack};
use crate::disk::Input;
use crate::geometry::quantize;
use crate::gltf::File;
use anyhow::{Context, Result, bail, ensure};
use glam::{Mat4, Vec3, Vec4};
use roxmltree::{Document, Node};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::Path;

const ROOT: &str = "3D/3dmodel.model";
const DEEPEST: usize = 32;
const NONE: u32 = u32::MAX;
const SHAPE: &str = "focusviewer";

enum Paint {
    Colors(Vec<[u16; 4]>),
    Texture { material: usize, uvs: Vec<[f32; 2]> },
}

#[derive(Default)]
struct Shape {
    points: Vec<[f32; 3]>,
    triangles: Vec<u32>,
    paints: Vec<[u32; 4]>,
}

#[derive(Default)]
struct Painted {
    vertex: Vec<u32>,
    colors: Vec<[u16; 4]>,
    uvs: Vec<[f32; 2]>,
}

struct Object {
    parts: Vec<Part>,
    mesh: Option<Option<usize>>,
    components: Vec<(String, u32, Mat4)>,
    support: bool,
}

type Key = (String, u32);

fn word<'a>(node: &Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes().find(|attribute| attribute.name() == name).map(|attribute| attribute.value())
}

fn number<T: std::str::FromStr>(node: &Node, name: &str) -> Option<T> {
    word(node, name)?.trim().parse().ok()
}

fn matrix(node: &Node) -> Mat4 {
    let values: Vec<f32> = word(node, "transform").unwrap_or_default().split_ascii_whitespace().filter_map(|value| value.parse().ok()).collect();
    let Ok([a, b, c, d, e, f, g, h, i, x, y, z]) = <[f32; 12]>::try_from(values) else { return Mat4::IDENTITY };
    Mat4::from_cols(Vec4::new(a, b, c, 0.0), Vec4::new(d, e, f, 0.0), Vec4::new(g, h, i, 0.0), Vec4::new(x, y, z, 1.0))
}

fn color(text: &str) -> [u16; 4] {
    let hex = text.trim().trim_start_matches('#');
    let part = |at: usize| hex.get(at..at + 2).and_then(|pair| u8::from_str_radix(pair, 16).ok()).map(|value| value as f32 / 255.0);
    let [r, g, b] = linear_color([part(0).unwrap_or(0.6), part(2).unwrap_or(0.6), part(4).unwrap_or(0.6)]);
    [r, g, b, part(6).unwrap_or(1.0)].map(quantize)
}

fn values<const N: usize, T: std::str::FromStr + Copy>(tag: &Tag, names: [&[u8]; N], rest: T) -> [T; N] {
    let mut out = [rest; N];
    for (name, value) in tag.attributes() {
        if let Some(at) = names.iter().position(|known| *known == name) {
            out[at] = value.parse().unwrap_or(rest);
        }
    }
    out
}

fn skim(from: impl Read) -> Result<(String, Vec<Shape>)> {
    let mut tags = Tags::new(from)?;
    let mut out = Vec::new();
    let mut shapes: Vec<Shape> = Vec::new();
    let mut spare = Vec::new();
    let mut within = None;
    while tags.text(if within.is_some() { &mut spare } else { &mut out })? {
        spare.clear();
        let tag = tags.tag()?;
        let Some((list, shape)) = within.zip(shapes.last_mut()) else {
            match tag.name() {
                b"mesh" if !tag.closes() => {
                    tag.copy_with(&mut out, &format!(" {SHAPE}=\"{}\"", shapes.len()));
                    shapes.push(Shape::default());
                    continue;
                }
                b"vertices" if tag.opens() => within = Some("vertices"),
                b"triangles" if tag.opens() => within = Some("triangles"),
                _ => {}
            }
            tag.copy(&mut out);
            continue;
        };
        match tag.name() {
            _ if tag.closes() => {
                if tag.name() == list.as_bytes() {
                    within = None;
                    tag.copy(&mut out);
                }
            }
            b"vertex" => shape.points.push(values(&tag, [b"x", b"y", b"z"], 0.0)),
            b"triangle" => {
                let [a, b, c, paint @ ..] = values(&tag, [b"v1", b"v2", b"v3", b"pid", b"p1", b"p2", b"p3"], NONE);
                if paint != [NONE; 4] {
                    shape.paints.resize(shape.triangles.len() / 3, [NONE; 4]);
                    shape.paints.push(paint);
                }
                shape.triangles.extend([a, b, c]);
            }
            _ => {}
        }
    }
    Ok((String::from_utf8(out).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()), shapes))
}

struct Model {
    archive: Archive,
    builder: Builder,
    objects: HashMap<Key, Object>,
    paints: HashMap<Key, Paint>,
    plain: usize,
    painted: usize,
    painted_glass: usize,
}

impl Model {
    fn load(&mut self, path: &str, loaded: &mut Vec<String>) -> Result<Vec<(Key, Mat4)>> {
        loaded.push(path.to_string());
        let (source, mut shapes) = skim(entry(&mut self.archive, path)?)?;
        let document = Document::parse(&source)?;
        let mut pictures: HashMap<u32, (String, Look)> = HashMap::new();
        let mut others = Vec::new();
        for node in document.descendants().filter(Node::is_element) {
            let id = number::<u32>(&node, "id");
            match (node.tag_name().name(), id) {
                ("basematerials", Some(id)) => {
                    let colors = node.children().filter(|child| child.has_tag_name_local("base")).map(|base| color(word(&base, "displaycolor").unwrap_or_default())).collect();
                    self.paints.insert((path.into(), id), Paint::Colors(colors));
                }
                ("colorgroup", Some(id)) => {
                    let colors = node.children().filter(|child| child.has_tag_name_local("color")).map(|base| color(word(&base, "color").unwrap_or_default())).collect();
                    self.paints.insert((path.into(), id), Paint::Colors(colors));
                }
                ("texture2d", Some(id)) => {
                    let wrap = |name| match word(&node, name) {
                        Some("mirror") => Edge::Mirror,
                        Some("clamp" | "none") => Edge::Clamp,
                        _ => Edge::Repeat,
                    };
                    let look = Look { nearest: word(&node, "filter") == Some("nearest"), wrap: [wrap("tilestyleu"), wrap("tilestylev")] };
                    pictures.insert(id, (word(&node, "path").unwrap_or_default().to_string(), look));
                }
                ("texture2dgroup", Some(id)) => {
                    let mut material = colored();
                    if let Some((name, look)) = number::<u32>(&node, "texid").and_then(|texture| pictures.get(&texture)) {
                        material.name = Path::new(name).file_stem().map(|stem| stem.to_string_lossy().into_owned());
                        match unpack(&mut self.archive, name) {
                            Ok(bytes) => {
                                let image = self.builder.embedded(bytes);
                                material.pbr_metallic_roughness.base_color_texture = Some(self.builder.texture(image, *look));
                                material.alpha_mode = Some("BLEND".into());
                            }
                            Err(_) => self.builder.missing("A texture", name),
                        }
                    }
                    let material = self.builder.material(material);
                    let uvs = node.children().filter(|child| child.has_tag_name_local("tex2coord")).map(|spot| [number(&spot, "u").unwrap_or(0.0), 1.0 - number::<f32>(&spot, "v").unwrap_or(0.0)]).collect();
                    self.paints.insert((path.into(), id), Paint::Texture { material, uvs });
                }
                ("object", Some(id)) => {
                    let mut object = Object { parts: Vec::new(), mesh: None, components: Vec::new(), support: matches!(word(&node, "type"), Some("support" | "other")) };
                    for child in node.children().filter(Node::is_element) {
                        match child.tag_name().name() {
                            "mesh" => {
                                let shape = number::<usize>(&child, SHAPE).and_then(|at| shapes.get_mut(at)).map(std::mem::take).unwrap_or_default();
                                object.parts = self.mesh(path, &node, shape)?;
                            }
                            "components" => {
                                for component in child.children().filter(|child| child.has_tag_name_local("component")) {
                                    let from = word(&component, "path").unwrap_or(path).to_string();
                                    if !loaded.contains(&from) && !others.contains(&from) {
                                        others.push(from.clone());
                                    }
                                    object.components.push((from, number(&component, "objectid").context("a component has no object")?, matrix(&component)));
                                }
                            }
                            _ => {}
                        }
                    }
                    self.objects.insert((path.into(), id), object);
                }
                _ => {}
            }
        }
        let mut items = Vec::new();
        for item in document.descendants().filter(|node| node.has_tag_name_local("item")) {
            let from = word(&item, "path").unwrap_or(path).to_string();
            if !loaded.contains(&from) && !others.contains(&from) {
                others.push(from.clone());
            }
            items.push(((from, number(&item, "objectid").context("an item has no object")?), matrix(&item)));
        }
        for other in others {
            if !loaded.contains(&other) {
                self.load(&other, loaded)?;
            }
        }
        Ok(items)
    }

    fn mesh(&self, path: &str, object: &Node, shape: Shape) -> Result<Vec<Part>> {
        let Shape { points, triangles, paints } = shape;
        ensure!(triangles.iter().all(|corner| (*corner as usize) < points.len()), "a face uses vertices that do not exist");
        let whole = (number::<u32>(object, "pid"), number::<u32>(object, "pindex"));
        let find = |group: Option<u32>| group.and_then(|group| self.paints.get(&(path.to_string(), group)));
        if paints.is_empty() && find(whole.0).is_none() {
            return Ok(vec![Corners { vertex: triangles, ..Default::default() }.part(&points, self.plain).0]);
        }
        let mut groups: BTreeMap<usize, Painted> = BTreeMap::new();
        let known = |value: u32| Some(value).filter(|value| *value != NONE);
        let mut last = (whole.0, find(whole.0));
        for (at, corners) in triangles.as_chunks::<3>().0.iter().enumerate() {
            let [group, first, second, third] = paints.get(at).copied().unwrap_or([NONE; 4]).map(known);
            let group = group.or(whole.0);
            let spots = match first {
                Some(_) => [first, second.or(first), third.or(first)],
                None => [whole.1; 3],
            };
            if last.0 != group {
                last = (group, find(group));
            }
            let (material, colors, uvs) = match last.1 {
                Some(Paint::Colors(list)) => {
                    let colors = spots.map(|spot| spot.and_then(|spot| list.get(spot as usize)).copied().unwrap_or_else(|| [0.55, 0.55, 0.55, 1.0].map(quantize)));
                    (if colors.iter().any(|color| color[3] < u16::MAX) { self.painted_glass } else { self.painted }, Some(colors), None)
                }
                Some(Paint::Texture { material, uvs }) => (*material, None, Some(spots.map(|spot| spot.and_then(|spot| uvs.get(spot as usize)).copied().unwrap_or_default()))),
                None => (self.plain, None, None),
            };
            let group = groups.entry(material).or_default();
            group.vertex.extend(corners);
            group.colors.extend(colors.into_iter().flatten());
            group.uvs.extend(uvs.into_iter().flatten());
        }
        drop((triangles, paints));
        Ok(groups.into_iter().map(|(material, Painted { vertex, colors, uvs })| Corners { vertex, colors: Layer::Corners(colors), uvs: Layer::Corners(uvs), ..Default::default() }.part(&points, material).0).collect())
    }

    fn place(&mut self, key: &Key, matrix: Mat4, parent: usize, depth: usize) -> Result<()> {
        if depth > DEEPEST {
            bail!("the objects are nested too deeply");
        }
        let Some(object) = self.objects.get_mut(key) else { return Ok(()) };
        if object.support {
            return Ok(());
        }
        let (parts, components) = (std::mem::take(&mut object.parts), object.components.clone());
        let mesh = match object.mesh {
            Some(mesh) => mesh,
            None => *object.mesh.insert(self.builder.mesh(parts)),
        };
        let mut node = placed(matrix);
        node.mesh = mesh;
        let node = self.builder.node(parent, node);
        components.into_iter().try_for_each(|(path, id, matrix)| self.place(&(path, id), matrix, node, depth + 1))
    }
}

trait Local {
    fn has_tag_name_local(&self, name: &str) -> bool;
}

impl Local for Node<'_, '_> {
    fn has_tag_name_local(&self, name: &str) -> bool {
        self.is_element() && self.tag_name().name() == name
    }
}

pub fn read(input: Input) -> Result<File> {
    let archive = archive(input)?;
    let names = names(&archive);
    let root = names.iter().find(|name| name.eq_ignore_ascii_case(ROOT)).or_else(|| names.iter().find(|name| name.ends_with(".model"))).context("the file has no model in it")?;
    let mut builder = Builder::new(None, z_up() * Mat4::from_scale(Vec3::splat(0.001)));
    let (plain, painted) = (builder.material(plain()), builder.material(colored()));
    let mut glass = colored();
    glass.alpha_mode = Some("BLEND".into());
    let painted_glass = builder.material(glass);
    let mut model = Model { archive, builder, objects: HashMap::new(), paints: HashMap::new(), plain, painted, painted_glass };
    let root = format!("/{root}");
    let items = model.load(&root, &mut Vec::new())?;
    for (key, matrix) in &items {
        model.place(key, *matrix, 0, 0)?;
    }
    if items.is_empty() {
        let keys: Vec<Key> = model.objects.keys().cloned().collect();
        keys.iter().try_for_each(|key| model.place(key, Mat4::IDENTITY, 0, 0))?;
    }
    Ok(model.builder.finish())
}
