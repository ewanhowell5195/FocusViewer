use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile};
use windows::Win32::UI::Shell::{FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink};
use windows::core::{HSTRING, Interface};

pub fn start_menu() -> Result<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None).context("the Start menu folder could not be found")?;
        let folder = path.to_hstring().to_os_string().into();
        CoTaskMemFree(Some(path.0 as _));
        Ok(folder)
    }
}

fn write(shortcut: &Path, program: &Path, description: &str) -> windows::core::Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(program))?;
        link.SetDescription(&HSTRING::from(description))?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(shortcut), true)
    }
}

pub fn create(shortcut: &Path, program: &Path, description: &str) -> Result<()> {
    let written = std::thread::scope(|scope| scope.spawn(|| write(shortcut, program, description)).join());
    written.expect("writing a shortcut does not panic").with_context(|| format!("{} could not be written", shortcut.display()))
}

pub fn remove(shortcut: &Path) -> Result<()> {
    if shortcut.is_file() {
        std::fs::remove_file(shortcut).with_context(|| format!("{} could not be removed", shortcut.display()))?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn target(shortcut: &Path) -> PathBuf {
    use windows::Win32::System::Com::STGM_READ;
    let read = || unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.cast::<IPersistFile>()?.Load(&HSTRING::from(shortcut), STGM_READ)?;
        let mut path = [0u16; 1024];
        link.GetPath(&mut path, std::ptr::null_mut(), 0)?;
        windows::core::Result::Ok(String::from_utf16_lossy(&path).trim_end_matches(char::from(0)).into())
    };
    std::thread::scope(|scope| scope.spawn(read).join()).unwrap().unwrap()
}
