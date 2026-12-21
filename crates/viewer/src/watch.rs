use crate::system;
use anyhow::Result;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::SystemTime;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM};
use windows::Win32::Storage::FileSystem::{FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::PCWSTR;

const SETTLE: u32 = 150;

type Stamp = Option<(SystemTime, u64)>;

fn stamps(files: &[PathBuf]) -> Vec<Stamp> {
    files.iter().map(|file| std::fs::metadata(file).ok().and_then(|meta| Some((meta.modified().ok()?, meta.len())))).collect()
}

fn close(changes: &[HANDLE]) {
    for handle in changes {
        let _ = unsafe { FindCloseChangeNotification(*handle) };
    }
}

pub struct Watch {
    pub files: Vec<PathBuf>,
    stop: HANDLE,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    pub fn start(files: Vec<PathBuf>, window: HWND, message: u32) -> Result<Self> {
        let mut folders: Vec<&Path> = files.iter().filter_map(|file| file.parent()).collect();
        folders.sort();
        folders.dedup();
        let mut changes = Vec::new();
        for folder in folders {
            let wide = system::wide(folder);
            match unsafe { FindFirstChangeNotificationW(PCWSTR(wide.as_ptr()), false, FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE) } {
                Ok(handle) => changes.push(handle),
                Err(error) => {
                    close(&changes);
                    return Err(error.into());
                }
            }
        }
        let stop = match unsafe { CreateEventW(None, true, false, None) } {
            Ok(stop) => stop,
            Err(error) => {
                close(&changes);
                return Err(error.into());
            }
        };
        let raw: Vec<usize> = [stop].iter().chain(&changes).map(|handle| handle.0 as usize).collect();
        let watched = files.clone();
        let mut known = stamps(&watched);
        let window = window.0 as usize;
        let thread = std::thread::spawn(move || {
            let handles: Vec<HANDLE> = raw.into_iter().map(|handle| HANDLE(handle as *mut c_void)).collect();
            'watching: loop {
                let index = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) }.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
                if index == 0 || index >= handles.len() {
                    break;
                }
                let _ = unsafe { FindNextChangeNotification(handles[index]) };
                let mut seen = stamps(&watched);
                if seen == known {
                    continue;
                }
                loop {
                    if unsafe { WaitForSingleObject(handles[0], SETTLE) } == WAIT_OBJECT_0 {
                        break 'watching;
                    }
                    let now = stamps(&watched);
                    if now == seen {
                        break;
                    }
                    seen = now;
                }
                known = seen;
                let _ = unsafe { PostMessageW(Some(HWND(window as *mut c_void)), message, WPARAM(0), LPARAM(0)) };
            }
            close(&handles[1..]);
        });
        Ok(Self { files, stop, thread: Some(thread) })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = unsafe { SetEvent(self.stop) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = unsafe { CloseHandle(self.stop) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::tests::Folder;
    use std::time::{Duration, Instant};
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;

    const PING: u32 = WM_APP + 7;

    struct Listener(HWND);

    impl Listener {
        fn new() -> Self {
            Self(unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), None, WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None) }.unwrap())
        }

        fn heard(&self, within: Duration) -> bool {
            let deadline = Instant::now() + within;
            let mut message = MSG::default();
            while Instant::now() < deadline {
                if unsafe { PeekMessageW(&mut message, Some(self.0), PING, PING, PM_REMOVE) }.as_bool() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            false
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }

    const SOON: Duration = Duration::from_secs(10);
    const QUIET: Duration = Duration::from_millis(700);

    #[test]
    fn a_change_to_a_watched_file_is_told_once_it_settles() {
        let folder = Folder::new("watch-change");
        let file = folder.write("model.glb", "one");
        let listener = Listener::new();
        let watch = Watch::start(vec![file.clone()], listener.0, PING).unwrap();
        assert_eq!(watch.files, std::slice::from_ref(&file));
        std::fs::write(&file, "two two").unwrap();
        assert!(listener.heard(SOON));
        assert!(!listener.heard(QUIET));
        std::fs::write(&file, "three three three").unwrap();
        assert!(listener.heard(SOON));
    }

    #[test]
    fn other_files_in_the_folder_are_ignored() {
        let folder = Folder::new("watch-other");
        let file = folder.write("model.glb", "one");
        let listener = Listener::new();
        let _watch = Watch::start(vec![file], listener.0, PING).unwrap();
        folder.write("other.glb", "other");
        folder.write("model.glb.tmp", "temporary");
        assert!(!listener.heard(QUIET));
    }

    #[test]
    fn files_in_several_folders_are_watched() {
        let folder = Folder::new("watch-folders");
        let model = folder.write("model/model.obj", "model");
        let texture = folder.write("textures/skin.png", "skin");
        let listener = Listener::new();
        let _watch = Watch::start(vec![model.clone(), texture.clone()], listener.0, PING).unwrap();
        std::fs::write(&texture, "a new skin").unwrap();
        assert!(listener.heard(SOON));
        std::fs::write(&model, "a new model").unwrap();
        assert!(listener.heard(SOON));
    }

    #[test]
    fn replacing_deleting_and_restoring_are_changes() {
        let folder = Folder::new("watch-replace");
        let file = folder.write("model.glb", "one");
        let listener = Listener::new();
        let _watch = Watch::start(vec![file.clone()], listener.0, PING).unwrap();
        let saved = folder.write("model.glb.new", "saved elsewhere first");
        assert!(!listener.heard(QUIET));
        std::fs::rename(&saved, &file).unwrap();
        assert!(listener.heard(SOON));
        std::fs::remove_file(&file).unwrap();
        assert!(listener.heard(SOON));
        std::fs::write(&file, "back again").unwrap();
        assert!(listener.heard(SOON));
    }

    #[test]
    fn dropping_the_watch_stops_it() {
        let folder = Folder::new("watch-drop");
        let file = folder.write("model.glb", "one");
        let listener = Listener::new();
        let watch = Watch::start(vec![file.clone()], listener.0, PING).unwrap();
        let started = Instant::now();
        drop(watch);
        assert!(started.elapsed() < Duration::from_secs(2));
        std::fs::write(&file, "changed after").unwrap();
        assert!(!listener.heard(QUIET));
    }

    #[test]
    fn a_missing_folder_cannot_be_watched() {
        let listener = Listener::new();
        let missing = std::env::temp_dir().join(format!("focusviewer-test-missing-{}", std::process::id())).join("model.glb");
        assert!(Watch::start(vec![missing], listener.0, PING).is_err());
    }
}
