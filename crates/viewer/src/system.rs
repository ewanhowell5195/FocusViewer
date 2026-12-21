use anyhow::{Context, Result, ensure};
use focusviewer::formats::{FORMATS, is_model};
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, HWND, LPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OPENFILENAMEW};
use windows::Win32::UI::Shell::{DragFinish, DragQueryFileW, HDROP, StrCmpLogicalW};
use windows::core::{PCWSTR, PWSTR, w};

pub fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

pub(crate) fn point(lparam: LPARAM) -> (i32, i32) {
    (lparam.0 as i16 as i32, (lparam.0 >> 16) as i16 as i32)
}

pub(crate) fn sibling(path: &Path, step: isize) -> Option<PathBuf> {
    let folder = path.parent().filter(|folder| !folder.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder).ok()?.flatten().map(|entry| entry.path()).filter(|path| is_model(path)).collect();
    files.sort_by(|a, b| {
        let name = |path: &Path| wide(path.file_name().unwrap_or_default());
        let (a, b) = (name(a), name(b));
        unsafe { StrCmpLogicalW(PCWSTR(a.as_ptr()), PCWSTR(b.as_ptr())) }.cmp(&0)
    });
    let here = files.iter().position(|file| file.file_name() == path.file_name());
    let next = match here {
        Some(here) => (here as isize + step).rem_euclid(files.len() as isize) as usize,
        None => 0,
    };
    files.into_iter().nth(next).filter(|file| file.file_name() != path.file_name())
}

pub(crate) fn prefers_dark() -> bool {
    let mut light = 0u32;
    let mut size = 4u32;
    let result = unsafe { RegGetValueW(HKEY_CURRENT_USER, w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"), w!("AppsUseLightTheme"), RRF_RT_REG_DWORD, None, Some(&mut light as *mut u32 as _), Some(&mut size)) };
    result != ERROR_SUCCESS || light == 0
}

pub(crate) fn dropped(drop: HDROP) -> Option<PathBuf> {
    let length = unsafe { DragQueryFileW(drop, 0, None) } as usize;
    let mut name = vec![0u16; length + 1];
    unsafe {
        DragQueryFileW(drop, 0, Some(&mut name));
        DragFinish(drop);
    }
    (length > 0).then(|| OsString::from_wide(&name[..length]).into())
}

pub fn ask_for_model(window: HWND) -> Option<PathBuf> {
    let mut name = vec![0u16; 32768];
    let kinds: Vec<String> = FORMATS.iter().map(|format| format!("*.{}", format.extension)).collect();
    let filter = wide(format!("3D models\0{}\0All files\0*.*\0", kinds.join(";")));
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: window,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(name.as_mut_ptr()),
        nMaxFile: name.len() as u32,
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        GetOpenFileNameW(&mut dialog).as_bool().then(|| OsString::from_wide(&name[..name.iter().position(|c| *c == 0).unwrap_or(0)]).into())
    }
}

fn give(format: u32, bytes: &[u8]) -> Result<()> {
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
        let to = GlobalLock(memory) as *mut u8;
        ensure!(!to.is_null(), "the clipboard has no memory");
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len());
        let _ = GlobalUnlock(memory);
        SetClipboardData(format, Some(HANDLE(memory.0)))?;
    }
    Ok(())
}

fn fill_clipboard(window: HWND, fill: impl FnOnce() -> Result<()>) -> Result<()> {
    unsafe {
        OpenClipboard(Some(window)).context("the clipboard is in use")?;
        let given = EmptyClipboard().map_err(Into::into).and_then(|_| fill());
        let _ = CloseClipboard();
        given
    }
}

pub(crate) fn copy_text(window: HWND, text: &str) -> Result<()> {
    let bytes: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    fill_clipboard(window, || give(CF_UNICODETEXT.0 as u32, &bytes))
}

