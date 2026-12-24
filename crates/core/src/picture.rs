use crate::formats::{Strip, strip};
use crate::image::{Pixels, check, decode, expand, png_reader};
use crate::render::tick_blend;
use crate::scene::TICKS_PER_SECOND;
use anyhow::{Context, Result, anyhow};
use image::AnimationDecoder;
use image::codecs::gif::GifDecoder;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const FASTEST: u32 = 10;
const UNTIMED: u32 = 100;

type Frame = (Vec<u8>, f32);

struct Reel {
    width: u32,
    height: u32,
    next: Box<dyn FnMut() -> Result<Option<Frame>>>,
}

enum Motion {
    Still,
    Strip { strip: Strip, time: f32 },
    Reel { bytes: Arc<[u8]>, reel: Reel, ahead: Option<Frame>, left: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    pub from: [u32; 4],
    pub to: [u32; 4],
    pub blend: f32,
}

pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub fresh: Option<Pixels>,
    pub problem: Option<String>,
    motion: Motion,
}

pub fn meta_path(path: &Path) -> PathBuf {
    let mut beside = path.as_os_str().to_owned();
    beside.push(".mcmeta");
    beside.into()
}

// Browsers treat delays of 10 ms or less as 100 ms.
fn seconds(delay: u32) -> f32 {
    (if delay <= FASTEST { UNTIMED } else { delay }) as f32 / 1000.0
}

fn over(below: &mut [u8; 4], above: &[u8; 4]) {
    let share = above[3] as f32 / 255.0;
    let kept = below[3] as f32 / 255.0 * (1.0 - share);
    let alpha = share + kept;
    if alpha > 0.0 {
        for channel in 0..3 {
            below[channel] = ((above[channel] as f32 * share + below[channel] as f32 * kept) / alpha).round() as u8;
        }
    }
    below[3] = (alpha * 255.0).round() as u8;
}

fn apng(bytes: &Arc<[u8]>) -> Result<Option<Reel>> {
    let mut reader = png_reader(Cursor::new(bytes.clone()))?;
    let Some(control) = reader.info().animation_control() else { return Ok(None) };
    let mut left = control.num_frames;
    let (width, height) = (reader.info().width, reader.info().height);
    let mut cover = reader.info().frame_control().is_none();
    let mut data = vec![0; reader.output_buffer_size().context("the image is too large")?];
    let mut canvas = vec![0u8; width as usize * height as usize * 4];
    let next = move || {
        if left == 0 {
            return Ok(None);
        }
        left -= 1;
        if std::mem::take(&mut cover) {
            reader.next_frame(&mut data)?;
        }
        let size = reader.next_frame(&mut data)?.buffer_size();
        let control = *reader.info().frame_control().context("a frame has no size")?;
        let frame = expand(reader.output_color_type().0.samples(), &data[..size]);
        let wide = control.width as usize * 4;
        let row = |y: usize| ((control.y_offset as usize + y) * width as usize + control.x_offset as usize) * 4;
        let mut shown = canvas.clone();
        for (y, from) in frame.chunks_exact(wide).enumerate() {
            let to = &mut shown[row(y)..][..wide];
            match control.blend_op {
                png::BlendOp::Source => to.copy_from_slice(from),
                png::BlendOp::Over => to.as_chunks_mut::<4>().0.iter_mut().zip(from.as_chunks::<4>().0).for_each(|(below, above)| over(below, above)),
            }
        }
        if control.dispose_op != png::DisposeOp::Previous {
            canvas.clone_from(&shown);
        }
        if control.dispose_op == png::DisposeOp::Background {
            (0..control.height as usize).for_each(|y| canvas[row(y)..][..wide].fill(0));
        }
        let parts = if control.delay_den == 0 { 100 } else { control.delay_den as u32 };
        Ok(Some((shown, seconds(control.delay_num as u32 * 1000 / parts))))
    };
    Ok(Some(Reel { width, height, next: Box::new(next) }))
}

fn gif(bytes: &Arc<[u8]>) -> Result<Option<Reel>> {
    let decoder = GifDecoder::new(Cursor::new(bytes.clone()))?;
    let (width, height) = image::ImageDecoder::dimensions(&decoder);
    check(width, height)?;
    let mut frames = decoder.into_frames();
    let next = move || {
        let Some(frame) = frames.next().transpose()? else { return Ok(None) };
        let (over, under) = frame.delay().numer_denom_ms();
        Ok(Some((frame.into_buffer().into_raw(), seconds(over / under))))
    };
    Ok(Some(Reel { width, height, next: Box::new(next) }))
}

