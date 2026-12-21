use glam::{Mat4, Vec2, Vec3, Vec4};
use std::f32::consts::{FRAC_PI_2, TAU};

pub const FOV: f32 = 30.0;
const START_YAW: f32 = 32.0;
const START_PITCH: f32 = 16.0;
const MARGIN: f32 = 1.06;
const PITCH_LIMIT: f32 = FRAC_PI_2 - 1e-3;
const ZOOM_STEP: f32 = 0.95;
const GUI_DISTANCE: f32 = 50.0;

#[derive(Clone, Copy, PartialEq)]
pub struct Camera {
    pub target: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub fov: f32,
}

#[derive(Clone, Copy, PartialEq)]
pub struct View {
    pub matrix: Mat4,
    pub projection: Mat4,
    pub eye: Vec3,
}

struct Axes {
    right: Vec3,
    up: Vec3,
    back: Vec3,
}

impl Camera {
    pub fn start(target: Vec3) -> Self {
        Self { target, yaw: START_YAW.to_radians(), pitch: START_PITCH.to_radians(), distance: 1.0, fov: FOV }
    }

    pub fn orthographic(&self) -> bool {
        self.fov <= 0.0
    }

    fn spread(&self) -> f32 {
        ((if self.orthographic() { FOV } else { self.fov }).to_radians() / 2.0).tan()
    }

    fn tangents(&self, aspect: f32) -> Vec2 {
        let short = self.spread();
        if aspect >= 1.0 { Vec2::new(short * aspect, short) } else { Vec2::new(short, short / aspect) }
    }

    pub fn set_fov(&mut self, fov: f32, radius: f32) {
        let before = self.spread();
        self.fov = fov;
        let after = self.spread();
        let room = self.distance * self.distance - radius * radius;
        self.distance = if radius > 0.0 && room > 0.0 {
            let scale = radius / room.sqrt() / before;
            radius * (1.0 + 1.0 / (scale * after).powi(2)).sqrt()
        } else {
            self.distance * before / after
        };
    }

    fn axes(&self) -> Axes {
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        let (sin_pitch, cos_pitch) = self.pitch.sin_cos();
        let back = Vec3::new(sin_yaw * cos_pitch, sin_pitch, cos_yaw * cos_pitch);
        let right = Vec3::new(cos_yaw, 0.0, -sin_yaw);
        Axes { right, up: back.cross(right), back }
    }

    pub fn eye(&self) -> Vec3 {
        self.target + self.axes().back * self.distance
    }

    pub fn view(&self, aspect: f32, center: Vec3, radius: f32) -> View {
        let eye = self.eye();
        let axes = self.axes();
        let depth = (eye - center).dot(axes.back);
        let reach = self.tangents(aspect);
        let projection = if self.orthographic() {
            let half = reach * self.distance;
            Mat4::orthographic_rh(-half.x, half.x, -half.y, half.y, depth + radius * 5.0, depth - radius * 3.0)
        } else {
            let near = (depth - radius * 3.0).max((self.distance * 0.01).min(radius * 0.01)).max(1e-6);
            let far = (depth + radius * 5.0).max(near * 10.0);
            Mat4::perspective_rh(2.0 * reach.y.atan(), aspect, far, near)
        };
        View { matrix: Mat4::look_to_rh(eye, -axes.back, axes.up), projection, eye }
    }

    pub fn frame(&mut self, points: &[Vec3], center: Vec3, aspect: f32) {
        let axes = self.axes();
        let reach = self.tangents(aspect);
        let perspective = if self.orthographic() { 0.0 } else { 1.0 };
        self.target = center;
        self.distance = points
            .iter()
            .map(|point| {
                let from = *point - center;
                from.dot(axes.back) * perspective + (from.dot(axes.right).abs() / reach.x).max(from.dot(axes.up).abs() / reach.y) * MARGIN
            })
            .fold(1e-4, f32::max);
    }

    pub fn frame_tight(&mut self, points: &[Vec3], aspect: f32) {
        let axes = self.axes();
        let reach = self.tangents(aspect) / MARGIN;
        let most = |side: Vec3, reach: f32| points.iter().map(|point| point.dot(side) / reach + point.dot(axes.back)).fold(f32::NEG_INFINITY, f32::max);
        let (right, left) = (most(axes.right, reach.x), most(-axes.right, reach.x));
        let (top, bottom) = (most(axes.up, reach.y), most(-axes.up, reach.y));
        let depth = points.iter().map(|point| point.dot(axes.back)).sum::<f32>() / points.len().max(1) as f32;
        let eye = ((right + left) / 2.0).max((top + bottom) / 2.0);
        self.target = axes.right * ((right - left) / 2.0 * reach.x) + axes.up * ((top - bottom) / 2.0 * reach.y) + axes.back * depth;
        self.distance = (eye - depth).max(1e-4);
    }

    pub fn frame_box(&mut self, center: Vec3, size: Vec3) {
        self.frame_round(center, box_radius(size));
    }

    pub fn frame_round(&mut self, center: Vec3, radius: f32) {
        self.target = center;
        self.distance = radius / self.spread().atan().sin();
    }

    pub fn orbit(&mut self, pixels: Vec2, height: f32) {
        self.yaw = (self.yaw - pixels.x * TAU / height).rem_euclid(TAU);
        self.pitch = (self.pitch + pixels.y * TAU / height).clamp(-PITCH_LIMIT, PITCH_LIMIT);
    }

    pub fn pan(&mut self, pixels: Vec2, size: Vec2) {
        let axes = self.axes();
        let scale = 2.0 * self.distance * self.tangents(size.x / size.y).y / size.y;
        self.target += (axes.up * pixels.y - axes.right * pixels.x) * scale;
    }

    pub fn zoom(&mut self, steps: f32, radius: f32) {
        let reach = Camera::start(self.target).spread() / self.spread();
        self.distance = (self.distance * ZOOM_STEP.powf(steps)).clamp(radius * 1e-3 * reach, radius * 60.0 * reach);
    }
}

pub fn box_radius(size: Vec3) -> f32 {
    (size.length() / 2.0 * MARGIN).max(1e-4)
}

impl View {
    pub fn gui() -> Self {
        let eye = Vec3::Z * GUI_DISTANCE;
        let projection = Mat4::orthographic_rh(-1.0, 1.0, -1.0, 1.0, GUI_DISTANCE * 2.0, 0.01);
        View { matrix: Mat4::look_to_rh(eye, Vec3::NEG_Z, Vec3::Y), projection, eye }
    }

    pub fn nudged(&self, offset: Vec2) -> Mat4 {
        Mat4::from_cols(Vec4::X, Vec4::Y, Vec4::Z, Vec4::new(offset.x, offset.y, 0.0, 1.0)) * self.projection * self.matrix
    }
}
