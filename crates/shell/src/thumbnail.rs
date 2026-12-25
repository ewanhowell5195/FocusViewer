use crate::{Using, failed, read_all, this_library};
use anyhow::{Context, Result, anyhow, ensure};
use focusviewer::disk::Input;
use focusviewer::formats::strip;
use focusviewer::gpu::Gpu;
use focusviewer::image::{Pixels, decode, fit};
use focusviewer::picture::meta_path;
use focusviewer::render::{Renderer, thumbnail};
use focusviewer::scene::{Load, Scene};
use std::cell::RefCell;
use std::ffi::{OsString, c_void};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Mutex, PoisonError};
use viewer::claim::{Drawer, drawer};
use viewer::handlers::{IMAGE_THUMBNAIL, PROGRAM, TEXTURE_THUMBNAIL};
use viewer::install::Place;
use viewer::system::wide;
use viewer::thumbnails::{SERVE, ask};
use windows::Win32::Foundation::{E_POINTER, E_UNEXPECTED, SIZE};
use windows::Win32::Graphics::Gdi::{BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, GetDIBits, GetObjectW, HBITMAP};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CLSIDFromString, CoCreateInstance, IPersistFile, IStream, STGM_READ, STGM_SHARE_DENY_NONE, STREAM_SEEK_SET};
use windows::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW};
use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithFile, IInitializeWithFile_Impl, IInitializeWithStream, IInitializeWithStream_Impl};
use windows::Win32::UI::Shell::{IEIFLAG_OFFLINE, IEIFLAG_ORIGSIZE, IEIFLAG_SCREEN, IExtractImage, IInitializeWithItem, IShellItem, IThumbnailProvider, IThumbnailProvider_Impl, SHCreateItemFromParsingName, SHCreateMemStream, SHCreateStreamOnFileEx, WTS_ALPHATYPE, WTSAT_ARGB, WTSAT_UNKNOWN};
use windows::core::{GUID, IUnknown, Interface, Owned, PCWSTR, Ref, implement};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const LARGEST: u32 = 2560;
const WINDOWS_IMAGES: GUID = GUID::from_u128(0xc7657c4a_9f68_40fa_a4df_96bc08eb3551);

type Thumbnail = (Owned<HBITMAP>, WTS_ALPHATYPE);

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
    draw: fn(&IStream, u32) -> Result<Thumbnail>,
    _using: Using,
}

#[implement(IInitializeWithFile, IThumbnailProvider)]
pub struct FileThumbnail {
    path: RefCell<Option<PathBuf>>,
    draw: fn(&Path, u32) -> Result<Thumbnail>,
    _using: Using,
}

impl StreamThumbnail {
    pub fn models() -> Self {
        Self { stream: RefCell::new(None), draw: |stream, size| square(&render(read_all(stream)?, size)?, size), _using: Using::new() }
    }

    pub fn images() -> Self {
        Self { stream: RefCell::new(None), draw: image, _using: Using::new() }
    }
}

impl FileThumbnail {
    pub fn models() -> Self {
        Self { path: RefCell::new(None), draw: |path, size| square(&render_outside(path, size)?, size), _using: Using::new() }
    }

    pub fn textures() -> Self {
        Self { path: RefCell::new(None), draw: texture, _using: Using::new() }
    }

    pub fn for_app() -> Self {
        Self { path: RefCell::new(None), draw: for_app, _using: Using::new() }
    }
}

fn render(bytes: Vec<u8>, size: u32) -> Result<Vec<u8>> {
    let mut scene = Scene::load(Input::Memory(bytes), None, Load { thumbnail: Some(size), ..Default::default() })?;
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

fn top_down(width: u32, height: u32) -> BITMAPINFO {
    BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: width as i32, biHeight: -(height as i32), biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() }, ..Default::default() }
}

fn bitmap(pixels: &[u8], width: u32, height: u32) -> Result<Thumbnail> {
    ensure!(pixels.len() == width as usize * height as usize * 4, "the thumbnail is the wrong size");
    let mut bits: *mut c_void = std::ptr::null_mut();
    unsafe {
        let bitmap = Owned::new(CreateDIBSection(None, &top_down(width, height), DIB_RGB_COLORS, &mut bits, None, 0)?);
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
        Ok((bitmap, WTSAT_ARGB))
    }
}

fn square(pixels: &[u8], size: u32) -> Result<Thumbnail> {
    bitmap(pixels, size, size)
}

fn from_windows(stream: &IStream, size: u32) -> windows::core::Result<Thumbnail> {
    let (mut made, mut alpha) = (HBITMAP::default(), WTS_ALPHATYPE::default());
    unsafe {
        let provider: IThumbnailProvider = CoCreateInstance(&WINDOWS_IMAGES, None, CLSCTX_INPROC_SERVER)?;
        provider.cast::<IInitializeWithStream>()?.Initialize(stream, 0)?;
        provider.GetThumbnail(size, &mut made, &mut alpha)?;
        Ok((Owned::new(made), alpha))
    }
}

fn size_of_bitmap(bitmap: HBITMAP) -> Result<(u32, u32)> {
    let mut about = BITMAP::default();
    ensure!(unsafe { GetObjectW(bitmap.into(), size_of::<BITMAP>() as i32, Some(&mut about as *mut BITMAP as *mut c_void)) } != 0, "the thumbnail from Windows has no size");
    Ok((about.bmWidth as u32, about.bmHeight.unsigned_abs()))
}

