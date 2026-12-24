use crate::install::refresh_shell;
use anyhow::{Context, Result};
use std::path::Path;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Registry::{HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegOpenKeyExW};
use windows::Win32::UI::LegacyWindowsEnvironmentFeatures::{EMPTY_VOLUME_CACHE_FLAGS, IEmptyVolumeCache};
use windows::core::{GUID, HSTRING, PWSTR, w};

const CLEANER: GUID = GUID::from_u128(0x889900c3_59f3_4c2f_ae21_a409ea01e605);

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn with_cleaner<T: Send>(work: impl FnOnce(&IEmptyVolumeCache) -> windows::core::Result<T> + Send) -> Result<T> {
    let local = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is not set")?;
    let drive = HSTRING::from(Path::new(&local).ancestors().last().context("LOCALAPPDATA is empty")?);
    let run = || unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let mut key = Key(HKEY::default());
        RegOpenKeyExW(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\VolumeCaches\\Thumbnail Cache"), None, KEY_READ, &mut key.0).ok()?;
        let cleaner: IEmptyVolumeCache = CoCreateInstance(&CLEANER, None, CLSCTX_INPROC_SERVER)?;
        let (mut name, mut description, mut flags) = (PWSTR::null(), PWSTR::null(), EMPTY_VOLUME_CACHE_FLAGS::default());
        let started = cleaner.Initialize(key.0, &drive, &mut name, &mut description, &mut flags);
        CoTaskMemFree(Some(name.0 as _));
        CoTaskMemFree(Some(description.0 as _));
        started?;
        let result = work(&cleaner);
        cleaner.Deactivate()?;
        result
    };
    let result = std::thread::scope(|scope| scope.spawn(run).join());
    result.expect("cleaning thumbnails does not panic").context("Windows could not clear its thumbnails")
}

fn size_of_cache(cleaner: &IEmptyVolumeCache) -> windows::core::Result<u64> {
    let mut used = 0;
    unsafe { cleaner.GetSpaceUsed(&mut used, None)? };
    Ok(used)
}

pub fn clear_thumbnails() -> Result<()> {
    with_cleaner(|cleaner| unsafe { cleaner.Purge(size_of_cache(cleaner)?, None) })?;
    refresh_shell();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cleaner_finds_the_thumbnail_cache() {
        assert!(with_cleaner(size_of_cache).unwrap() > 0);
    }
}
