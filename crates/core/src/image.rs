use crate::disk::{Input, Reader};
use anyhow::{Context, Result, anyhow, bail, ensure};
use glam::{Vec3, Vec4};
use std::borrow::Borrow;
use std::cell::Cell;
use std::io::{BufRead, BufReader, Cursor, Read, Seek};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, PoisonError};

pub const MAX_SIZE: u32 = 16384;
const DECODING: usize = 128 << 20;
const READ: usize = 1 << 16;
const SOFT_EDGE: usize = 8;
const SMALL: u32 = 128 * 128;
pub const IMAGES: [&str; 5] = ["png", "gif", "bmp", "webp", "tga"];

pub enum Source {
    Bytes(Vec<u8>),
    File(PathBuf),
    Missing(String),
    Bump(usize),
    Mix([Feed; 4]),
}

#[derive(Clone, Copy)]
pub enum Feed {
    Value(u8),
    From { image: usize, channel: usize, invert: bool },
    Opacity(usize),
}

pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Pixels {
    pub fn crop(&self, [left, top, width, height]: [u32; 4]) -> Self {
        let rows = self.rgba.chunks_exact(self.width as usize * 4).skip(top as usize).take(height as usize);
        Self { width, height, rgba: rows.flat_map(|row| &row[left as usize * 4..(left + width) as usize * 4]).copied().collect() }
    }

    pub fn small(&self) -> bool {
        self.width * self.height <= SMALL
    }

    pub fn coverage(&self) -> Coverage {
        let mut seen = Seen::default();
        seen.add(self.rgba.iter().skip(3).step_by(4).copied());
        seen.coverage()
    }

    pub fn shrunk(&self, limit: u32) -> Option<Self> {
        Shrinker::new(self.width, self.height, limit).map(|shrinker| shrinker.all(&self.rgba, self.width, 4).0)
    }

    fn within(self, limit: Option<u32>) -> (Self, Option<Coverage>) {
        match limit.and_then(|limit| Shrinker::new(self.width, self.height, limit)) {
            Some(shrinker) => {
                let (pixels, coverage) = shrinker.all(&self.rgba, self.width, 4);
                (pixels, Some(coverage))
            }
            None => (self, None),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Coverage {
    Full,
    Cutout,
    SoftCutout,
    Partial,
}

#[derive(Clone, Copy, Default)]
struct Seen {
    total: usize,
    holes: usize,
    soft: usize,
}

impl Seen {
    fn add(&mut self, alphas: impl Iterator<Item = u8>) {
        for alpha in alphas {
            self.total += 1;
            self.holes += (alpha == 0) as usize;
            self.soft += (alpha > 0 && alpha < 255) as usize;
        }
    }

    fn coverage(self) -> Coverage {
        match (self.holes, self.soft) {
            (0, 0) => Coverage::Full,
            (_, 0) => Coverage::Cutout,
            (1.., soft) if soft < self.total / SOFT_EDGE => Coverage::SoftCutout,
            _ => Coverage::Partial,
        }
    }
}

struct Shrinker {
    step: [u32; 2],
    width: u32,
    height: u32,
    totals: Vec<[u32; 4]>,
    rows: u32,
    rgba: Vec<u8>,
    seen: Seen,
}

impl Shrinker {
    fn new(width: u32, height: u32, limit: u32) -> Option<Self> {
        if width <= limit && height <= limit {
            return None;
        }
        let step = width.max(height).div_ceil(limit);
        let (small, low) = ((width / step).max(1), (height / step).max(1));
        Some(Self { step: [width / small, height / low], width: small, height: low, totals: vec![[0; 4]; small as usize], rows: 0, rgba: Vec::with_capacity((small * low * 4) as usize), seen: Seen::default() })
    }

    fn texels<const N: usize>(&mut self, row: &[u8], texel: impl Fn([u8; N]) -> [u8; 4]) {
        self.seen.add(row.as_chunks::<N>().0.iter().map(|values| texel(*values)[3]));
        for (total, texels) in self.totals.iter_mut().zip(row.chunks_exact(N * self.step[0] as usize)) {
            for values in texels.as_chunks::<N>().0 {
                let texel = texel(*values);
                (0..4).for_each(|c| total[c] += texel[c] as u32);
            }
        }
    }

    fn add(&mut self, row: &[u8], channels: usize) {
        match channels {
            1 => self.texels(row, |[v]| [v, v, v, 255]),
            2 => self.texels(row, |[v, a]| [v, v, v, a]),
            3 => self.texels(row, |[r, g, b]| [r, g, b, 255]),
            _ => self.texels(row, |texel: [u8; 4]| texel),
        }
        self.rows += 1;
        if self.rows == self.step[1] {
            if self.rgba.len() < (self.width * self.height * 4) as usize {
                let area = self.step[0] * self.step[1];
                self.rgba.extend(self.totals.iter().flat_map(|total| total.map(|sum| (sum / area) as u8)));
            }
            self.totals.fill([0; 4]);
            self.rows = 0;
        }
    }

    fn all(mut self, data: &[u8], width: u32, channels: usize) -> (Pixels, Coverage) {
        data.chunks_exact(width as usize * channels).for_each(|row| self.add(row, channels));
        self.done()
    }

    fn done(self) -> (Pixels, Coverage) {
        (Pixels { width: self.width, height: self.height, rgba: self.rgba }, self.seen.coverage())
    }
}

#[derive(Default)]
pub struct Budget {
    used: Mutex<usize>,
    freed: Condvar,
}

pub struct Share<'a> {
    budget: &'a Budget,
    held: Cell<usize>,
}

impl Budget {
    pub fn share(&self) -> Share<'_> {
        Share { budget: self, held: Cell::new(0) }
    }
}

impl Share<'_> {
    fn take(&self, bytes: usize) {
        let mut used = self.budget.used.lock().unwrap_or_else(PoisonError::into_inner);
        while self.held.get() == 0 && *used > 0 && *used + bytes > DECODING {
            used = self.budget.freed.wait(used).unwrap_or_else(PoisonError::into_inner);
        }
        *used += bytes;
        self.held.set(self.held.get() + bytes);
    }
}

