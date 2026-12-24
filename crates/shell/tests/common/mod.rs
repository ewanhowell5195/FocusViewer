#![allow(dead_code)]

use anyhow::{Context, Result, ensure};
use std::cell::Cell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};
use viewer::handlers::{FILE_PREVIEW, FILE_THUMBNAIL, LIBRARY, PROGRAM, class_id};
use viewer::system::wide;
use windows::Win32::Foundation::{CloseHandle, E_FAIL, E_NOTIMPL, HMODULE, HWND, LPARAM, LRESULT, S_FALSE, S_OK, STG_E_ACCESSDENIED, WPARAM};
use windows::Win32::Graphics::Gdi::{DIBSECTION, DeleteObject, GetObjectW, HBITMAP};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, IClassFactory, ISequentialStream_Impl, IStream, IStream_Impl, LOCKTYPE, STATFLAG, STATSTG, STGC, STREAM_SEEK, STREAM_SEEK_CUR, STREAM_SEEK_SET};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithFile, IInitializeWithStream};
use windows::Win32::UI::Shell::{IThumbnailProvider, SHCreateMemStream, SHCreateStreamOnFileEx, WTS_ALPHATYPE};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{GUID, HRESULT, IUnknown, Interface, PCWSTR, Ref, implement, s, w};

pub type GetClass = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
pub type CanUnload = unsafe extern "system" fn() -> HRESULT;

pub const BUILD: u64 = 7;

pub const FIXTURES: [&str; 26] = [
    "cutout.glb",
    "moving.glb",
    "pillar.glb",
    "still.glb",
    "missing_texture.gltf",
    "moving.fbx",
    "tex.obj",
    "tex.mtl",
    "moving.stl",
    "tetra.stl",
    "moving.ply",
    "skin.dae",
    "still.3mf",
    "still.3ds",
    "cube.off",
    "usd/scene.usda",
    "moving.usdc",
    "moving.usdz",
    "moving.usd",
    "house.vox",
    "box.bbmodel",
    "pack/assets/minecraft/blockstates/lamp.json",
    "pack/assets/minecraft/items/lamp.json",
    "pack/assets/minecraft/models/block/lamp.json",
    "pack/assets/minecraft/optifine/cem/creeper.jem",
    "pack/assets/minecraft/optifine/cem/head.jpm",
];

pub fn linked(name: &str) -> bool {
    let extension = Path::new(name).extension().unwrap().to_string_lossy().to_ascii_lowercase();
    focusviewer::formats::FORMATS.iter().find(|format| format.extension == extension).expect("not a model extension").needs_folder
}

pub fn models() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("core").join("tests").join("models").canonicalize().expect("the model fixtures are missing")
}

pub fn model(name: &str) -> PathBuf {
    models().join(name)
}

pub fn scratch(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("shell");
    std::fs::create_dir_all(&folder).expect("the scratch folder could not be made");
    folder.join(name)
}

fn output_folder() -> PathBuf {
    let test = std::env::current_exe().expect("no test path");
    test.parent().and_then(Path::parent).expect("the test is not in a deps folder").to_path_buf()
}

fn built() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let folder = output_folder();
        let profile = match folder.file_name().unwrap().to_str().unwrap() {
            "debug" => "dev",
            other => other,
        }
        .to_string();
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("Cargo.toml");
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let status = std::process::Command::new(cargo)
            .args(["build", "--quiet", "--profile", &profile, "-p", "focusviewer-shell", "-p", "focusviewer-app", "--manifest-path"])
            .arg(workspace)
            .arg("--target-dir")
            .arg(folder.parent().unwrap())
            .env_remove("CARGO_TARGET_DIR")
            .status()
            .expect("cargo could not be run");
        assert!(status.success(), "building the shell library and the viewer failed");
        folder
    })
}

fn library_path() -> PathBuf {
    let path = built().join(LIBRARY);
    assert!(path.exists(), "{} is missing", path.display());
    path
}

pub fn program_path() -> PathBuf {
    let path = built().join(PROGRAM);
    assert!(path.exists(), "{} is missing", path.display());
    path
}

fn com() {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
}

pub fn library() -> HMODULE {
    static LOADED: OnceLock<usize> = OnceLock::new();
    let raw = *LOADED.get_or_init(|| {
        let name = wide(library_path());
        unsafe { LoadLibraryW(PCWSTR(name.as_ptr())) }.expect("the shell library could not be loaded").0 as usize
    });
    HMODULE(raw as *mut c_void)
}

pub fn get_class() -> GetClass {
    unsafe { std::mem::transmute(GetProcAddress(library(), s!("DllGetClassObject")).expect("no DllGetClassObject")) }
}

pub fn can_unload() -> CanUnload {
    unsafe { std::mem::transmute(GetProcAddress(library(), s!("DllCanUnloadNow")).expect("no DllCanUnloadNow")) }
}

