use anyhow::{Context, Result, anyhow, bail, ensure};
use std::io::Cursor;
use std::path::PathBuf;

pub const MAX_SIZE: u32 = 16384;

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

fn expand(channels: usize, data: &[u8]) -> Vec<u8> {
    match channels {
        1 => data.iter().flat_map(|v| [*v, *v, *v, 255]).collect(),
        2 => data.as_chunks::<2>().0.iter().flat_map(|[v, a]| [*v, *v, *v, *a]).collect(),
        3 => data.as_chunks::<3>().0.iter().flat_map(|[r, g, b]| [*r, *g, *b, 255]).collect(),
        _ => data.to_vec(),
    }
}

fn check(width: u32, height: u32) -> Result<()> {
    ensure!(width > 0 && height > 0 && width <= MAX_SIZE && height <= MAX_SIZE, "a texture is {width} x {height}, which is too large");
    Ok(())
}

fn png(data: &[u8]) -> Result<Pixels> {
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.ignore_checksums(true);
    let mut reader = decoder.read_info()?;
    let (width, height) = (reader.info().width, reader.info().height);
    check(width, height)?;
    let mut data = vec![0; reader.output_buffer_size().context("the image is too large")?];
    let frame = reader.next_frame(&mut data)?;
    data.truncate(frame.buffer_size());
    let channels = reader.output_color_type().0.samples();
    Ok(Pixels { width, height, rgba: if channels == 4 { data } else { expand(channels, &data) } })
}

fn jpeg(data: &[u8]) -> Result<Pixels> {
    use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA).set_max_width(MAX_SIZE as usize).set_max_height(MAX_SIZE as usize);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(data), options);
    let rgba = decoder.decode().map_err(|error| anyhow!("{error:?}"))?;
    let info = decoder.info().context("the image has no size")?;
    Ok(Pixels { width: info.width as u32, height: info.height as u32, rgba })
}

fn webp(data: &[u8]) -> Result<Pixels> {
    let mut decoder = image_webp::WebPDecoder::new(Cursor::new(data))?;
    let (width, height) = decoder.dimensions();
    check(width, height)?;
    let mut pixels = vec![0; decoder.output_buffer_size().context("the image is too large")?];
    decoder.read_image(&mut pixels)?;
    Ok(Pixels { width, height, rgba: if decoder.has_alpha() { pixels } else { expand(3, &pixels) } })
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
    match &sources[index] {
        Source::Bytes(data) => decode(data),
        Source::File(path) => decode(&std::fs::read(path)?).with_context(|| format!("\"{}\"", path.file_name().unwrap_or_default().to_string_lossy())),
        Source::Missing(name) => Err(anyhow!("\"{name}\" could not be found")),
        Source::Bump(image) => produce(sources, *image).map(bump),
        Source::Mix(feeds) => {
            let mut opened: Vec<(usize, Pixels)> = Vec::new();
            for feed in feeds {
                if let Feed::From { image, .. } | Feed::Opacity(image) = feed
                    && opened.iter().all(|(known, _)| known != image)
                {
                    opened.push((*image, produce(sources, *image)?));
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
    }
}

pub fn decode(data: &[u8]) -> Result<Pixels> {
    let pixels = match data {
        [0x89, b'P', b'N', b'G', ..] => png(data)?,
        [0xff, 0xd8, ..] => jpeg(data)?,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => webp(data)?,
        [0xab, b'K', b'T', b'X', ..] | [b's', b'B', ..] => basis(data)?,
        [b'D', b'D', b'S', b' ', ..] => dds(data)?,
        [b'8', b'B', b'P', b'S', ..] => psd(data)?,
        [b'B', b'M', ..] => other(data, image::ImageFormat::Bmp)?,
        [b'G', b'I', b'F', b'8', ..] => other(data, image::ImageFormat::Gif)?,
        [b'I', b'I', b'*', 0, ..] | [b'M', b'M', 0, b'*', ..] => other(data, image::ImageFormat::Tiff)?,
        _ => other(data, image::ImageFormat::Tga).map_err(|_| anyhow!("the image format is not known"))?,
    };
    ensure!(pixels.rgba.len() == pixels.width as usize * pixels.height as usize * 4, "the image data is the wrong size");
    Ok(pixels)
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