impl Drop for Share<'_> {
    fn drop(&mut self) {
        *self.budget.used.lock().unwrap_or_else(PoisonError::into_inner) -= self.held.get();
        self.budget.freed.notify_all();
    }
}

fn widen<const N: usize>(rgba: &mut [u8], texel: impl Fn([u8; N]) -> [u8; 4]) {
    let count = rgba.len() / 4;
    let start = rgba.len() - count * N;
    for at in 0..count {
        let from = start + at * N;
        let values = std::array::from_fn(|c| rgba[from + c]);
        rgba[at * 4..at * 4 + 4].copy_from_slice(&texel(values));
    }
}

pub(crate) fn expand(channels: usize, data: &[u8]) -> Vec<u8> {
    let count = data.len() / channels;
    let mut rgba = vec![0; count * 4];
    rgba[count * (4 - channels)..].copy_from_slice(data);
    fill_in(&mut rgba, channels);
    rgba
}

fn fill_in(rgba: &mut [u8], channels: usize) {
    match channels {
        1 => widen(rgba, |[v]| [v, v, v, 255]),
        2 => widen(rgba, |[v, a]| [v, v, v, a]),
        3 => widen(rgba, |[r, g, b]| [r, g, b, 255]),
        _ => {}
    }
}

fn unpack(width: u32, height: u32, channels: usize, read: impl FnOnce(&mut [u8]) -> Result<()>) -> Result<Vec<u8>> {
    let count = width as usize * height as usize;
    let mut rgba = vec![0; count * 4];
    read(&mut rgba[count * (4 - channels)..])?;
    fill_in(&mut rgba, channels);
    Ok(rgba)
}