pub fn factory(handler: u64) -> Result<IClassFactory> {
    let class = class_id(handler, BUILD);
    let mut raw = std::ptr::null_mut();
    unsafe {
        get_class()(&class, &IClassFactory::IID, &mut raw).ok()?;
        Ok(IClassFactory::from_raw(raw))
    }
}

pub fn create(handler: u64) -> Result<IUnknown> {
    Ok(unsafe { factory(handler)?.CreateInstance(None) }?)
}

pub fn stream_of(path: &Path) -> Result<IStream> {
    let name = wide(path);
    Ok(unsafe { SHCreateStreamOnFileEx(PCWSTR(name.as_ptr()), 0, 0, false, None) }?)
}

pub fn memory_stream(bytes: &[u8]) -> IStream {
    unsafe { SHCreateMemStream(Some(bytes)) }.expect("no memory stream")
}

pub fn with_stream(handler: u64, stream: &IStream) -> Result<IUnknown> {
    let object = create(handler)?;
    unsafe { object.cast::<IInitializeWithStream>()?.Initialize(stream, 0)? };
    Ok(object)
}

pub fn with_file(handler: u64, path: &Path) -> Result<IUnknown> {
    let object = create(handler)?;
    let name = wide(path);
    unsafe { object.cast::<IInitializeWithFile>()?.Initialize(PCWSTR(name.as_ptr()), 0)? };
    Ok(object)
}

pub fn initialized(handler: u64, path: &Path) -> Result<IUnknown> {
    if handler == FILE_THUMBNAIL || handler == FILE_PREVIEW { with_file(handler, path) } else { with_stream(handler, &stream_of(path)?) }
}

pub struct Thumb {
    pub size: u32,
    pub pixels: Vec<u8>,
    pub alpha: WTS_ALPHATYPE,
}

impl Thumb {
    pub fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * self.size + x) * 4) as usize;
        self.pixels[at..at + 4].try_into().unwrap()
    }
}

pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub alpha: WTS_ALPHATYPE,
}

impl Picture {
    pub fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * self.width + x) * 4) as usize;
        self.pixels[at..at + 4].try_into().unwrap()
    }
}

pub fn thumbnail(object: &IUnknown, size: u32) -> Result<Thumb> {
    let Picture { width, height, pixels, alpha } = picture(object, size)?;
    ensure!(width == height, "the bitmap is not square: {width}x{height}");
    Ok(Thumb { size: width, pixels, alpha })
}

pub fn picture(object: &IUnknown, size: u32) -> Result<Picture> {
    let provider: IThumbnailProvider = object.cast()?;
    let (mut bitmap, mut alpha) = (HBITMAP::default(), WTS_ALPHATYPE::default());
    unsafe { provider.GetThumbnail(size, &mut bitmap, &mut alpha)? };
    ensure!(!bitmap.is_invalid(), "no bitmap came back");
    let mut info = DIBSECTION::default();
    let read = unsafe { GetObjectW(bitmap.into(), size_of::<DIBSECTION>() as i32, Some(&mut info as *mut DIBSECTION as *mut c_void)) };
    let result = (|| {
        ensure!(read as usize == size_of::<DIBSECTION>(), "the bitmap is not a DIB section");
        let header = info.dsBmih;
        ensure!(header.biWidth > 0 && header.biHeight != 0, "the bitmap is empty: {}x{}", header.biWidth, header.biHeight);
        ensure!(info.dsBm.bmBitsPixel == 32, "the bitmap has {} bits a pixel", info.dsBm.bmBitsPixel);
        let (width, height) = (header.biWidth as u32, header.biHeight.unsigned_abs());
        let pixels = unsafe { std::slice::from_raw_parts(info.dsBm.bmBits as *const u8, (width * height * 4) as usize) }.to_vec();
        Ok(Picture { width, height, pixels, alpha })
    })();
    unsafe {
        let _ = DeleteObject(bitmap.into());
    }
    result
}

pub fn check_drawn(thumb: &Thumb, name: &str) {
    let size = thumb.size;
    assert_eq!(thumb.alpha, windows::Win32::UI::Shell::WTSAT_ARGB, "{name}: alpha type");
    for (x, y) in [(0, 0), (size - 1, 0), (0, size - 1), (size - 1, size - 1)] {
        assert_eq!(thumb.at(x, y)[3], 0, "{name}: corner {x},{y} is not transparent");
    }
    for pixel in thumb.pixels.as_chunks::<4>().0 {
        assert!(pixel[3] > 0 || pixel[..3] == [0, 0, 0], "{name}: a clear pixel has colour: {pixel:?}");
    }
    let (low, high) = (size / 4, size * 3 / 4);
    let covered = (low..high).flat_map(|y| (low..high).map(move |x| (x, y))).filter(|&(x, y)| thumb.at(x, y)[3] > 0).count();
    let area = ((high - low) * (high - low)) as usize;
    assert!(covered * 10 >= area, "{name}: only {covered} of {area} middle pixels are drawn");
}

