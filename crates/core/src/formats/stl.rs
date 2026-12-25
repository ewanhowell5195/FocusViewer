use super::builder::{Builder, colored, linear, plain, z_up};
use super::HEAD;
use super::mesh::{Corners, Layer, Welder, place};
use crate::disk::Input;
use crate::geometry::quantize;
use crate::gltf::File;
use anyhow::{Context, Result, ensure};

const HEADER: usize = 84;
const FACET: usize = 50;
const BLOCK: usize = 20_000;

fn count(bytes: &[u8]) -> Option<usize> {
    Some(u32::from_le_bytes(bytes.get(80..84)?.try_into().ok()?) as usize)
}

pub fn is_binary(head: &[u8], length: usize) -> bool {
    count(head).is_some_and(|count| count > 0 && count.checked_mul(FACET).and_then(|size| size.checked_add(HEADER)) == Some(length))
}

#[derive(Default)]
struct Facets {
    points: Vec<[f32; 3]>,
    vertex: Vec<u32>,
    colors: Vec<[u16; 4]>,
}

struct Gatherer {
    facets: Facets,
    welder: Welder<3>,
}

impl Gatherer {
    fn new(corners: usize) -> Self {
        Self { facets: Facets { vertex: Vec::with_capacity(corners), ..Default::default() }, welder: Welder::new() }
    }

    fn add(&mut self, point: [f32; 3]) {
        let Facets { points, vertex, .. } = &mut self.facets;
        let (id, fresh) = self.welder.add(place(point), |at| place(points[at as usize]));
        if fresh {
            points.push(point);
        }
        vertex.push(id);
    }
}

fn binary(input: &Input) -> Result<Facets> {
    let head = input.head(HEADER)?;
    let count = count(&head).context("the file is cut short")?;
    let whole = (input.len() - HEADER) / FACET;
    ensure!(whole > 0, "the file is cut short");
    let total = if count == 0 { whole } else { count.min(whole) };
    let base = head[..80].windows(10).find(|window| window.starts_with(b"COLOR=")).map(|window| [window[6], window[7], window[8]].map(|value| linear(value as f32 / 255.0)));
    let five = |value: u32, shift: u32| linear((value >> shift & 31) as f32 / 31.0);
    let mut out = Gatherer::new(total * 3);
    for first in (0..total).step_by(BLOCK) {
        let block = input.part(HEADER + first * FACET, BLOCK.min(total - first) * FACET)?;
        for facet in block.as_chunks::<FACET>().0 {
            let floats = facet[12..48].as_chunks::<4>().0;
            floats.as_chunks::<3>().0.iter().for_each(|corner| out.add(corner.map(f32::from_le_bytes)));
            if let Some([r, g, b]) = base {
                let flags = u16::from_le_bytes([facet[48], facet[49]]) as u32;
                let color = if flags & 0x8000 == 0 { [five(flags, 0), five(flags, 5), five(flags, 10), 1.0] } else { [r, g, b, 1.0] };
                out.facets.colors.push(color.map(quantize));
            }
        }
    }
    Ok(out.facets)
}

fn ascii(input: &Input) -> Result<Facets> {
    let mut out = Gatherer::new(0);
    let mut lines = input.lines(0)?;
    while let Some(line) = lines.line()? {
        let mut words = line.split_ascii_whitespace();
        while let Some(word) = words.next() {
            if word.eq_ignore_ascii_case("vertex") {
                let mut next = || words.next().and_then(|word| word.parse::<f32>().ok()).unwrap_or(f32::NAN);
                out.add([next(), next(), next()]);
            }
        }
    }
    out.facets.vertex.truncate(out.facets.vertex.len() / 3 * 3);
    Ok(out.facets)
}

pub fn read(input: Input) -> Result<File> {
    let head = input.head(HEAD)?;
    let text = head.trim_ascii_start().starts_with(b"solid") && !is_binary(&head, input.len());
    let Facets { points, vertex, colors } = if text { ascii(&input)? } else { binary(&input)? };
    ensure!(!vertex.is_empty(), "the model has nothing in it to show");
    let mut builder = Builder::new(None, z_up());
    let material = builder.material(if colors.is_empty() { plain() } else { colored() });
    let corners = Corners { vertex, colors: Layer::Faces(colors), ..Default::default() };
    builder.show(0, vec![corners.part(&points, material).0]);
    Ok(builder.finish())
}