pub(crate) fn check(width: u32, height: u32) -> Result<()> {
    ensure!(width > 0 && height > 0 && width <= MAX_SIZE && height <= MAX_SIZE, "a texture is {width} x {height}, which is too large");
    Ok(())
}

pub(crate) fn png_reader<R: BufRead + Seek>(source: R) -> Result<png::Reader<R>> {
    let mut decoder = png::Decoder::new(source);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.ignore_checksums(true);
    let reader = decoder.read_info()?;
    check(reader.info().width, reader.info().height)?;
    Ok(reader)
}

fn png(source: impl BufRead + Seek, limit: Option<u32>, share: &Share) -> Result<(Pixels, Option<Coverage>)> {
    let mut reader = png_reader(source)?;
    let (width, height) = (reader.info().width, reader.info().height);
    let channels = reader.output_color_type().0.samples();
    if !reader.info().interlaced
        && let Some(mut shrinker) = limit.and_then(|limit| Shrinker::new(width, height, limit))
    {
        while let Some(row) = reader.next_row()? {
            shrinker.add(row.data(), channels);
        }
        let (pixels, coverage) = shrinker.done();
        return Ok((pixels, Some(coverage)));
    }
    share.take(width as usize * height as usize * 4);
    let rgba = unpack(width, height, channels, |out| Ok(reader.next_frame(out).map(drop)?))?;
    Ok((Pixels { width, height, rgba }, None))
}

fn jpeg(data: &[u8], limit: Option<u32>, share: &Share) -> Result<(Pixels, Option<Coverage>)> {
    use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA).set_max_width(MAX_SIZE as usize).set_max_height(MAX_SIZE as usize);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(data), options);
    decoder.decode_headers().map_err(|error| anyhow!("{error:?}"))?;
    let info = decoder.info().context("the image has no size")?;
    let (width, height) = (info.width as u32, info.height as u32);
    let shrinker = limit.and_then(|limit| Shrinker::new(width, height, limit));
    let channels = if shrinker.is_some() { 3 } else { 4 };
    if channels == 3 {
        decoder.set_options(options.jpeg_set_out_colorspace(ColorSpace::RGB));
    }
    share.take(width as usize * height as usize * channels);
    let data = decoder.decode().map_err(|error| anyhow!("{error:?}"))?;
    Ok(match shrinker {
        Some(shrinker) => {
            let (pixels, coverage) = shrinker.all(&data, width, channels);
            (pixels, Some(coverage))
        }
        None => (Pixels { width, height, rgba: data }, None),
    })
}

fn webp(data: &[u8], limit: Option<u32>, share: &Share) -> Result<(Pixels, Option<Coverage>)> {
    let mut decoder = image_webp::WebPDecoder::new(Cursor::new(data))?;
    let (width, height) = decoder.dimensions();
    check(width, height)?;
    let channels = if decoder.has_alpha() { 4 } else { 3 };
    if let Some(shrinker) = limit.and_then(|limit| Shrinker::new(width, height, limit)) {
        let mut pixels = vec![0; decoder.output_buffer_size().context("the image is too large")?];
        share.take(pixels.len());
        decoder.read_image(&mut pixels)?;
        let (pixels, coverage) = shrinker.all(&pixels, width, channels);
        return Ok((pixels, Some(coverage)));
    }
    share.take(width as usize * height as usize * 4);
    let rgba = unpack(width, height, channels, |out| Ok(decoder.read_image(out)?))?;
    Ok((Pixels { width, height, rgba }, None))
}

fn basis(data: &[u8]) -> Result<Pixels> {
    let transcoder = basisu::Transcoder::new(data).map_err(|error| anyhow!("{error:?}"))?;
    let (width, height) = transcoder.base_dimensions();
    check(width, height)?;
    let rgba = transcoder.transcode(0, basisu::TargetFormat::Rgba32, basisu::DecodeFlags::NONE).map_err(|error| anyhow!("{error:?}"))?;
    Ok(Pixels { width, height, rgba })
}

