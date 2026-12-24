use crate::claim::Attempts;
use crate::handlers::PROGRAM;
use crate::install::{Place, hold_current, refresh_shell};
use crate::system::wide;
use anyhow::{Context, Result, ensure};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME, REG_OPTION_NON_VOLATILE, RegCloseKey, RegCreateKeyExW, RegNotifyChangeKeyValue};
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, CreateEventW, CreateProcessW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, PROCESS_INFORMATION, ResetEvent, STARTUPINFOW, SetEvent, WaitForMultipleObjects, WaitForSingleObject};
use windows::core::{PCWSTR, PWSTR};

pub const WATCH: &str = "--watch";
const STOP: &str = "Local\\FocusViewer.Watcher.Stop";
const SETTLE: Duration = Duration::from_millis(500);
const STOPPING: Duration = Duration::from_secs(5);

struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

impl Event {
    fn is_set_within(&self, time: Duration) -> bool {
        unsafe { WaitForSingleObject(self.0, time.as_millis() as u32) == WAIT_OBJECT_0 }
    }
}

struct Watched {
    key: HKEY,
    changed: Event,
}

impl Drop for Watched {
    fn drop(&mut self) {
        let _ = unsafe { RegCloseKey(self.key) };
    }
}

impl Watched {
    fn new(path: &str) -> Result<Self> {
        let name = wide(path);
        let mut key = HKEY::default();
        unsafe { RegCreateKeyExW(HKEY_CURRENT_USER, PCWSTR(name.as_ptr()), None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_NOTIFY, None, &mut key, None) }.ok().with_context(|| format!("the registry key {path} could not be watched"))?;
        let watched = Self { key, changed: Event(unsafe { CreateEventW(None, true, false, PCWSTR::null())? }) };
        watched.arm()?;
        Ok(watched)
    }

    fn arm(&self) -> Result<()> {
        unsafe {
            ResetEvent(self.changed.0)?;
            RegNotifyChangeKeyValue(self.key, true, REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET, Some(self.changed.0), true).ok()?;
        }
        Ok(())
    }
}

fn watch(place: &Place, stop: &str) -> Result<()> {
    let name = wide(stop);
    let stop = Event(unsafe { CreateEventW(None, true, false, PCWSTR(name.as_ptr()))? });
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return Ok(());
    }
    let watched = place.watched_keys().iter().map(|key| Watched::new(key)).collect::<Result<Vec<_>>>()?;
    let handles: Vec<HANDLE> = std::iter::once(stop.0).chain(watched.iter().map(|watched| watched.changed.0)).collect();
    let mut attempts = Attempts::default();
    while let Some(changed) = hold_current(place, &mut attempts)? {
        if changed > 0 {
            refresh_shell();
        }
        unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if stop.is_set_within(SETTLE) {
            break;
        }
        for watched in watched.iter().filter(|watched| watched.changed.is_set_within(Duration::ZERO)) {
            watched.arm()?;
        }
    }
    Ok(())
}

fn running(stop: &str) -> Option<Event> {
    let name = wide(stop);
    unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(name.as_ptr())) }.ok().map(Event)
}

