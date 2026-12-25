use super::builder::{Builder, colored, linear, plain, z_up};
use super::mesh::{Corners, pick, weld_points};
use crate::gltf::File;
use anyhow::{Context, Result, ensure};
use rayon::prelude::*;

const HEADER: usize = 84;
const FACET: usize = 50;

fn count(bytes: &[u8]) -> Option<usize> {
    Some(u32::from_le_bytes(bytes.get(80..84)?.try_into().ok()?) as usize)
}

pub fn is_binary(head: &[u8], length: usize) -> bool {
    count(head).is_some_and(|count| count > 0 && count.checked_mul(FACET).and_then(|size| size.checked_add(HEADER)) == Some(length))
}

struct Facets {
    points: Vec<[f32; 3]>,
    colors: Vec<u32>,
    base: Option<[u8; 4]>,
}

fn binary(bytes: &[u8]) -> Result<Facets> {
    let count = count(bytes).context("the file is cut short")?;
    let body = &bytes[HEADER..];
    let facets = body.len() / FACET;
    ensure!(facets > 0, "the file is cut short");
    let rows: Vec<&[u8; FACET]> = body.as_chunks::<FACET>().0.iter().take(if count == 0 { facets } else { count }).collect();
    let float = |row: &[u8; FACET], at: usize| f32::from_le_bytes([row[at], row[at + 1], row[at + 2], row[at + 3]]);
    let points = rows.par_iter().flat_map_iter(|row| (0..3).map(move |corner| [0, 4, 8].map(|axis| float(row, 12 + corner * 12 + axis)))).collect();
    let base = bytes[..80].windows(10).find(|window| window.starts_with(b"COLOR=")).map(|window| [window[6], window[7], window[8], window[9]]);
    let flags = |row: &&[u8; FACET]| u16::from_le_bytes([row[48], row[49]]) as u32;
    let colors = if base.is_some() { rows.iter().map(flags).collect() } else { Vec::new() };
    Ok(Facets { points, colors, base })
}

fn ascii(bytes: &[u8]) -> Facets {
    let text = String::from_utf8_lossy(bytes);
    let mut points = Vec::new();
    for line in text.lines() {
        let mut words = line.split_ascii_whitespace();
        while let Some(word) = words.next() {
            if word.eq_ignore_ascii_case("vertex") {
                let mut next = || words.next().and_then(|word| word.parse::<f32>().ok()).unwrap_or(f32::NAN);
                points.push([next(), next(), next()]);
            }
        }
    }
    points.truncate(points.len() / 3 * 3);
    Facets { points, colors: Vec::new(), base: None }
}

pub fn read(bytes: &[u8]) -> Result<File> {
    let text = bytes.trim_ascii_start().starts_with(b"solid") && !is_binary(bytes, bytes.len());
    let facets = if text { ascii(bytes) } else { binary(bytes)? };
    ensure!(!facets.points.is_empty(), "the model has nothing in it to show");
    let welded = weld_points(&facets.points);
    let points = pick(&facets.points, welded.firsts.iter().map(|first| *first as usize));
    let five = |value: u32, shift: u32| linear((value >> shift & 31) as f32 / 31.0);
    let colors = match facets.base {
        None => Vec::new(),
        Some(base) => {
            let base = [0, 1, 2].map(|i| linear(base[i] as f32 / 255.0));
            let color = |flags: u32| if flags & 0x8000 == 0 { [five(flags, 0), five(flags, 5), five(flags, 10), 1.0] } else { [base[0], base[1], base[2], 1.0] };
            (0..facets.points.len()).map(|corner| color(facets.colors[corner / 3])).collect()
        }
    };
    let mut builder = Builder::new(None, z_up());
    let material = builder.material(if colors.is_empty() { plain() } else { colored() });
    let corners = Corners { vertex: welded.ids, colors, ..Default::default() };
    builder.show(0, vec![corners.part(&points, material).0]);
    Ok(builder.finish())
}