fn other(data: &[u8], format: image::ImageFormat) -> Result<Pixels> {
    let mut reader = image::ImageReader::with_format(Cursor::new(data), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIZE);
    limits.max_image_height = Some(MAX_SIZE);
    reader.limits(limits);
    let picture = reader.decode()?.into_rgba8();
    Ok(Pixels { width: picture.width(), height: picture.height(), rgba: picture.into_raw() })
}

fn number(data: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(data.get(at..at + 4).context("the image is cut short")?.try_into()?))
}

fn dds(data: &[u8]) -> Result<Pixels> {
    let (height, width) = (number(data, 12)?, number(data, 16)?);
    check(width, height)?;
    let four: [u8; 4] = number(data, 84)?.to_le_bytes();
    let (code, start) = if &four == b"DX10" { (number(data, 128)?, 148) } else { (0, 128) };
    let body = data.get(start..).context("the image is cut short")?;
    let (w, h) = (width as usize, height as usize);
    let mut rgba = vec![255u8; w * h * 4];
    type Block = fn(&[u8], &mut [u8], usize);
    let grey: Block = |block, out, pitch| {
        let mut one = [0u8; 16];
        bcdec_rs::bc4(block, &mut one, 4, false);
        (0..16).for_each(|i| out[i / 4 * pitch + i % 4 * 4..][..3].fill(one[i]));
    };
    let pair: Block = |block, out, pitch| {
        let mut two = [0u8; 32];
        bcdec_rs::bc5(block, &mut two, 8, false);
        for i in 0..16 {
            let (x, y) = (two[i * 2], two[i * 2 + 1]);
            let (a, b) = (x as f32 / 127.5 - 1.0, y as f32 / 127.5 - 1.0);
            let z = ((1.0 - a * a - b * b).max(0.0).sqrt() * 127.5 + 127.5) as u8;
            out[i / 4 * pitch + i % 4 * 4..][..3].copy_from_slice(&[x, y, z]);
        }
    };
    let block: Option<(usize, Block)> = match (&four, code) {
        (b"DXT1", _) | (_, 70..=72) => Some((8, bcdec_rs::bc1)),
        (b"DXT2" | b"DXT3", _) | (_, 73..=75) => Some((16, bcdec_rs::bc2)),
        (b"DXT4" | b"DXT5", _) | (_, 76..=78) => Some((16, bcdec_rs::bc3)),
        (b"ATI1" | b"BC4U", _) | (_, 79..=81) => Some((8, grey)),
        (b"ATI2" | b"BC5U", _) | (_, 82..=84) => Some((16, pair)),
        (_, 97..=99) => Some((16, bcdec_rs::bc7)),
        _ => None,
    };
    if let Some((size, unpack)) = block {
        let across = w.div_ceil(4);
        ensure!(body.len() >= across * h.div_ceil(4) * size, "the image is cut short");
        for (index, source) in body.chunks_exact(size).take(across * h.div_ceil(4)).enumerate() {
            let mut tile = [255u8; 64];
            unpack(source, &mut tile, 16);
            let (x, y) = (index % across * 4, index / across * 4);
            for row in 0..4.min(h - y) {
                let wide = 4.min(w - x) * 4;
                let to = ((y + row) * w + x) * 4;
                rgba[to..to + wide].copy_from_slice(&tile[row * 16..row * 16 + wide]);
            }
        }
        return Ok(Pixels { width, height, rgba });
    }
    let (bits, masks) = match code {
        28 | 29 => (32, [0xff, 0xff00, 0xff_0000, 0xff00_0000]),
        87 | 91 => (32, [0xff_0000, 0xff00, 0xff, 0xff00_0000]),
        88 | 93 => (32, [0xff_0000, 0xff00, 0xff, 0]),
        0 if four == [0; 4] => (number(data, 88)?, [number(data, 92)?, number(data, 96)?, number(data, 100)?, if number(data, 80)? & 3 != 0 { number(data, 104)? } else { 0 }]),
        _ => bail!("this kind of DDS image is not supported"),
    };
    ensure!(matches!(bits, 8 | 16 | 24 | 32), "this kind of DDS image is not supported");
    let step = bits as usize / 8;
    ensure!(body.len() >= w * h * step, "the image is cut short");
    for (pixel, source) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(body.chunks_exact(step)) {
        let value = source.iter().rev().fold(0u32, |value, byte| value << 8 | *byte as u32);
        for (out, mask) in pixel.iter_mut().zip(masks).filter(|(_, mask)| *mask != 0) {
            let shift = mask.trailing_zeros();
            *out = (((value & mask) >> shift) as u64 * 255 / (mask >> shift) as u64) as u8;
        }
        if masks[1] == 0 && masks[2] == 0 {
            (pixel[1], pixel[2]) = (pixel[0], pixel[0]);
        }
    }
    Ok(Pixels { width, height, rgba })
}