fn webp(bytes: &Arc<[u8]>) -> Result<Option<Reel>> {
    let mut decoder = image_webp::WebPDecoder::new(Cursor::new(bytes.clone()))?;
    if !decoder.is_animated() {
        return Ok(None);
    }
    let (width, height) = decoder.dimensions();
    check(width, height)?;
    let mut left = decoder.num_frames();
    let mut data = vec![0; decoder.output_buffer_size().context("the image is too large")?];
    let next = move || {
        if left == 0 {
            return Ok(None);
        }
        left -= 1;
        let delay = decoder.read_frame(&mut data)?;
        Ok(Some((expand(if decoder.has_alpha() { 4 } else { 3 }, &data), seconds(delay))))
    };
    Ok(Some(Reel { width, height, next: Box::new(next) }))
}

fn reel(bytes: &Arc<[u8]>) -> Result<Option<Reel>> {
    match bytes[..] {
        [0x89, b'P', b'N', b'G', ..] => apng(bytes),
        [b'G', b'I', b'F', b'8', ..] => gif(bytes),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => webp(bytes),
        _ => Ok(None),
    }
}

fn damaged(error: anyhow::Error) -> String {
    format!("The rest of the animation could not be read: {error:#}")
}

impl Picture {
    pub fn open(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path)?;
        let beside = meta_path(path);
        let meta = if beside.is_file() { Some(std::fs::read(beside)?) } else { None };
        Self::parse(bytes, meta.as_deref())
    }

    pub fn parse(bytes: Vec<u8>, meta: Option<&[u8]>) -> Result<Self> {
        if let Some(meta) = meta {
            let sheet = decode(&bytes)?;
            if let Some(strip) = strip(sheet.width, sheet.height, meta) {
                let [_, _, width, height] = strip.first();
                let motion = if strip.frames.len() > 1 { Motion::Strip { strip, time: 0.0 } } else { Motion::Still };
                return Ok(Self { width, height, fresh: Some(sheet), problem: None, motion });
            }
        }
        let bytes: Arc<[u8]> = bytes.into();
        let Some(mut reel) = reel(&bytes)? else {
            return decode(&bytes).map(|pixels| Self::still(pixels, None));
        };
        let (width, height) = (reel.width, reel.height);
        let (rgba, left) = (reel.next)()?.context("the image is empty")?;
        let first = Pixels { width, height, rgba };
        Ok(match (reel.next)() {
            Ok(None) => Self::still(first, None),
            Ok(ahead) => Self { width, height, fresh: Some(first), problem: None, motion: Motion::Reel { bytes, reel, ahead, left } },
            Err(error) => Self::still(first, Some(damaged(error))),
        })
    }

    fn still(pixels: Pixels, problem: Option<String>) -> Self {
        Self { width: pixels.width, height: pixels.height, fresh: Some(pixels), problem, motion: Motion::Still }
    }

    pub fn animated(&self) -> bool {
        !matches!(self.motion, Motion::Still)
    }

    pub fn advance(&mut self, elapsed: f32) {
        match &mut self.motion {
            Motion::Still => {}
            Motion::Strip { strip, time } => *time = (*time + elapsed) % (strip.ticks() as f32 / TICKS_PER_SECOND),
            Motion::Reel { bytes, reel, ahead, left } => {
                *left -= elapsed;
                if *left > 0.0 {
                    return;
                }
                match following(bytes, reel, ahead) {
                    Ok((rgba, delay)) => {
                        *left = (*left + delay).max(0.0);
                        self.fresh = Some(Pixels { width: self.width, height: self.height, rgba });
                    }
                    Err(error) => {
                        self.problem = Some(damaged(error));
                        self.motion = Motion::Still;
                    }
                }
            }
        }
    }

    pub fn shot(&self) -> Shot {
        let Motion::Strip { strip, time } = &self.motion else {
            let whole = [0, 0, self.width, self.height];
            return Shot { from: whole, to: whole, blend: 0.0 };
        };
        let mut elapsed = *time;
        let last = strip.frames.len() - 1;
        let mut at = 0;
        while at < last && elapsed >= strip.seconds(at) {
            elapsed -= strip.seconds(at);
            at += 1;
        }
        let next = (at + 1) % strip.frames.len();
        let blend = if strip.interpolate { tick_blend(elapsed, strip.seconds(at)) } else { 0.0 };
        Shot { from: strip.area(strip.frames[at].0), to: strip.area(strip.frames[next].0), blend }
    }
}

fn following(bytes: &Arc<[u8]>, current: &mut Reel, ahead: &mut Option<Frame>) -> Result<Frame> {
    if let Some(frame) = ahead.take() {
        return Ok(frame);
    }
    if let Some(frame) = (current.next)()? {
        return Ok(frame);
    }
    *current = reel(bytes)?.ok_or_else(|| anyhow!("the animation is gone"))?;
    (current.next)()?.context("the animation is empty")
}
