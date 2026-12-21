use super::builder::{Builder, colored, linear, plain};
use super::mesh::{Corners, pick, triangulate};
use crate::gltf::File;
use anyhow::{Context, Result, ensure};
use glam::{Mat4, Vec3};

pub fn is_off(start: &[u8]) -> bool {
    let word = start.split(u8::is_ascii_whitespace).next().unwrap_or_default();
    word.ends_with(b"OFF") && word.len() <= 7
}

fn color(values: &[f32], whole: bool) -> [f32; 4] {
    let scale = if whole { 255.0 } else { 1.0 };
    [linear(values[0] / scale), linear(values[1] / scale), linear(values[2] / scale), values.get(3).map_or(1.0, |alpha| alpha / scale)]
}

pub fn read(bytes: &[u8]) -> Result<File> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.lines().map(|line| line.split('#').next().unwrap_or_default().trim()).filter(|line| !line.is_empty()).peekable();
    let first = lines.peek().copied().context("the file is empty")?;
    let word = first.split_ascii_whitespace().next().unwrap_or_default();
    let named = is_off(word.as_bytes());
    let kind = if named { word.trim_end_matches("OFF") } else { "" };
    ensure!(!kind.contains('4') && !kind.contains('n'), "this kind of OFF file is not supported");
    let mut counts: Vec<usize> = Vec::new();
    if named {
        counts = first.split_ascii_whitespace().skip(1).filter_map(|word| word.parse().ok()).collect();
        lines.next();
    }
    if counts.is_empty() {
        counts = lines.next().context("the file is cut short")?.split_ascii_whitespace().filter_map(|word| word.parse().ok()).collect();
    }
    ensure!(counts.len() >= 2, "the file does not say how big it is");
    let numbers = |line: &str| line.split_ascii_whitespace().map_while(|word| word.parse::<f32>().ok()).collect::<Vec<f32>>();
    let whole = |line: &str| !line.contains('.');
    let has_normals = kind.contains('N');
    let mut points = Vec::new();
    let mut tints = Vec::new();
    for _ in 0..counts[0] {
        let line = lines.next().context("the file is cut short")?;
        let values = numbers(line);
        ensure!(values.len() >= 3, "a vertex has no position");
        points.push([values[0], values[1], values[2]]);
        let rest = &values[if has_normals { 6 } else { 3 }.min(values.len())..];
        if kind.contains('C') && rest.len() >= 3 {
            let whole = line.split_ascii_whitespace().skip(values.len() - rest.len()).all(whole) && rest.iter().any(|value| *value > 1.0);
            tints.push(color(rest, whole));
        }
    }
    let mut triangles: Vec<u32> = Vec::new();
    let mut faces = Vec::new();
    for _ in 0..counts[1] {
        let Some(line) = lines.next() else { break };
        let values = numbers(line);
        let count = values.first().map_or(0, |count| *count as usize);
        ensure!(values.len() > count, "a face is cut short");
        let ring: Vec<u32> = values[1..=count].iter().map(|index| *index as u32).collect();
        ensure!(ring.iter().all(|index| (*index as usize) < points.len()), "a face uses vertices that do not exist");
        let rest = &values[count + 1..];
        let tint = if rest.len() >= 3 { color(rest, line.split_ascii_whitespace().skip(count + 1).take(rest.len()).all(whole)) } else { [0.55, 0.55, 0.55, 1.0] };
        let outline: Vec<Vec3> = ring.iter().map(|index| Vec3::from(points[*index as usize])).collect();
        triangulate(&outline, |triangle| {
            triangles.extend(triangle.map(|corner| ring[corner]));
            faces.push((rest.len() >= 3, tint));
        });
    }
    ensure!(!triangles.is_empty(), "the model has nothing in it to show");
    let face_colors = tints.len() != points.len() && faces.iter().any(|(painted, _)| *painted);
    let colors = if face_colors {
        (0..triangles.len()).map(|corner| faces[corner / 3].1).collect()
    } else if tints.len() == points.len() {
        pick(&tints, triangles.iter().map(|index| *index as usize))
    } else {
        Vec::new()
    };
    let mut builder = Builder::new(None, Mat4::IDENTITY);
    let material = builder.material(if colors.is_empty() { plain() } else { colored() });
    let corners = Corners { vertex: triangles, colors, ..Default::default() };
    builder.show(0, vec![corners.part(&points, material).0]);
    Ok(builder.finish())
}