fn psd(data: &[u8]) -> Result<Pixels> {
    let take = |at: usize, size: usize| at.checked_add(size).and_then(|end| data.get(at..end)).map(|bytes| bytes.iter().fold(0usize, |value, byte| value << 8 | *byte as usize)).context("the image is cut short");
    let (version, channels, height, width, depth, mode) = (take(4, 2)?, take(12, 2)?, take(14, 4)?, take(18, 4)?, take(22, 2)?, take(24, 2)?);
    check(width as u32, height as u32)?;
    ensure!(version == 1 && matches!(depth, 8 | 16) && matches!(mode, 1 | 3), "this kind of PSD image is not supported");
    let mut at = 26;
    for _ in 0..3 {
        at += 4 + take(at, 4)?;
    }
    let packed = take(at, 2)?;
    at += 2;
    let step = depth / 8;
    let row = width * step;
    let mut planes = Vec::with_capacity(channels * height * row);
    match packed {
        0 => planes.extend_from_slice(data.get(at..at + channels * height * row).context("the image is cut short")?),
        1 => {
            let rows = channels * height;
            let mut from = at + rows * 2;
            for index in 0..rows {
                let size = take(at + index * 2, 2)?;
                let source = data.get(from..from + size).context("the image is cut short")?;
                let goal = planes.len() + row;
                let mut i = 0;
                while i < source.len() && planes.len() < goal {
                    let head = source[i] as i8 as i32;
                    i += 1;
                    if head >= 0 {
                        let end = (i + head as usize + 1).min(source.len());
                        planes.extend_from_slice(&source[i..end]);
                        i = end;
                    } else if head != -128 && i < source.len() {
                        planes.extend(std::iter::repeat_n(source[i], (1 - head) as usize));
                        i += 1;
                    }
                }
                planes.resize(goal, 0);
                from += size;
            }
        }
        _ => bail!("this kind of PSD image is not supported"),
    }
    let plane = width * height;
    let at = |channel: usize, pixel: usize| planes[(channel * plane + pixel) * step];
    let colors = if mode == 1 { 1 } else { 3 };
    ensure!(channels >= colors, "the image has too few channels");
    let rgba = (0..plane).flat_map(|pixel| [at(0, pixel), at(1 % colors, pixel), at(2 % colors, pixel), if channels > colors { at(colors, pixel) } else { 255 }]).collect();
    Ok(Pixels { width: width as u32, height: height as u32, rgba })
}

