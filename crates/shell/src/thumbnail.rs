use crate::{Using, failed, read_all, this_library};
use anyhow::{Context, Result, anyhow, ensure};
use focusviewer::gpu::Gpu;
use focusviewer::render::{Renderer, thumbnail};
use focusviewer::scene::Scene;
use std::cell::RefCell;
use std::ffi::{OsString, c_void};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Mutex, PoisonError};
use viewer::handlers::PROGRAM;
use viewer::thumbnails::{SERVE, ask};
use windows::Win32::Foundation::{E_POINTER, E_UNEXPECTED};
use windows::Win32::Graphics::Gdi::{BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, HBITMAP};
use windows::Win32::System::Com::IStream;
use windows::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW};
use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithFile, IInitializeWithFile_Impl, IInitializeWithStream, IInitializeWithStream_Impl};
use windows::Win32::UI::Shell::{IThumbnailProvider, IThumbnailProvider_Impl, WTS_ALPHATYPE, WTSAT_ARGB};
use windows::core::{PCWSTR, Ref, implement};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const LARGEST: u32 = 2560;

struct Shared(Option<Renderer>);

unsafe impl Send for Shared {}

static RENDERER: Mutex<Shared> = Mutex::new(Shared(None));

struct Helper {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
}

static HELPER: Mutex<Option<Helper>> = Mutex::new(None);

#[implement(IInitializeWithStream, IThumbnailProvider)]
pub struct StreamThumbnail {
    stream: RefCell<Option<IStream>>,
    _using: Using,
}

#[implement(IInitializeWithFile, IThumbnailProvider)]
pub struct FileThumbnail {
    path: RefCell<Option<PathBuf>>,
    _using: Using,
}

impl StreamThumbnail {
    pub fn new() -> Self {
        Self { stream: RefCell::new(None), _using: Using::new() }
    }
}

impl FileThumbnail {
    pub fn new() -> Self {
        Self { path: RefCell::new(None), _using: Using::new() }
    }
}

fn render(bytes: Vec<u8>, size: u32) -> Result<Vec<u8>> {
    let mut scene = Scene::parse_thumbnail(bytes, None)?;
    let mut shared = RENDERER.lock().unwrap_or_else(PoisonError::into_inner);
    let mut renderer = match shared.0.take() {
        Some(renderer) => renderer,
        None => Renderer::new(Gpu::hardware()?)?,
    };
    let pixels = thumbnail(&mut renderer, &mut scene, size)?;
    shared.0 = Some(renderer);
    Ok(pixels)
}

fn program() -> Result<PathBuf> {
    let module = this_library(GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT)?;
    let mut name = vec![0u16; 32768];
    let length = unsafe { GetModuleFileNameW(Some(module), &mut name) } as usize;
    Ok(PathBuf::from(OsString::from_wide(&name[..length])).with_file_name(PROGRAM))
}

fn start_helper() -> Result<Helper> {
    let mut child = Command::new(program()?).arg(SERVE).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW).spawn()?;
    let input = child.stdin.take().context("the thumbnail helper has no input")?;
    let output = child.stdout.take().context("the thumbnail helper has no output")?;
    Ok(Helper { child, input, output })
}

fn render_outside(path: &Path, size: u32) -> Result<Vec<u8>> {
    let mut helper = HELPER.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(running) = helper.as_mut()
        && !matches!(running.child.try_wait(), Ok(None))
    {
        *helper = None;
    }
    let fresh = helper.is_none();
    let running = match helper.as_mut() {
        Some(running) => running,
        None => helper.insert(start_helper()?),
    };
    match ask(&mut running.input, &mut running.output, path, size) {
        Ok(answer) => answer,
        Err(error) => {
            if let Some(mut gone) = helper.take() {
                let _ = gone.child.kill();
                let _ = gone.child.wait();
            }
            if fresh {
                return Err(anyhow!("the thumbnail helper stopped: {error}"));
            }
            drop(helper);
            render_outside(path, size)
        }
    }
}

fn bitmap(pixels: &[u8], size: u32) -> Result<HBITMAP> {
    ensure!(pixels.len() == size as usize * size as usize * 4, "the thumbnail is the wrong size");
    let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: size as i32, biHeight: -(size as i32), biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() }, ..Default::default() };
    let mut bits: *mut c_void = std::ptr::null_mut();
    unsafe {
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
        Ok(bitmap)
    }
}

fn provide(size: u32, out: *mut HBITMAP, alpha: *mut WTS_ALPHATYPE, draw: impl FnOnce(u32) -> Result<Vec<u8>>) -> windows::core::Result<()> {
    if out.is_null() || alpha.is_null() {
        return Err(E_POINTER.into());
    }
    let size = size.clamp(16, LARGEST);
    let made = catch_unwind(AssertUnwindSafe(|| bitmap(&draw(size)?, size))).unwrap_or_else(|_| Err(anyhow!("the file could not be handled"))).map_err(failed)?;
    unsafe {
        *out = made;
        *alpha = WTSAT_ARGB;
    }
    Ok(())
}

impl IInitializeWithStream_Impl for StreamThumbnail_Impl {
    fn Initialize(&self, stream: Ref<IStream>, _mode: u32) -> windows::core::Result<()> {
        *self.stream.borrow_mut() = Some(stream.ok()?.clone());
        Ok(())
    }
}

impl IThumbnailProvider_Impl for StreamThumbnail_Impl {
    fn GetThumbnail(&self, size: u32, out: *mut HBITMAP, alpha: *mut WTS_ALPHATYPE) -> windows::core::Result<()> {
        if out.is_null() || alpha.is_null() {
            return Err(E_POINTER.into());
        }
        let stream = self.stream.borrow_mut().take().ok_or(E_UNEXPECTED)?;
        provide(size, out, alpha, |size| render(read_all(&stream)?, size))
    }
}

impl IInitializeWithFile_Impl for FileThumbnail_Impl {
    fn Initialize(&self, path: &PCWSTR, _mode: u32) -> windows::core::Result<()> {
        *self.path.borrow_mut() = Some(unsafe { path.to_string() }?.into());
        Ok(())
    }
}

impl IThumbnailProvider_Impl for FileThumbnail_Impl {
    fn GetThumbnail(&self, size: u32, out: *mut HBITMAP, alpha: *mut WTS_ALPHATYPE) -> windows::core::Result<()> {
        let path = self.path.borrow().clone().ok_or(E_UNEXPECTED)?;
        provide(size, out, alpha, |size| render_outside(&path, size))
    }
}