fn read_bitmap(bitmap: HBITMAP, width: u32, height: u32) -> Result<Vec<u8>> {
    let mut pixels = vec![0; width as usize * height as usize * 4];
    let lines = unsafe {
        let screen = CreateCompatibleDC(None);
        let lines = GetDIBits(screen, bitmap, 0, height, Some(pixels.as_mut_ptr() as *mut c_void), &mut top_down(width, height), DIB_RGB_COLORS);
        let _ = DeleteDC(screen);
        lines
    };
    ensure!(lines as u32 == height, "the thumbnail from Windows could not be read");
    Ok(pixels)
}

fn bgra(mut pixels: Pixels) -> Pixels {
    pixels.rgba.as_chunks_mut::<4>().0.iter_mut().for_each(|pixel| pixel.swap(0, 2));
    pixels
}

fn fitted(source: &Pixels, size: u32) -> Result<Thumbnail> {
    let fitted = fit(source, size);
    bitmap(&fitted.rgba, fitted.width, fitted.height)
}

fn image(stream: &IStream, size: u32) -> Result<Thumbnail> {
    let source = match from_windows(stream, size) {
        Ok((made, alpha)) => {
            let (width, height) = size_of_bitmap(*made)?;
            if width.max(height) >= size {
                return Ok((made, alpha));
            }
            let mut bgra = read_bitmap(*made, width, height)?;
            if alpha != WTSAT_ARGB {
                bgra.iter_mut().skip(3).step_by(4).for_each(|alpha| *alpha = 255);
            }
            Pixels { width, height, rgba: bgra }
        }
        Err(_) => {
            unsafe { stream.Seek(0, STREAM_SEEK_SET, None)? };
            bgra(decode(&read_all(stream)?)?)
        }
    };
    fitted(&source, size)
}

fn texture(path: &Path, size: u32) -> Result<Thumbnail> {
    let bytes = std::fs::read(path)?;
    if let Ok(meta) = std::fs::read(meta_path(path)) {
        let source = decode(&bytes)?;
        if let Some(strip) = strip(source.width, source.height, &meta) {
            return fitted(&bgra(source.crop(strip.first())), size);
        }
    }
    image(&unsafe { SHCreateMemStream(Some(&bytes)) }.context("the file is too large to read")?, size)
}

fn open(path: &Path) -> Result<IStream> {
    Ok(unsafe { SHCreateStreamOnFileEx(PCWSTR(wide(path).as_ptr()), (STGM_READ | STGM_SHARE_DENY_NONE).0, 0, false, None)? })
}

fn theirs(class: &str, path: &Path, size: u32) -> Result<Thumbnail> {
    let name = wide(path);
    let name = PCWSTR(name.as_ptr());
    let (mut made, mut alpha) = (HBITMAP::default(), WTSAT_UNKNOWN);
    unsafe {
        let class = CLSIDFromString(PCWSTR(wide(class).as_ptr())).with_context(|| format!("{class} is not a class"))?;
        let maker: IUnknown = CoCreateInstance(&class, None, CLSCTX_INPROC_SERVER)?;
        if let Ok(maker) = maker.cast::<IInitializeWithStream>() {
            maker.Initialize(&open(path)?, STGM_READ.0)?;
        } else if let Ok(maker) = maker.cast::<IInitializeWithItem>() {
            maker.Initialize(&SHCreateItemFromParsingName::<_, _, IShellItem>(name, None)?, STGM_READ.0)?;
        } else if let Ok(maker) = maker.cast::<IInitializeWithFile>() {
            maker.Initialize(name, STGM_READ.0)?;
        } else {
            maker.cast::<IPersistFile>()?.Load(name, STGM_READ)?;
        }
        if let Ok(maker) = maker.cast::<IThumbnailProvider>() {
            maker.GetThumbnail(size, &mut made, &mut alpha)?;
        } else {
            let maker: IExtractImage = maker.cast()?;
            let (mut place, mut priority, mut flags) = ([0; 260], 0, IEIFLAG_SCREEN | IEIFLAG_OFFLINE | IEIFLAG_ORIGSIZE);
            maker.GetLocation(&mut place, &mut priority, &SIZE { cx: size as i32, cy: size as i32 }, 32, &mut flags)?;
            made = maker.Extract()?;
        }
        Ok((Owned::new(made), alpha))
    }
}

fn for_app(path: &Path, size: u32) -> Result<Thumbnail> {
    let extension = path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    match drawer(&Place::standard()?, &extension)?.context("nothing else makes thumbnails of this type")? {
        Drawer::Ours(IMAGE_THUMBNAIL) => image(&open(path)?, size),
        Drawer::Ours(TEXTURE_THUMBNAIL) => texture(path, size),
        Drawer::Ours(_) => square(&render_outside(path, size)?, size),
        Drawer::Theirs(class) => theirs(&class, path, size),
    }
}

fn provide(size: u32, out: *mut HBITMAP, alpha: *mut WTS_ALPHATYPE, draw: impl FnOnce(u32) -> Result<Thumbnail>) -> windows::core::Result<()> {
    if out.is_null() || alpha.is_null() {
        return Err(E_POINTER.into());
    }
    let size = size.clamp(16, LARGEST);
    let (made, kind) = catch_unwind(AssertUnwindSafe(|| draw(size))).unwrap_or_else(|_| Err(anyhow!("the file could not be handled"))).map_err(failed)?;
    unsafe {
        *out = *made;
        *alpha = kind;
    }
    std::mem::forget(made);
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
        provide(size, out, alpha, |size| (self.draw)(&stream, size))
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
        provide(size, out, alpha, |size| (self.draw)(&path, size))
    }
}