fn bump(source: Pixels) -> Pixels {
    let grey = source.rgba.as_chunks::<4>().0.iter().all(|[r, g, b, _]| r.abs_diff(*g) < 12 && g.abs_diff(*b) < 12);
    if !grey {
        return source;
    }
    let (w, h) = (source.width as usize, source.height as usize);
    let height = |x: usize, y: usize| source.rgba[(y % h * w + x % w) * 4] as f32 / 255.0;
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let slope = [height(x + w - 1, y) - height(x + 1, y), height(x, y + 1) - height(x, y + h - 1)].map(|slope| slope * 2.0);
            let scale = 127.5 / (slope[0] * slope[0] + slope[1] * slope[1] + 1.0).sqrt();
            rgba.extend([slope[0], slope[1], 1.0].map(|value| (value * scale + 127.5) as u8));
            rgba.push(255);
        }
    }
    Pixels { width: source.width, height: source.height, rgba }
}

pub fn produce(sources: &[Source], index: usize) -> Result<Pixels> {
    produce_within(sources, index, None, &Budget::default().share()).map(|(pixels, _)| pixels)
}

pub fn produce_within(sources: &[Source], index: usize, limit: Option<u32>, share: &Share) -> Result<(Pixels, Option<Coverage>)> {
    match &sources[index] {
        Source::Bytes(data) => decode_within(data, limit, share),
        Source::File(path) => decode_from(Input::disk(path)?.into(), limit, share).with_context(|| format!("\"{}\"", path.file_name().unwrap_or_default().to_string_lossy())),
        Source::Missing(name) => Err(anyhow!("\"{name}\" could not be found")),
        Source::Bump(image) => Ok(bump(produce_within(sources, *image, None, share)?.0).within(limit)),
        Source::Mix(feeds) => mix(sources, feeds, share).map(|pixels| pixels.within(limit)),
    }
}

fn mix(sources: &[Source], feeds: &[Feed; 4], share: &Share) -> Result<Pixels> {
    let mut opened: Vec<(usize, Pixels)> = Vec::new();
    for feed in feeds {
        if let Feed::From { image, .. } | Feed::Opacity(image) = feed
            && opened.iter().all(|(known, _)| known != image)
        {
            opened.push((*image, produce_within(sources, *image, None, share)?.0));
        }
    }
    let width = opened.iter().map(|(_, pixels)| pixels.width).max().unwrap_or(1);
    let height = opened.iter().map(|(_, pixels)| pixels.height).max().unwrap_or(1);
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    for (slot, feed) in feeds.iter().enumerate() {
        let (image, channel, invert) = match *feed {
            Feed::Value(value) => {
                rgba.iter_mut().skip(slot).step_by(4).for_each(|out| *out = value);
                continue;
            }
            Feed::From { image, channel, invert } => (image, channel, invert),
            Feed::Opacity(image) => (image, 4, false),
        };
        let from = &opened.iter().find(|(known, _)| *known == image).context("an image is missing")?.1;
        let channel = if channel < 4 { channel } else if from.rgba.iter().skip(3).step_by(4).any(|alpha| *alpha < 255) { 3 } else { 0 };
        for y in 0..height as usize {
            let row = y * from.height as usize / height as usize * from.width as usize;
            for x in 0..width as usize {
                let value = from.rgba[(row + x * from.width as usize / width as usize) * 4 + channel];
                rgba[(y * width as usize + x) * 4 + slot] = if invert { 255 - value } else { value };
            }
        }
    }
    Ok(Pixels { width, height, rgba })
}

pub fn decode(data: &[u8]) -> Result<Pixels> {
    decode_within(data, None, &Budget::default().share()).map(|(pixels, _)| pixels)
}

pub fn decode_from<I: Borrow<Input>>(mut source: Reader<I>, limit: Option<u32>, share: &Share) -> Result<(Pixels, Option<Coverage>)> {
    let mut head = Vec::new();
    (&mut source).take(4).read_to_end(&mut head)?;
    if head != b"\x89PNG" {
        return decode_within(&source.all()?, limit, share);
    }
    source.rewind()?;
    let (pixels, coverage) = png(BufReader::with_capacity(READ, source), limit, share)?;
    Ok(if coverage.is_some() { (pixels, coverage) } else { pixels.within(limit) })
}

