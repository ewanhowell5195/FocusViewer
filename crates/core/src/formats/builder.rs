use crate::gltf::{Accessor, Animation, AnimationSampler, BufferView, Channel, Document, File, GuiLight, HALF, Image, Material, Mesh, Node, PACKED, PbrMetallicRoughness, Primitive, Rows, Sampler, Scene, Skin, Target, Texture, TextureInfo, percent_decode};
use crate::image::{Feed, Source};
use crate::scene::{SHADE, UNSURE_ALPHA};
use bytemuck::NoUninit;
use glam::{Mat4, Quat, Vec3};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const FLOAT: u32 = 5126;
const UINT: u32 = 5125;
const USHORT: u32 = 5123;
const NEAREST: u32 = 9728;
const CLAMP: u32 = 33071;
const MIRROR: u32 = 33648;

const TEXTURE_FOLDERS: [&str; 12] = ["textures", "texture", "tex", "maps", "images", "materials", "../textures", "../texture", "../tex", "../maps", "../images", "../materials"];
const IMAGE_EXTENSIONS: [&str; 10] = ["png", "jpg", "jpeg", "tga", "webp", "bmp", "dds", "tif", "tiff", "psd"];

#[derive(Default)]
pub struct Part {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<u32>,
    pub shades: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub half_uvs: Vec<[u16; 2]>,
    pub colors: Vec<[u16; 4]>,
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
    pub narrow: Vec<u16>,
    pub targets: Vec<Shift>,
    pub shape: Shape,
    pub material: Option<usize>,
}

impl Part {
    pub fn narrowed(mut self) -> Self {
        if self.positions.len() <= u16::MAX as usize {
            self.narrow = std::mem::take(&mut self.indices).into_iter().map(|index| index as u16).collect();
        }
        self
    }
}

#[derive(Default)]
pub struct Shift {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shape {
    Points = 0,
    Lines = 1,
    #[default]
    Triangles = 4,
}

#[derive(Default, Clone, Copy, PartialEq)]
pub enum Edge {
    #[default]
    Repeat,
    Clamp,
    Mirror,
}

#[derive(Default, Clone, Copy, PartialEq)]
pub struct Look {
    pub nearest: bool,
    pub wrap: [Edge; 2],
}

pub struct Track {
    pub node: usize,
    pub path: &'static str,
    pub step: bool,
    pub times: Vec<f32>,
    pub values: Vec<f32>,
}

pub struct Builder {
    document: Document,
    rows: Vec<Arc<dyn Rows>>,
    images: Vec<Source>,
    files: HashMap<String, usize>,
    folder: Option<PathBuf>,
    pub problems: Vec<String>,
    gui: Option<(usize, GuiLight)>,
}

pub fn linear(value: f32) -> f32 {
    if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
}

pub fn linear_color([r, g, b]: [f32; 3]) -> [f32; 3] {
    [linear(r), linear(g), linear(b)]
}

pub fn surface([r, g, b]: [f32; 3], alpha: f32, metallic: f32, roughness: f32) -> Material {
    Material {
        pbr_metallic_roughness: PbrMetallicRoughness { base_color_factor: [r, g, b, alpha], metallic_factor: metallic, roughness_factor: roughness, ..Default::default() },
        alpha_mode: (alpha < 1.0).then(|| "BLEND".into()),
        alpha_cutoff: 0.5,
        double_sided: Some(true),
        ..Default::default()
    }
}

pub fn plain() -> Material {
    surface([0.55, 0.55, 0.55], 1.0, 0.0, 0.55)
}

pub fn colored() -> Material {
    surface([1.0, 1.0, 1.0], 1.0, 0.0, 0.6)
}

pub fn extend(material: &mut Material, name: &str, value: Value) {
    if !material.extensions.is_object() {
        material.extensions = json!({});
    }
    material.extensions[name] = value;
}

pub fn placed(matrix: Mat4) -> Node {
    Node { matrix: (matrix != Mat4::IDENTITY).then(|| matrix.to_cols_array()), ..Default::default() }
}

pub fn moved(translation: Vec3, rotation: Quat, scale: Vec3) -> Node {
    Node { translation: Some(translation.to_array()), rotation: Some(rotation.to_array()), scale: Some(scale.to_array()), ..Default::default() }
}

pub fn sheared(matrix: Mat4) -> bool {
    let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
    !Mat4::from_scale_rotation_translation(scale, rotation, translation).abs_diff_eq(matrix, 1e-4 * matrix.to_cols_array().iter().fold(1.0, |a: f32, b| a.max(b.abs())))
}

pub fn z_up() -> Mat4 {
    Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2)
}

