use glam::{Vec2, Vec3};
use rayon::prelude::*;
use std::f32::consts::{PI, TAU};

pub const FACE: usize = 128;
pub const MIPS: usize = 6;
pub const LIGHTS: usize = 64;
const SAMPLES: u32 = 1024;
const GRID: (usize, usize) = (256, 128);

struct Panel {
    towards: Vec3,
    half: Vec2,
    soft: f32,
    color: Vec3,
}

pub struct Studio {
    panels: Vec<Panel>,
    scale: f32,
}

fn smooth(from: f32, to: f32, value: f32) -> f32 {
    let t = ((value - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn basis(towards: Vec3) -> (Vec3, Vec3) {
    let side = if towards.y.abs() > 0.99 { Vec3::X } else { Vec3::Y.cross(towards).normalize() };
    (side, towards.cross(side))
}

fn halton(index: u32, base: u32) -> f32 {
    let (mut result, mut fraction, mut i) = (0.0, 1.0, index);
    while i > 0 {
        fraction /= base as f32;
        result += fraction * (i % base) as f32;
        i /= base;
    }
    result
}

impl Studio {
    pub fn new() -> Self {
        let panel = |towards: [f32; 3], half: [f32; 2], soft, color: [f32; 3], power: f32| Panel { towards: Vec3::from(towards).normalize(), half: Vec2::from(half), soft, color: Vec3::from(color) * power };
        let panels = vec![
            panel([-0.45, 0.75, 0.85], [0.55, 0.5], 0.18, [1.0, 0.985, 0.96], 12.0),
            panel([1.0, 0.3, 0.75], [0.6, 0.8], 0.3, [0.96, 0.98, 1.0], 1.9),
            panel([0.1, 1.0, 0.0], [0.7, 0.7], 0.25, [1.0, 1.0, 1.0], 2.6),
            panel([-0.9, 0.45, -0.8], [0.35, 0.8], 0.15, [0.97, 0.985, 1.0], 4.5),
            panel([0.75, 0.5, -1.0], [0.3, 0.8], 0.15, [1.0, 0.99, 0.97], 4.5),
            panel([-1.0, 0.1, 0.35], [0.25, 0.9], 0.2, [1.0, 1.0, 1.0], 1.4),
        ];
        let mut studio = Self { panels, scale: 1.0 };
        let facing = [Vec3::new(0.0, 0.0, 1.0), Vec3::new(0.5, 0.3, 0.8), Vec3::new(-0.5, 0.3, 0.8), Vec3::new(0.0, 0.8, 0.6)];
        let mean = facing.iter().map(|normal| studio.irradiance(normal.normalize()).element_sum() / 3.0).sum::<f32>() / facing.len() as f32;
        studio.scale = 1.0 / mean;
        studio
    }

    fn light(&self, direction: Vec3) -> Vec3 {
        let up = direction.y;
        let sky = 0.34 + 0.26 * smooth(-0.1, 1.0, up);
        let floor = 0.24 + 0.08 * smooth(0.0, -1.0, up);
        let total = Vec3::splat(floor + (sky - floor) * smooth(-0.25, 0.2, up));
        self.panels.iter().fold(total, |total, panel| total + Self::glow(panel, direction)) * self.scale
    }

    fn glow(panel: &Panel, direction: Vec3) -> Vec3 {
        let depth = direction.dot(panel.towards);
        if depth <= 0.05 {
            return Vec3::ZERO;
        }
        let (side, above) = basis(panel.towards);
        let at = direction / depth;
        let edge = |reach: f32, half: f32| 1.0 - smooth(half - panel.soft, half + panel.soft, reach.abs());
        panel.color * edge(at.dot(side), panel.half.x) * edge(at.dot(above), panel.half.y)
    }

    fn irradiance(&self, normal: Vec3) -> Vec3 {
        let (side, above) = basis(normal);
        let count = 8192;
        (0..count)
            .map(|i| {
                let (u, v) = ((i as f32 + 0.5) / count as f32, halton(i, 2));
                let around = Vec2::from_angle(TAU * v) * u.sqrt();
                self.light(side * around.x + above * around.y + normal * (1.0 - u).sqrt())
            })
            .sum::<Vec3>()
            / count as f32
    }

    fn blurred(&self, towards: Vec3, roughness: f32) -> Vec3 {
        if roughness == 0.0 {
            return self.light(towards);
        }
        let alpha = roughness * roughness;
        let (side, above) = basis(towards);
        let (mut total, mut weight) = (Vec3::ZERO, 0.0);
        for i in 0..SAMPLES {
            let (u, v) = ((i as f32 + 0.5) / SAMPLES as f32, halton(i, 2));
            let cos = ((1.0 - u) / (1.0 + (alpha * alpha - 1.0) * u)).sqrt();
            let around = Vec2::from_angle(TAU * v) * (1.0 - cos * cos).sqrt();
            let half = side * around.x + above * around.y + towards * cos;
            let light = half * 2.0 * towards.dot(half) - towards;
            let facing = towards.dot(light);
            if facing > 0.0 {
                total += self.light(light) * facing;
                weight += facing;
            }
        }
        total / weight
    }

    pub fn cubemap(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for face in 0..6 {
            for mip in 0..MIPS {
                let size = FACE >> mip;
                let roughness = mip as f32 / (MIPS - 1) as f32;
                let texels: Vec<u32> = (0..size * size)
                    .into_par_iter()
                    .map(|i| {
                        let at = |v: usize| (v as f32 + 0.5) / size as f32 * 2.0 - 1.0;
                        let (x, y) = (at(i % size), -at(i / size));
                        let direction = match face {
                            0 => Vec3::new(1.0, y, -x),
                            1 => Vec3::new(-1.0, y, x),
                            2 => Vec3::new(x, 1.0, -y),
                            3 => Vec3::new(x, -1.0, y),
                            4 => Vec3::new(x, y, 1.0),
                            _ => Vec3::new(-x, y, -1.0),
                        };
                        shared_exponent(self.blurred(direction.normalize(), roughness))
                    })
                    .collect();
                out.extend(texels.iter().flat_map(|texel| texel.to_le_bytes()));
            }
        }
        out
    }

    pub fn lights(&self) -> Vec<u8> {
        let (width, height) = GRID;
        let direction = |x: f32, y: f32| {
            let (sin, cos) = (y / height as f32 * PI).sin_cos();
            let around = Vec2::from_angle(x / width as f32 * TAU) * sin;
            Vec3::new(around.x, cos, around.y)
        };
        let power = |x: usize, y: usize| self.light(direction(x as f32 + 0.5, y as f32 + 0.5)).element_sum() / 3.0 * ((y as f32 + 0.5) / height as f32 * PI).sin();
        let rows: Vec<Vec<f32>> = (0..height).map(|y| (0..width).map(|x| power(x, y)).collect()).collect();
        let sums: Vec<f32> = rows.iter().map(|row| row.iter().sum()).collect();
        let total: f32 = sums.iter().sum();
        let pick = |values: &[f32], at: f32| {
            let mut left = at * values.iter().sum::<f32>();
            for (i, value) in values.iter().enumerate() {
                if left < *value {
                    return (i, left / value);
                }
                left -= value;
            }
            (values.len() - 1, 0.5)
        };
        (1..=LIGHTS as u32)
            .flat_map(|i| {
                let (y, inside_y) = pick(&sums, halton(i, 2));
                let (x, inside_x) = pick(&rows[y], halton(i, 3));
                let towards = direction(x as f32 + inside_x, y as f32 + inside_y);
                let cell = TAU / width as f32 * PI / height as f32;
                let color = self.light(towards);
                let color = color / (color.element_sum() / 3.0) * total * cell / PI;
                towards.to_array().into_iter().chain(color.to_array())
            })
            .flat_map(f32::to_le_bytes)
            .collect()
    }
}

fn shared_exponent(color: Vec3) -> u32 {
    let color = color.clamp(Vec3::ZERO, Vec3::splat(65408.0));
    let peak = color.max_element().max(1e-9);
    let mut exponent = (peak.log2().floor() as i32).max(-16) + 16;
    let mut step = 2f32.powi(exponent - 24);
    if (peak / step + 0.5).floor() as i32 == 512 {
        step *= 2.0;
        exponent += 1;
    }
    let part = |value: f32| (value / step + 0.5).floor() as u32;
    part(color.x) | part(color.y) << 9 | part(color.z) << 18 | (exponent as u32) << 27
}
