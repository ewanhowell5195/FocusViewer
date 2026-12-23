use std::path::Path;
use std::sync::OnceLock;
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_core::{Error, HRESULT, HSTRING, s};

include!(concat!(env!("OUT_DIR"), "/files.rs"));

pub fn is_beside(folder: &Path) -> bool {
    FILES.iter().all(|file| folder.join(file).is_file())
}

pub fn ready() -> bool {
    static READY: OnceLock<bool> = OnceLock::new();
    *READY.get_or_init(|| std::env::current_exe().ok().and_then(|program| program.parent().map(is_beside)).unwrap_or(false))
}

pub fn load() -> windows_core::Result<()> {
    let program = std::env::current_exe().map_err(|error| Error::new(E_FAIL, error.to_string()))?;
    let library = program.with_file_name("Microsoft.WindowsAppRuntime.dll");
    let explain = |error: Error| Error::new(error.code(), format!("{} could not be loaded: {}", library.display(), error.message()));
    unsafe {
        let module = LoadLibraryW(&HSTRING::from(library.as_os_str())).map_err(explain)?;
        let ensure = GetProcAddress(module, s!("WindowsAppRuntime_EnsureIsLoaded")).ok_or_else(|| explain(Error::from_thread()))?;
        let ensure: unsafe extern "system" fn() -> HRESULT = std::mem::transmute(ensure);
        ensure().ok().map_err(explain)
    }
}

#[cfg(feature = "bundle")]
pub fn unpack(folder: &Path) -> std::io::Result<()> {
    let bundle: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/runtime.zip"));
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bundle)).map_err(std::io::Error::other)?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(std::io::Error::other)?;
        let to = folder.join(entry.name().map_err(std::io::Error::other)?.replace('/', "\\"));
        std::fs::create_dir_all(to.parent().unwrap_or(folder))?;
        std::io::copy(&mut entry, &mut std::fs::File::create(&to)?)?;
    }
    Ok(())
}