pub fn shift_uv(info: &mut TextureInfo, [[a, b, x], [c, d, y]]: [[f32; 3]; 2]) {
    if [[a, b, x], [c, d, y]] == [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
        return;
    }
    let angle = c.atan2(a);
    let tall = d * angle.cos() - b * angle.sin();
    info.extensions = json!({ "KHR_texture_transform": { "offset": [b + x, 1.0 - d - y], "rotation": angle, "scale": [a.hypot(c), tall] } });
}

pub fn guess_cutout(material: &mut Material) {
    material.alpha_mode.get_or_insert_with(|| UNSURE_ALPHA.into());
}

impl Builder {
    pub fn new(folder: Option<&Path>, root: Mat4) -> Self {
        let document = Document { nodes: vec![placed(root)], ..Default::default() };
        Self { document, rows: Vec::new(), images: Vec::new(), files: HashMap::new(), folder: folder.map(Path::to_path_buf), problems: Vec::new(), gui: None }
    }

    fn accessor<T: NoUninit + Send + Sync>(&mut self, mut rows: Vec<T>, component_type: u32, shape: &str) -> usize {
        rows.shrink_to_fit();
        self.document.buffer_views.push(BufferView::default());
        self.document.accessors.push(Accessor { buffer_view: Some(self.rows.len()), component_type, count: rows.len(), shape: shape.into(), ..Default::default() });
        self.rows.push(Arc::new(rows));
        self.document.accessors.len() - 1
    }

    pub fn mesh(&mut self, parts: Vec<Part>) -> Option<usize> {
        let mut primitives = Vec::new();
        for part in parts {
            if part.positions.is_empty() || (part.indices.is_empty() && part.narrow.is_empty() && part.shape != Shape::Points) {
                continue;
            }
            let mut attributes = HashMap::from([("POSITION".to_string(), self.accessor(part.positions, FLOAT, "VEC3"))]);
            let mut add = |name: &str, accessor: usize| attributes.insert(name.to_string(), accessor);
            if !part.normals.is_empty() {
                add("NORMAL", self.accessor(part.normals, PACKED, "SCALAR"));
            }
            if !part.shades.is_empty() {
                add(SHADE, self.accessor(part.shades, FLOAT, "VEC3"));
            }
            if !part.uvs.is_empty() {
                add("TEXCOORD_0", self.accessor(part.uvs, FLOAT, "VEC2"));
            }
            if !part.half_uvs.is_empty() {
                add("TEXCOORD_0", self.accessor(part.half_uvs, HALF, "VEC2"));
            }
            if !part.colors.is_empty() {
                let colors = self.accessor(part.colors, USHORT, "VEC4");
                self.document.accessors[colors].normalized = true;
                add("COLOR_0", colors);
            }
            if !part.joints.is_empty() {
                add("JOINTS_0", self.accessor(part.joints, USHORT, "VEC4"));
                add("WEIGHTS_0", self.accessor(part.weights, FLOAT, "VEC4"));
            }
            let targets = part
                .targets
                .into_iter()
                .map(|target| {
                    let mut shift = HashMap::from([("POSITION".to_string(), self.accessor(target.positions, FLOAT, "VEC3"))]);
                    if !target.normals.is_empty() {
                        shift.insert("NORMAL".to_string(), self.accessor(target.normals, FLOAT, "VEC3"));
                    }
                    shift
                })
                .collect();
            let indices = match (part.indices.is_empty(), part.narrow.is_empty()) {
                (false, _) => Some(self.accessor(part.indices, UINT, "SCALAR")),
                (true, false) => Some(self.accessor(part.narrow, USHORT, "SCALAR")),
                _ => None,
            };
            primitives.push(Primitive { attributes, indices, material: part.material, mode: part.shape as u32, targets, extensions: Value::Null });
        }
        if primitives.is_empty() {
            return None;
        }
        self.document.meshes.push(Mesh { primitives, weights: Vec::new() });
        Some(self.document.meshes.len() - 1)
    }

