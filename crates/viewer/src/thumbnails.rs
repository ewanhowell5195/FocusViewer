use crate::screen::device_lost;
use anyhow::{Context, Result};
use focusviewer::gpu::Gpu;
use focusviewer::render::{Renderer, thumbnail};
use focusviewer::scene::Scene;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

pub const SERVE: &str = "--thumbnails";

const WORK_TIME: Duration = Duration::from_secs(30);
const IDLE_TIME: Duration = Duration::from_secs(60);

fn number(input: &mut impl Read) -> std::io::Result<u32> {
    let mut bytes = [0; 4];
    input.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

pub fn ask(input: &mut impl Write, output: &mut impl Read, path: &Path, size: u32) -> std::io::Result<Result<Vec<u8>>> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    let mut request = Vec::with_capacity(8 + wide.len() * 2);
    request.extend_from_slice(&size.to_le_bytes());
    request.extend_from_slice(&(wide.len() as u32).to_le_bytes());
    request.extend(wide.iter().flat_map(|unit| unit.to_le_bytes()));
    input.write_all(&request)?;
    input.flush()?;
    let mut status = [0];
    output.read_exact(&mut status)?;
    let mut payload = vec![0; number(output)? as usize];
    output.read_exact(&mut payload)?;
    Ok(match status[0] {
        0 => Ok(payload),
        _ => Err(anyhow::anyhow!("{}", String::from_utf8_lossy(&payload))),
    })
}

fn draw(renderer: &mut Option<Renderer>, path: &Path, size: u32) -> Result<Vec<u8>> {
    let mut scene = Scene::open_thumbnail(path, size)?;
    let renderer = match renderer {
        Some(renderer) => renderer,
        None => renderer.insert(Renderer::new(Gpu::hardware()?)?),
    };
    thumbnail(renderer, &mut scene, size)
}

pub fn serve() -> Result<()> {
    let deadline = Arc::new(Mutex::new(Instant::now() + IDLE_TIME));
    let watched = deadline.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(250));
            if Instant::now() > *watched.lock().unwrap_or_else(PoisonError::into_inner) {
                std::process::exit(2);
            }
        }
    });
    let set = |time: Duration| *deadline.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now() + time;
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let mut renderer = None;
    loop {
        set(IDLE_TIME);
        let size = match number(&mut input) {
            Ok(size) => size,
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let length = number(&mut input)? as usize;
        let mut bytes = vec![0; length * 2];
        input.read_exact(&mut bytes)?;
        let wide: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        let path = PathBuf::from(OsString::from_wide(&wide));
        set(WORK_TIME);
        let (status, payload) = match draw(&mut renderer, &path, size) {
            Ok(pixels) => (0, pixels),
            Err(error) => {
                if renderer.as_ref().is_some_and(device_lost) {
                    renderer = None;
                }
                (1, format!("{error:#}").into_bytes())
            }
        };
        output.write_all(&[status])?;
        output.write_all(&(payload.len() as u32).to_le_bytes())?;
        output.write_all(&payload)?;
        output.flush().context("the thumbnail could not be sent")?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn answer(status: u8, payload: &[u8]) -> Cursor<Vec<u8>> {
        let mut bytes = vec![status];
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
        Cursor::new(bytes)
    }

    #[test]
    fn requests_carry_size_and_wide_path() {
        let mut sent = Vec::new();
        let pixels = ask(&mut sent, &mut answer(0, &[1, 2, 3, 4]), Path::new("C:/a ü.glb"), 96).unwrap().unwrap();
        assert_eq!(pixels, [1, 2, 3, 4]);
        let wide: Vec<u16> = "C:/a ü.glb".encode_utf16().collect();
        assert_eq!(&sent[..4], &96u32.to_le_bytes());
        assert_eq!(&sent[4..8], &(wide.len() as u32).to_le_bytes());
        assert_eq!(&sent[8..], wide.iter().flat_map(|unit| unit.to_le_bytes()).collect::<Vec<u8>>());
    }

    #[test]
    fn failures_carry_their_reason() {
        let error = ask(&mut Vec::new(), &mut answer(1, b"the model is broken"), Path::new("x.glb"), 32).unwrap().unwrap_err();
        assert_eq!(format!("{error}"), "the model is broken");
        assert!(ask(&mut Vec::new(), &mut answer(7, b"odd"), Path::new("x.glb"), 32).unwrap().is_err());
    }

    #[test]
    fn empty_answers_are_allowed() {
        assert!(ask(&mut Vec::new(), &mut answer(0, &[]), Path::new("x.glb"), 32).unwrap().unwrap().is_empty());
    }

    #[test]
    fn cut_off_answers_are_io_errors() {
        let full = answer(0, &[9; 16]).into_inner();
        for cut in [0, 1, 4, 5, 12] {
            let error = ask(&mut Vec::new(), &mut Cursor::new(full[..cut].to_vec()), Path::new("x.glb"), 32).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof, "cut at {cut}");
        }
    }

    #[test]
    fn numbers_are_little_endian() {
        assert_eq!(number(&mut Cursor::new(vec![1, 2, 3, 4])).unwrap(), 0x0403_0201);
        assert!(number(&mut Cursor::new(vec![1, 2])).is_err());
    }
}
