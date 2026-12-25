use super::builder::{Builder, colored, linear, plain};
use super::mesh::{Corners, Layer, triangulate};
use crate::disk::{Input, Lines};
use crate::geometry::quantize;
use crate::gltf::File;
use anyhow::{Result, ensure};
use glam::{Mat4, Vec3};

const UNPAINTED: [f32; 4] = [0.55, 0.55, 0.55, 1.0];

pub fn is_off(start: &[u8]) -> bool {
    let word = start.split(u8::is_ascii_whitespace).next().unwrap_or_default();
    word.ends_with(b"OFF") && word.len() <= 7
}

fn color(values: &[f32], whole: bool) -> [u16; 4] {
    let scale = if whole { 255.0 } else { 1.0 };
    [linear(values[0] / scale), linear(values[1] / scale), linear(values[2] / scale), values.get(3).map_or(1.0, |alpha| alpha / scale)].map(quantize)
}

fn next(lines: &mut Lines, line: &mut String) -> Result<bool> {
    while let Some(found) = lines.line()? {
        let text = found.split('#').next().unwrap_or_default().trim();
        if !text.is_empty() {
            line.clear();
            line.push_str(text);
            return Ok(true);
        }
    }
    Ok(false)
}

fn numbers(line: &str, values: &mut Vec<f32>) {
    values.clear();
    values.extend(line.split_ascii_whitespace().map_while(|word| word.parse::<f32>().ok()));
}

fn whole(line: &str, from: usize, count: usize) -> bool {
    line.split_ascii_whitespace().skip(from).take(count).all(|word| !word.contains('.'))
}

pub fn read(input: Input) -> Result<File> {
    let room = |count: usize| count.min(input.len());
    let mut lines = input.lines(0)?;
    let mut line = String::new();
    ensure!(next(&mut lines, &mut line)?, "the file is empty");
    let word = line.split_ascii_whitespace().next().unwrap_or_default();
    let named = is_off(word.as_bytes());
    let kind = if named { word.trim_end_matches("OFF").to_string() } else { String::new() };
    ensure!(!kind.contains('4') && !kind.contains('n'), "this kind of OFF file is not supported");
    let sizes = |line: &str| line.split_ascii_whitespace().filter_map(|word| word.parse().ok()).collect::<Vec<usize>>();
    let mut counts = if named { sizes(&line[word.len()..]) } else { sizes(&line) };
    if named && counts.is_empty() {
        ensure!(next(&mut lines, &mut line)?, "the file is cut short");
        counts = sizes(&line);
    }
    ensure!(counts.len() >= 2, "the file does not say how big it is");
    let has_normals = kind.contains('N');
    let mut values = Vec::new();
    let mut points = Vec::with_capacity(room(counts[0]));
    let mut tints = Vec::new();
    for _ in 0..counts[0] {
        ensure!(next(&mut lines, &mut line)?, "the file is cut short");
        numbers(&line, &mut values);
        ensure!(values.len() >= 3, "a vertex has no position");
        points.push([values[0], values[1], values[2]]);
        let start = if has_normals { 6 } else { 3 }.min(values.len());
        let rest = &values[start..];
        if kind.contains('C') && rest.len() >= 3 {
            tints.push(color(rest, whole(&line, start, usize::MAX) && rest.iter().any(|value| *value > 1.0)));
        }
    }
    let mut triangles: Vec<u32> = Vec::with_capacity(room(counts[1].saturating_mul(3)));
    let mut faces: Vec<[u16; 4]> = Vec::new();
    let (mut ring, mut outline): (Vec<u32>, Vec<Vec3>) = Default::default();
    for _ in 0..counts[1] {
        if !next(&mut lines, &mut line)? {
            break;
        }
        numbers(&line, &mut values);
        let count = values.first().map_or(0, |count| *count as usize);
        ensure!(values.len() > count, "a face is cut short");
        ring.clear();
        ring.extend(line.split_ascii_whitespace().zip(&values).skip(1).take(count).map(|(word, value)| word.parse().unwrap_or(*value as u32)));
        ensure!(ring.iter().all(|index| (*index as usize) < points.len()), "a face uses vertices that do not exist");
        outline.clear();
        outline.extend(ring.iter().map(|index| Vec3::from(points[*index as usize])));
        let before = triangles.len() / 3;
        triangulate(&outline, |triangle| triangles.extend(triangle.map(|corner| ring[corner])));
        let rest = &values[count + 1..];
        if rest.len() >= 3 {
            faces.resize(before, UNPAINTED.map(quantize));
            faces.resize(triangles.len() / 3, color(rest, whole(&line, count + 1, rest.len())));
        }
    }
    ensure!(!triangles.is_empty(), "the model has nothing in it to show");
    let colors = if tints.len() == points.len() {
        Layer::Points(tints.into())
    } else if faces.is_empty() {
        Layer::None
    } else {
        faces.resize(triangles.len() / 3, UNPAINTED.map(quantize));
        Layer::Faces(faces)
    };
    let mut builder = Builder::new(None, Mat4::IDENTITY);
    let material = builder.material(if colors.is_none() { plain() } else { colored() });
    let corners = Corners { vertex: triangles, colors, ..Default::default() };
    builder.show(0, vec![corners.part(&points, material).0]);
    Ok(builder.finish())
}