    pub fn node(&mut self, parent: usize, node: Node) -> usize {
        let index = self.document.nodes.len();
        self.document.nodes.push(node);
        self.document.nodes[parent].children.push(index);
        index
    }

    pub fn node_mut(&mut self, index: usize) -> &mut Node {
        &mut self.document.nodes[index]
    }

    pub fn show(&mut self, parent: usize, parts: Vec<Part>) {
        if let Some(mesh) = self.mesh(parts) {
            self.node(parent, Node { mesh: Some(mesh), ..Default::default() });
        }
    }

    pub fn gui(&mut self, parts: Vec<Part>, light: GuiLight) {
        let Some(mesh) = self.mesh(parts) else { return };
        self.document.nodes.push(Node { mesh: Some(mesh), ..Default::default() });
        let gui = Scene { nodes: vec![self.document.nodes.len() - 1] };
        self.document.scenes = vec![Scene { nodes: vec![0] }, gui];
        self.document.scene = Some(0);
        self.gui = Some((1, light));
    }

    pub fn skin(&mut self, joints: Vec<usize>, inverse: &[Mat4]) -> usize {
        let rows: Vec<[f32; 16]> = inverse.iter().map(Mat4::to_cols_array).collect();
        let inverse_bind_matrices = Some(self.accessor(rows, FLOAT, "MAT4"));
        self.document.skins.push(Skin { joints, inverse_bind_matrices });
        self.document.skins.len() - 1
    }

    pub fn clip(&mut self, name: Option<String>, tracks: Vec<Track>) {
        if tracks.is_empty() {
            return;
        }
        let mut animation = Animation { name, ..Default::default() };
        for track in tracks {
            animation.channels.push(Channel { sampler: animation.samplers.len(), target: Target { node: Some(track.node), path: track.path.into() } });
            let interpolation = track.step.then(|| "STEP".into());
            animation.samplers.push(AnimationSampler { input: self.accessor(track.times, FLOAT, "SCALAR"), output: self.accessor(track.values, FLOAT, "SCALAR"), interpolation });
        }
        self.document.animations.push(animation);
    }

    pub fn material(&mut self, material: Material) -> usize {
        self.document.materials.push(material);
        self.document.materials.len() - 1
    }

    pub fn textured(&self, material: usize) -> bool {
        let material = &self.document.materials[material];
        let pbr = &material.pbr_metallic_roughness;
        let maps = [&pbr.base_color_texture, &pbr.metallic_roughness_texture, &material.normal_texture, &material.occlusion_texture, &material.emissive_texture];
        maps.into_iter().any(Option::is_some)
    }

    fn image(&mut self, source: Source) -> usize {
        self.images.push(source);
        self.document.images.push(Image::default());
        self.images.len() - 1
    }

    pub fn embedded(&mut self, bytes: Vec<u8>) -> usize {
        self.image(Source::Bytes(bytes))
    }