fn end(stop: &str) -> Result<()> {
    let started = Instant::now();
    while let Some(event) = running(stop) {
        unsafe { SetEvent(event.0)? };
        drop(event);
        ensure!(started.elapsed() < STOPPING, "the FocusViewer that keeps your thumbnails could not be stopped");
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

pub fn run() -> Result<()> {
    watch(&Place::standard()?, STOP)
}

pub fn stop() -> Result<()> {
    end(STOP)
}

pub fn command(place: &Place) -> String {
    format!("\"{}\" {WATCH}", place.folder.join(PROGRAM).display())
}

// An updater waits until every copy of its output handle is closed, so the watcher must not inherit handles.
pub fn start(place: &Place) -> Result<()> {
    let mut command = wide(command(place));
    let folder = wide(place.folder.ancestors().last().context("the install folder is empty")?);
    let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut started = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(PCWSTR::null(), Some(PWSTR(command.as_mut_ptr())), None, None, false, CREATE_NO_WINDOW, None, PCWSTR(folder.as_ptr()), &startup, &mut started).context("the watcher for your thumbnails could not be started")?;
        let _ = CloseHandle(started.hThread);
        let _ = CloseHandle(started.hProcess);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::tests::{Sandbox, everything, nothing};
    use crate::install::*;

    const THIEF: &str = "{F0000000-0000-0000-0000-000000000003}";

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(20), "{what} never happened");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn name(test: &str) -> String {
        format!("Local\\FocusViewerTest.{test}.{}", std::process::id())
    }

    #[test]
    fn a_taken_type_is_taken_back() {
        let sandbox = Sandbox::new("watchback");
        let (place, stop) = (&sandbox.place, &name("back"));
        install(&sandbox.from, place, &everything()).unwrap();
        let ours = |extension: &str| read_text(&place.slot(extension, THUMBNAIL_SLOT), "").unwrap().is_some_and(|class| is_ours(&class));
        std::thread::scope(|scope| {
            let watching = scope.spawn(|| watch(place, stop));
            wait_for("the start", || running(stop).is_some());
            watch(place, stop).unwrap();

            for extension in ["png", "bmp"] {
                write_text(&place.slot(extension, THUMBNAIL_SLOT), "", THIEF).unwrap();
            }
            wait_for("taking .png and .bmp back", || ours("png") && ours("bmp"));
            remove_tree(&place.extension("png")).unwrap();
            wait_for("putting a deleted entry back", || ours("png"));

            let app = place.classes(&format!("New.App\\ShellEx\\{THUMBNAIL_SLOT}"));
            write_text(&app, "", THIEF).unwrap();
            write_text(&place.user_choice("gif"), "ProgId", "New.App").unwrap();
            wait_for("taking over from the app that now opens .gif", || read_text(&app, "").unwrap().is_some_and(|class| is_ours(&class)));

            end(stop).unwrap();
            watching.join().unwrap().unwrap();
        });
        assert!(running(stop).is_none());
        end(stop).unwrap();
        uninstall(place).unwrap();
    }

    #[test]
    fn it_ends_when_there_is_nothing_to_keep() {
        let sandbox = Sandbox::new("watchend");
        let (place, stop) = (&sandbox.place, &name("end"));
        watch(place, stop).unwrap();
        install(&sandbox.from, place, &nothing()).unwrap();
        watch(place, stop).unwrap();
        uninstall(place).unwrap();
    }

    #[test]
    fn it_gives_up_on_a_type_that_another_app_keeps_taking() {
        let sandbox = Sandbox::new("watchfight");
        let (place, stop) = (&sandbox.place, &name("fight"));
        install(&sandbox.from, place, &everything()).unwrap();
        let ours = |extension: &str| read_text(&place.slot(extension, THUMBNAIL_SLOT), "").unwrap().is_some_and(|class| is_ours(&class));
        let steal = |extension: &str| write_text(&place.slot(extension, THUMBNAIL_SLOT), "", THIEF).unwrap();
        std::thread::scope(|scope| {
            let watching = scope.spawn(|| watch(place, stop));
            wait_for("the start", || running(stop).is_some());
            for _ in 0..3 {
                steal("png");
                wait_for("taking .png back", || ours("png"));
            }
            steal("png");
            steal("bmp");
            wait_for("taking .bmp back", || ours("bmp"));
            std::thread::sleep(SETTLE * 3);
            assert!(!ours("png"), "it is still fighting over .png");
            end(stop).unwrap();
            watching.join().unwrap().unwrap();
        });
        install(&sandbox.from, place, &everything()).unwrap();
        assert!(ours("png"), "saving did not take .png back");
        uninstall(place).unwrap();
    }
}