pub fn decode_within(data: &[u8], limit: Option<u32>, share: &Share) -> Result<(Pixels, Option<Coverage>)> {
    let (pixels, coverage) = match data {
        [0x89, b'P', b'N', b'G', ..] => png(Cursor::new(data), limit, share)?,
        [0xff, 0xd8, ..] => jpeg(data, limit, share)?,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => webp(data, limit, share)?,
        _ => {
            share.take(data.len() * 4);
            let pixels = match data {
                [0xab, b'K', b'T', b'X', ..] | [b's', b'B', ..] => basis(data)?,
                [b'D', b'D', b'S', b' ', ..] => dds(data)?,
                [b'8', b'B', b'P', b'S', ..] => psd(data)?,
                [b'B', b'M', ..] => other(data, image::ImageFormat::Bmp)?,
                [b'G', b'I', b'F', b'8', ..] => other(data, image::ImageFormat::Gif)?,
                [b'I', b'I', b'*', 0, ..] | [b'M', b'M', 0, b'*', ..] => other(data, image::ImageFormat::Tiff)?,
                _ => other(data, image::ImageFormat::Tga).map_err(|_| anyhow!("the image format is not known"))?,
            };
            (pixels, None)
        }
    };
    ensure!(pixels.rgba.len() == pixels.width as usize * pixels.height as usize * 4, "the image data is the wrong size");
    Ok(if coverage.is_some() { (pixels, coverage) } else { pixels.within(limit) })
}

fn shares(from: u32, to: u32) -> Vec<(usize, Vec<f32>)> {
    let (from, to) = (from as u64, to as u64);
    (0..to)
        .map(|at| {
            let (start, end) = (at * from, (at + 1) * from);
            let (first, last) = (start / to, end.div_ceil(to));
            let weights = (first..last).map(|index| (end.min((index + 1) * to) - start.max(index * to)) as f32 / from as f32).collect();
            (first as usize, weights)
        })
        .collect()
}

pub fn fit(source: &Pixels, size: u32) -> Pixels {
    let long = source.width.max(source.height) as u64;
    let [width, height] = [source.width, source.height].map(|side| ((side as u64 * size as u64 + long / 2) / long).max(1) as u32);
    let (across, down) = (shares(source.width, width), shares(source.height, height));
    let mut rows: Vec<Vec4> = Vec::with_capacity(width as usize * source.height as usize);
    for row in source.rgba.chunks_exact(source.width as usize * 4) {
        let row = row.as_chunks::<4>().0;
        rows.extend(across.iter().map(|(first, weights)| {
            let share = |([x, y, z, alpha], weight): (&[u8; 4], &f32)| (Vec3::new(*x as f32, *y as f32, *z as f32) * *alpha as f32).extend(*alpha as f32) * *weight;
            row[*first..].iter().zip(weights).map(share).sum::<Vec4>()
        }));
    }
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for (first, weights) in &down {
        for x in 0..width as usize {
            let sum: Vec4 = weights.iter().enumerate().map(|(index, weight)| rows[(first + index) * width as usize + x] * *weight).sum();
            let color = if sum.w > 0.0 { sum.truncate() / sum.w } else { Vec3::ZERO };
            rgba.extend(color.extend(sum.w).to_array().map(|value| value.round() as u8));
        }
    }
    Pixels { width, height, rgba }
}

pub fn encode_png(bgra: &[u8], width: u32, height: u32, straighten: bool) -> Result<Vec<u8>> {
    let mut rgba = bgra.to_vec();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        if straighten && pixel[3] > 0 {
            let alpha = pixel[3] as u32;
            pixel[..3].iter_mut().for_each(|value| *value = ((*value as u32 * 255 + alpha / 2) / alpha).min(255) as u8);
        }
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.write_header()?.write_image_data(&rgba)?;
    Ok(out)
}