    pub fn find(&self, name: &str) -> Option<PathBuf> {
        let folder = self.folder.as_ref()?;
        let parts: Vec<&str> = name.split(['/', '\\']).filter(|part| !part.is_empty() && *part != ".").collect();
        let file = *parts.last()?;
        let absolute = name.starts_with(['/', '\\']) || name.contains(':');
        let mut places = Vec::new();
        if !absolute {
            places.push(parts.join("/"));
        }
        let below = parts.iter().rposition(|part| *part == ".." || part.contains(':')).map_or(0, |at| at + 1);
        places.extend((below.max(parts.len().saturating_sub(4))..parts.len()).map(|from| parts[from..].join("/")));
        places.extend(TEXTURE_FOLDERS.iter().map(|place| format!("{place}/{file}")));
        places.retain(|place| !place.contains(':'));
        places.iter().map(|place| folder.join(place)).find(|path| path.is_file())
    }

    fn find_image(&self, name: &str) -> Option<PathBuf> {
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        self.find(name).or_else(|| self.find(&percent_decode(name))).or_else(|| IMAGE_EXTENSIONS.iter().find_map(|extension| self.find(&format!("{stem}.{extension}"))))
    }

    pub fn file(&mut self, names: &[&str]) -> usize {
        let name = names.iter().copied().find(|name| !name.is_empty()).unwrap_or_default();
        if let Some(known) = self.files.get(name) {
            return *known;
        }
        let source = match names.iter().find_map(|name| self.find_image(name)) {
            Some(path) => Source::File(path),
            None => Source::Missing(name.rsplit(['/', '\\']).next().unwrap_or(name).to_string()),
        };
        let index = self.image(source);
        self.files.insert(name.to_string(), index);
        index
    }

    pub fn bump(&mut self, image: usize) -> usize {
        self.image(Source::Bump(image))
    }

    pub fn mix(&mut self, mut feeds: [Feed; 4]) -> usize {
        for feed in &mut feeds {
            if let Feed::From { image, .. } = feed
                && let Source::Missing(name) = &self.images[*image]
            {
                self.problems.push(format!("A texture is missing: \"{name}\" could not be found"));
                *feed = Feed::Value(255);
            }
        }
        self.image(Source::Mix(feeds))
    }

    pub fn with_alpha(&mut self, image: usize, alpha: Feed) -> usize {
        let [r, g, b] = [0, 1, 2].map(|channel| Feed::From { image, channel, invert: false });
        self.mix([r, g, b, alpha])
    }

    pub fn missing(&mut self, what: &str, name: &str) {
        let problem = format!("{what} is missing: \"{name}\" could not be found");
        if !self.problems.contains(&problem) {
            self.problems.push(problem);
        }
    }

    pub fn is_missing(&self, image: usize) -> bool {
        matches!(self.images[image], Source::Missing(_))
    }

    pub fn texture(&mut self, image: usize, look: Look) -> TextureInfo {
        let wrap = |edge| match edge {
            Edge::Repeat => None,
            Edge::Clamp => Some(CLAMP),
            Edge::Mirror => Some(MIRROR),
        };
        self.document.samplers.push(Sampler { mag_filter: look.nearest.then_some(NEAREST), min_filter: None, wrap_s: wrap(look.wrap[0]), wrap_t: wrap(look.wrap[1]) });
        self.document.textures.push(Texture { sampler: Some(self.document.samplers.len() - 1), source: Some(image), extensions: Value::Null });
        TextureInfo { index: self.document.textures.len() - 1, tex_coord: 0, scale: 1.0, strength: 1.0, extensions: Value::Null }
    }

    pub fn again(&mut self, image: usize, like: &TextureInfo) -> TextureInfo {
        let sampler = self.document.textures[like.index].sampler;
        self.document.textures.push(Texture { sampler, source: Some(image), extensions: Value::Null });
        TextureInfo { index: self.document.textures.len() - 1, ..like.clone() }
    }

    pub fn finish(self) -> File {
        let mut file = File::made(self.document, self.rows, self.images, self.problems);
        file.gui = self.gui;
        file
    }
}
