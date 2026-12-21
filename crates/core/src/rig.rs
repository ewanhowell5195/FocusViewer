use crate::gltf::{Document, File, Node};
use anyhow::{Context, Result, ensure};
use glam::{Mat4, Quat, Vec3, Vec4};

#[derive(Clone, Copy)]
struct Local {
    translation: Vec3,
    rotation: Quat,
    scale: Vec3,
    matrix: Option<Mat4>,
}

impl Local {
    fn new(node: &Node) -> Self {
        Self {
            translation: node.translation.map_or(Vec3::ZERO, Vec3::from),
            rotation: node.rotation.map_or(Quat::IDENTITY, |r| Quat::from_array(r).normalize()),
            scale: node.scale.map_or(Vec3::ONE, Vec3::from),
            matrix: node.matrix.map(|m| Mat4::from_cols_array(&m)),
        }
    }

    fn to_matrix(self) -> Mat4 {
        self.matrix.unwrap_or_else(|| Mat4::from_scale_rotation_translation(self.scale, self.rotation, self.translation))
    }
}

pub struct Skin {
    pub joints: Vec<usize>,
    pub inverse: Vec<Mat4>,
}

impl Skin {
    pub fn matrices<'a>(&'a self, globals: &'a [Mat4]) -> impl Iterator<Item = Mat4> + 'a {
        self.joints.iter().zip(&self.inverse).map(|(joint, inverse)| globals[*joint] * *inverse)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Path {
    Translation,
    Rotation,
    Scale,
    Weights,
}

#[derive(Clone, Copy, PartialEq)]
enum Blend {
    Step,
    Linear,
    Cubic,
}

struct Track {
    node: usize,
    path: Path,
    blend: Blend,
    times: Vec<f32>,
    values: Vec<f32>,
    width: usize,
}

pub struct Clip {
    pub name: String,
    pub duration: f32,
    tracks: Vec<Track>,
}

pub struct Rig {
    locals: Vec<Local>,
    parents: Vec<Option<usize>>,
    order: Vec<usize>,
    pub weights: Vec<Vec<f32>>,
    pub skins: Vec<Skin>,
    pub clips: Vec<Clip>,
}

pub struct Pose {
    pub globals: Vec<Mat4>,
    pub weights: Vec<Vec<f32>>,
}

impl Track {
    fn sample(&self, time: f32, out: &mut [f32]) {
        let width = self.width;
        let value = |key: usize, part: usize| {
            let start = if self.blend == Blend::Cubic { (key * 3 + part) * width } else { key * width };
            &self.values[start..start + width]
        };
        let middle = if self.blend == Blend::Cubic { 1 } else { 0 };
        let next = self.times.partition_point(|t| *t <= time);
        if next == 0 || next == self.times.len() {
            out.copy_from_slice(value(next.saturating_sub(1), middle));
            return;
        }
        let key = next - 1;
        let span = self.times[next] - self.times[key];
        let t = if span > 0.0 { (time - self.times[key]) / span } else { 0.0 };
        match self.blend {
            Blend::Step => out.copy_from_slice(value(key, 0)),
            Blend::Linear if self.path == Path::Rotation => {
                let at = |key| Quat::from_slice(value(key, 0)).normalize();
                out.copy_from_slice(&at(key).slerp(at(next), t).to_array());
            }
            Blend::Linear => {
                let (a, b) = (value(key, 0), value(next, 0));
                for c in 0..width {
                    out[c] = a[c] + (b[c] - a[c]) * t;
                }
            }
            Blend::Cubic => {
                let (a, leave, arrive, b) = (value(key, 1), value(key, 2), value(next, 0), value(next, 1));
                let (t2, t3) = (t * t, t * t * t);
                for c in 0..width {
                    out[c] = (2.0 * t3 - 3.0 * t2 + 1.0) * a[c] + (t3 - 2.0 * t2 + t) * span * leave[c] + (3.0 * t2 - 2.0 * t3) * b[c] + (t3 - t2) * span * arrive[c];
                }
            }
        }
    }
}

fn load_clip(file: &File, index: usize, targets: &[usize]) -> Result<Clip> {
    let source = &file.document.animations[index];
    let mut tracks = Vec::new();
    for channel in &source.channels {
        let Some(node) = channel.target.node else { continue };
        ensure!(node < targets.len(), "an animation moves a node that does not exist");
        let (path, width) = match channel.target.path.as_str() {
            "translation" => (Path::Translation, 3),
            "rotation" => (Path::Rotation, 4),
            "scale" => (Path::Scale, 3),
            "weights" => (Path::Weights, targets[node]),
            _ => continue,
        };
        let sampler = source.samplers.get(channel.sampler).context("an animation sampler is missing")?;
        let blend = match sampler.interpolation.as_deref() {
            Some("STEP") => Blend::Step,
            Some("CUBICSPLINE") => Blend::Cubic,
            _ => Blend::Linear,
        };
        let times = file.scalars(sampler.input)?;
        let values = file.scalars(sampler.output)?;
        if times.is_empty() || width == 0 {
            continue;
        }
        let parts = if blend == Blend::Cubic { 3 } else { 1 };
        ensure!(values.len() >= times.len() * width * parts, "an animation has too few values");
        tracks.push(Track { node, path, blend, times, values, width });
    }
    let duration = tracks.iter().filter_map(|track| track.times.last()).fold(0.0f32, |a, b| a.max(*b));
    Ok(Clip { name: source.name.clone().unwrap_or_else(|| format!("Animation {}", index + 1)), duration, tracks })
}

fn target_counts(document: &Document) -> Vec<usize> {
    document.nodes.iter().map(|node| node.mesh.and_then(|mesh| document.meshes.get(mesh)).map_or(0, |mesh| mesh.primitives.iter().map(|p| p.targets.len()).max().unwrap_or(0))).collect()
}

impl Rig {
    pub fn load(file: &File, problems: &mut Vec<String>) -> Result<Self> {
        let document = &file.document;
        let count = document.nodes.len();
        let mut parents = vec![None; count];
        for (index, node) in document.nodes.iter().enumerate() {
            for child in &node.children {
                ensure!(*child < count, "node {child} is missing");
                ensure!(parents[*child].replace(index).is_none(), "node {child} has two parents");
            }
        }
        let mut order = Vec::with_capacity(count);
        let mut stack: Vec<usize> = (0..count).filter(|node| parents[*node].is_none()).rev().collect();
        while let Some(node) = stack.pop() {
            order.push(node);
            stack.extend(document.nodes[node].children.iter().rev());
        }
        ensure!(order.len() == count, "the node tree loops back on itself");
        let skins = document
            .skins
            .iter()
            .map(|skin| {
                ensure!(skin.joints.iter().all(|joint| *joint < count), "a skin uses a node that does not exist");
                let mut inverse = match skin.inverse_bind_matrices {
                    Some(accessor) => file.floats::<16>(accessor)?.iter().map(Mat4::from_cols_array).collect(),
                    None => Vec::new(),
                };
                inverse.resize(skin.joints.len(), Mat4::IDENTITY);
                Ok(Skin { joints: skin.joints.clone(), inverse })
            })
            .collect::<Result<_>>()?;
        let targets = target_counts(document);
        let weights = document
            .nodes
            .iter()
            .zip(&targets)
            .map(|(node, count)| {
                let mut weights = if node.weights.is_empty() { node.mesh.and_then(|mesh| document.meshes.get(mesh)).map_or(Vec::new(), |mesh| mesh.weights.clone()) } else { node.weights.clone() };
                weights.resize(*count, 0.0);
                weights
            })
            .collect();
        let mut clips = Vec::new();
        for index in 0..document.animations.len() {
            match load_clip(file, index, &targets) {
                Ok(clip) if clip.duration > 0.0 => clips.push(clip),
                Ok(_) => {}
                Err(error) => problems.push(format!("Animation {} was skipped: {error:#}", index + 1)),
            }
        }
        Ok(Self { locals: document.nodes.iter().map(Local::new).collect(), parents, order, weights, skins, clips })
    }

    pub fn moving(&self) -> Vec<bool> {
        let mut moving = vec![false; self.locals.len()];
        for track in self.clips.iter().flat_map(|clip| &clip.tracks) {
            moving[track.node] |= track.path != Path::Weights;
        }
        for node in &self.order {
            moving[*node] |= self.parents[*node].is_some_and(|parent| moving[parent]);
        }
        moving
    }

    pub fn morphing(&self, node: usize) -> bool {
        self.clips.iter().flat_map(|clip| &clip.tracks).any(|track| track.node == node && track.path == Path::Weights)
    }

    pub fn reach(&self) -> f32 {
        let rest = self.pose(None);
        let steps = 12;
        (0..self.clips.len())
            .flat_map(|clip| (0..=steps).map(move |step| (clip, step)))
            .map(|(clip, step)| {
                let pose = self.pose(Some((clip, self.clips[clip].duration * step as f32 / steps as f32)));
                pose.globals.iter().zip(&rest.globals).map(|(a, b)| a.w_axis.distance(b.w_axis)).filter(|far| far.is_finite()).fold(0.0, f32::max)
            })
            .fold(0.0, f32::max)
    }

    pub fn pose(&self, at: Option<(usize, f32)>) -> Pose {
        let mut locals = self.locals.clone();
        let mut weights = self.weights.clone();
        if let Some((clip, time)) = at {
            for track in &self.clips[clip].tracks {
                let local = &mut locals[track.node];
                let mut value = [0.0; 4];
                match track.path {
                    Path::Weights => track.sample(time, &mut weights[track.node][..track.width]),
                    Path::Translation => {
                        track.sample(time, &mut value[..3]);
                        local.translation = Vec4::from(value).truncate();
                    }
                    Path::Scale => {
                        track.sample(time, &mut value[..3]);
                        local.scale = Vec4::from(value).truncate();
                    }
                    Path::Rotation => {
                        track.sample(time, &mut value);
                        local.rotation = Quat::from_array(value).normalize();
                    }
                }
            }
        }
        let mut globals = vec![Mat4::IDENTITY; locals.len()];
        for node in &self.order {
            let local = locals[*node].to_matrix();
            globals[*node] = self.parents[*node].map_or(local, |parent| globals[parent] * local);
        }
        Pose { globals, weights }
    }
}