pub fn copy_image(window: HWND, bgra: &[u8], (width, height): (u32, u32)) -> Result<()> {
    let png = focusviewer::image::encode_png(bgra, width, height, false)?;
    let mut bitmap = Vec::with_capacity(40 + bgra.len());
    for value in [40, width, height, 1 | 32 << 16, 0, bgra.len() as u32, 0, 0, 0, 0] {
        bitmap.extend_from_slice(&value.to_le_bytes());
    }
    bgra.chunks_exact(width as usize * 4).rev().for_each(|row| bitmap.extend_from_slice(row));
    fill_clipboard(window, || give(unsafe { RegisterClipboardFormatW(w!("PNG")) }, &png).and_then(|_| give(CF_DIB.0 as u32, &bitmap)))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use windows::Win32::System::Memory::GMEM_ZEROINIT;
    use windows::Win32::UI::Shell::DROPFILES;
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowTextLengthW, GetWindowTextW};

    #[link(name = "user32")]
    unsafe extern "system" {
        fn CreateDesktopW(name: PCWSTR, device: PCWSTR, mode: *const std::ffi::c_void, flags: u32, access: u32, attributes: *const std::ffi::c_void) -> isize;
        fn SetThreadDesktop(desktop: isize) -> windows::core::BOOL;
    }

    pub(crate) fn isolate() {
        thread_local! {
            static ISOLATED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        if ISOLATED.replace(true) {
            return;
        }
        static DESKTOP: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
        let desktop = *DESKTOP.get_or_init(|| {
            let name = wide(format!("FocusViewerTests{}", std::process::id()));
            let desktop = unsafe { CreateDesktopW(PCWSTR(name.as_ptr()), PCWSTR::null(), std::ptr::null(), 0, 0x10000000, std::ptr::null()) };
            assert_ne!(desktop, 0, "the test desktop could not be made");
            desktop
        });
        assert!(unsafe { SetThreadDesktop(desktop) }.as_bool(), "the test could not move to its own desktop");
    }

    pub(crate) fn window_text(window: HWND) -> String {
        let mut text = vec![0u16; unsafe { GetWindowTextLengthW(window) }.max(0) as usize + 1];
        let length = unsafe { GetWindowTextW(window, &mut text) } as usize;
        String::from_utf16_lossy(&text[..length])
    }

    pub(crate) struct Folder(pub PathBuf);

    impl Folder {
        pub(crate) fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("focusviewer-test-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        pub(crate) fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub(crate) fn drop_files(paths: &[&Path]) -> HDROP {
        let names: Vec<u16> = paths.iter().flat_map(wide).chain([0]).collect();
        let header = size_of::<DROPFILES>();
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, header + names.len() * 2).unwrap();
            let to = GlobalLock(memory) as *mut u8;
            assert!(!to.is_null());
            (to as *mut DROPFILES).write_unaligned(DROPFILES { pFiles: header as u32, fWide: true.into(), ..Default::default() });
            std::ptr::copy_nonoverlapping(names.as_ptr() as *const u8, to.add(header), names.len() * 2);
            let _ = GlobalUnlock(memory);
            HDROP(memory.0)
        }
    }

    fn names(folder: &Folder, from: &str, step: isize) -> Option<String> {
        sibling(&folder.0.join(from), step).map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
    }

    #[test]
    fn sibling_steps_through_models_in_natural_order_and_wraps() {
        let folder = Folder::new("sibling-order");
        for name in ["a10.glb", "a2.glb", "a1.obj", "readme.txt", "B.stl", "notes.png"] {
            folder.write(name, name);
        }
        assert_eq!(names(&folder, "a1.obj", 1).as_deref(), Some("a2.glb"));
        assert_eq!(names(&folder, "a2.glb", 1).as_deref(), Some("a10.glb"));
        assert_eq!(names(&folder, "a10.glb", 1).as_deref(), Some("B.stl"));
        assert_eq!(names(&folder, "B.stl", 1).as_deref(), Some("a1.obj"));
        assert_eq!(names(&folder, "a1.obj", -1).as_deref(), Some("B.stl"));
        assert_eq!(names(&folder, "a10.glb", -1).as_deref(), Some("a2.glb"));
        assert_eq!(names(&folder, "a1.obj", 4).as_deref(), None);
        assert_eq!(names(&folder, "a1.obj", 6).as_deref(), Some("a10.glb"));
        assert_eq!(names(&folder, "readme.txt", 1).as_deref(), Some("a1.obj"));
    }

    #[test]
    fn sibling_has_nowhere_to_go_alone_or_in_a_missing_folder() {
        let folder = Folder::new("sibling-alone");
        folder.write("only.glb", "only");
        folder.write("other.txt", "other");
        assert_eq!(names(&folder, "only.glb", 1), None);
        assert_eq!(names(&folder, "only.glb", -1), None);
        assert_eq!(sibling(&folder.0.join("missing").join("model.glb"), 1), None);
    }

    #[test]
    fn dropped_reads_the_first_file_of_a_drop() {
        let first = Path::new("C:/models/first model.glb");
        let second = Path::new("C:/models/second.glb");
        assert_eq!(dropped(drop_files(&[first, second])), Some(first.to_path_buf()));
        assert_eq!(dropped(drop_files(&[])), None);
    }

    #[test]
    fn wide_text_ends_with_one_nul() {
        assert_eq!(wide("ab"), [97, 98, 0]);
        assert_eq!(wide(""), [0]);
    }
}