pub fn within<T: Send + 'static>(limit: Duration, what: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
    library();
    let (sender, receiver) = channel();
    let thread = std::thread::spawn(move || {
        com();
        let _ = sender.send(work());
    });
    match receiver.recv_timeout(limit) {
        Ok(value) => value,
        Err(_) => {
            if thread.is_finished()
                && let Err(panic) = thread.join()
            {
                std::panic::resume_unwind(panic);
            }
            panic!("{what} did not finish within {limit:?}")
        }
    }
}

pub fn timed<T>(limit: Duration, what: &str, work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let value = work();
    let took = start.elapsed();
    assert!(took <= limit, "{what} took {took:?}, more than {limit:?}");
    value
}

unsafe extern "system" fn host_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

pub fn host_window(width: i32, height: i32) -> HWND {
    unsafe {
        RegisterClassExW(&WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(host_proc), lpszClassName: w!("FocusViewerTestHost"), ..Default::default() });
        CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("FocusViewerTestHost"), w!("test host"), WS_POPUP | WS_CLIPCHILDREN, -32000, -32000, width, height, None, None, None, None).expect("the host window could not be made")
    }
}

pub fn pump(time: Duration) {
    let end = Instant::now() + time;
    loop {
        pump_once();
        if Instant::now() >= end {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn pump_once() {
    let mut message = MSG::default();
    while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

pub fn pump_until(limit: Duration, what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + limit;
    while !done() {
        assert!(Instant::now() < end, "{what} did not happen within {limit:?}");
        pump(Duration::from_millis(10));
    }
}

pub fn views(host: HWND) -> Vec<HWND> {
    let mut found = Vec::new();
    let mut after = None;
    while let Ok(view) = unsafe { FindWindowExW(Some(host), after, w!("FocusViewerView"), None) } {
        found.push(view);
        after = Some(view);
    }
    found
}

pub fn children_named(name: &str) -> Vec<u32> {
    let me = std::process::id();
    let mut found = Vec::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).expect("no process snapshot");
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let length = entry.szExeFile.iter().position(|&unit| unit == 0).unwrap_or(entry.szExeFile.len());
            if entry.th32ParentProcessID == me && String::from_utf16_lossy(&entry.szExeFile[..length]).eq_ignore_ascii_case(name) {
                found.push(entry.th32ProcessID);
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    found
}

#[implement(IStream)]
pub struct FakeStream {
    pub bytes: Vec<u8>,
    pub claimed: u64,
    pub chunk: usize,
    pub stat_fails: bool,
    pub read_fails: bool,
    pub at: Cell<usize>,
}

impl FakeStream {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { claimed: bytes.len() as u64, bytes, chunk: usize::MAX, stat_fails: false, read_fails: false, at: Cell::new(0) }
    }

    pub fn into_stream(self) -> IStream {
        self.into()
    }
}

impl ISequentialStream_Impl for FakeStream_Impl {
    fn Read(&self, into: *mut c_void, wanted: u32, read: *mut u32) -> HRESULT {
        if self.read_fails {
            return E_FAIL;
        }
        let at = self.at.get().min(self.bytes.len());
        let count = (wanted as usize).min(self.chunk).min(self.bytes.len() - at);
        unsafe {
            std::ptr::copy_nonoverlapping(self.bytes[at..].as_ptr(), into as *mut u8, count);
            if !read.is_null() {
                *read = count as u32;
            }
        }
        self.at.set(at + count);
        if count < wanted as usize { S_FALSE } else { S_OK }
    }

    fn Write(&self, _from: *const c_void, _count: u32, _written: *mut u32) -> HRESULT {
        STG_E_ACCESSDENIED
    }
}

impl IStream_Impl for FakeStream_Impl {
    fn Seek(&self, distance: i64, origin: STREAM_SEEK, position: *mut u64) -> windows::core::Result<()> {
        let base = match origin {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => self.at.get() as i64,
            _ => self.bytes.len() as i64,
        };
        let target = (base + distance).max(0) as usize;
        self.at.set(target);
        if !position.is_null() {
            unsafe { *position = target as u64 };
        }
        Ok(())
    }

    fn SetSize(&self, _size: u64) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn CopyTo(&self, _to: Ref<IStream>, _count: u64, _read: *mut u64, _written: *mut u64) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Commit(&self, _flags: &STGC) -> windows::core::Result<()> {
        Ok(())
    }

    fn Revert(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn LockRegion(&self, _offset: u64, _count: u64, _kind: &LOCKTYPE) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn UnlockRegion(&self, _offset: u64, _count: u64, _kind: u32) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Stat(&self, about: *mut STATSTG, _flags: &STATFLAG) -> windows::core::Result<()> {
        if self.stat_fails {
            return Err(E_FAIL.into());
        }
        unsafe { *about = STATSTG { cbSize: self.claimed, ..Default::default() } };
        Ok(())
    }

    fn Clone(&self) -> windows::core::Result<IStream> {
        Err(E_NOTIMPL.into())
    }
}

pub fn read_model(name: &str) -> Vec<u8> {
    std::fs::read(model(name)).with_context(|| name.to_string()).unwrap()
}
