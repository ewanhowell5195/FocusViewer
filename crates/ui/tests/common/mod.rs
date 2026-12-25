#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::StationsAndDesktops::{CreateDesktopW, DESKTOP_CONTROL_FLAGS, EnumDesktopWindows, HDESK, SetThreadDesktop};
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, GetExitCodeProcess, PROCESS_INFORMATION, STARTUPINFOW, TerminateProcess, WaitForSingleObject};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
use windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY;
use windows::Win32::UI::WindowsAndMessaging::{GUITHREADINFO, GetClassNameW, GetGUIThreadInfo, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_KEYDOWN, WM_KEYUP};
use windows_core::{BOOL, PCWSTR, PWSTR};

pub const CHILD: &str = "FOCUSVIEWER_UI_CHILD";
pub const ANSWERS: &str = "FOCUSVIEWER_UI_ANSWERS";
pub const LIMIT: Duration = Duration::from_secs(30);

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn desktop_name() -> String {
    format!("FocusViewerUiTests{}", std::process::id())
}

fn desktop() -> HDESK {
    static DESKTOP: OnceLock<usize> = OnceLock::new();
    let handle = *DESKTOP.get_or_init(|| {
        let name = wide(&desktop_name());
        unsafe { CreateDesktopW(PCWSTR(name.as_ptr()), PCWSTR::null(), None, DESKTOP_CONTROL_FLAGS(0), 0x10000000, None) }.expect("the test desktop could not be made").0 as usize
    });
    HDESK(handle as _)
}

pub struct Child {
    process: HANDLE,
    pub pid: u32,
    answers: PathBuf,
}

impl Drop for Child {
    fn drop(&mut self) {
        unsafe {
            if WaitForSingleObject(self.process, 0) != WAIT_OBJECT_0 {
                let _ = TerminateProcess(self.process, 1);
            }
            let _ = CloseHandle(self.process);
        }
        let _ = std::fs::remove_file(&self.answers);
        let _ = std::fs::remove_file(self.answers.with_extension("error"));
    }
}

impl Child {
    pub fn check(&self) {
        let mut code = 0;
        let _ = unsafe { GetExitCodeProcess(self.process, &mut code) };
        let error = std::fs::read_to_string(self.answers.with_extension("error")).unwrap_or_default();
        assert!(code == 259, "the test window's process ended early with {code:#x} {error}");
    }

    pub fn finish(self) -> Option<String> {
        let waited = unsafe { WaitForSingleObject(self.process, LIMIT.as_millis() as u32) };
        assert_eq!(waited, WAIT_OBJECT_0, "the window did not close");
        let mut code = 0;
        unsafe { GetExitCodeProcess(self.process, &mut code) }.unwrap();
        let error = std::fs::read_to_string(self.answers.with_extension("error")).unwrap_or_default();
        assert_eq!(code, 0, "the test window's process failed {error}");
        std::fs::read_to_string(&self.answers).ok()
    }
}

pub fn launch(test: &str) -> Child {
    unsafe { SetThreadDesktop(desktop()) }.expect("the test could not move to its own desktop");
    let answers = std::env::temp_dir().join(format!("focusviewer-ui-{test}-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&answers);
    let _ = std::fs::remove_file(answers.with_extension("error"));

    let program = std::env::current_exe().unwrap();
    let mut command = wide(&format!("\"{}\" {test} --exact --nocapture --test-threads=1", program.display()));
    let mut environment: Vec<u16> = Vec::new();
    for (key, value) in std::env::vars_os().filter(|(key, _)| key != CHILD && key != ANSWERS) {
        environment.extend(format!("{}={}", key.to_string_lossy(), value.to_string_lossy()).encode_utf16().chain([0]));
    }
    environment.extend(format!("{CHILD}={test}").encode_utf16().chain([0]));
    environment.extend(format!("{ANSWERS}={}", answers.display()).encode_utf16().chain([0, 0]));
    let mut desktop_name = wide(&desktop_name());
    let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, lpDesktop: PWSTR(desktop_name.as_mut_ptr()), ..Default::default() };
    let mut info = PROCESS_INFORMATION::default();
    unsafe { CreateProcessW(PCWSTR::null(), Some(PWSTR(command.as_mut_ptr())), None, None, false, CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW, Some(environment.as_ptr() as _), PCWSTR::null(), &startup, &mut info) }.unwrap();
    let _ = unsafe { CloseHandle(info.hThread) };
    Child { process: info.hProcess, pid: info.dwProcessId, answers }
}

pub fn automation() -> IUIAutomation {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap()
    }
}

pub fn press(window: HWND, key: VIRTUAL_KEY) {
    let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    let start = Instant::now();
    while info.hwndFocus.is_invalid() || info.hwndFocus == window {
        assert!(start.elapsed() < LIMIT, "nothing in the window took the keyboard");
        std::thread::sleep(Duration::from_millis(5));
        unsafe { GetGUIThreadInfo(GetWindowThreadProcessId(window, None), &mut info) }.unwrap();
    }
    unsafe {
        PostMessageW(Some(info.hwndFocus), WM_KEYDOWN, WPARAM(key.0 as usize), LPARAM(1)).unwrap();
        PostMessageW(Some(info.hwndFocus), WM_KEYUP, WPARAM(key.0 as usize), LPARAM(0xc000_0001_u32 as isize)).unwrap();
    }
}

pub fn find_windows(pid: u32, class: &str) -> Vec<HWND> {
    struct Search<'a> {
        pid: u32,
        class: &'a str,
        found: Vec<HWND>,
    }
    unsafe extern "system" fn visit(window: HWND, data: LPARAM) -> BOOL {
        let search = unsafe { &mut *(data.0 as *mut Search) };
        let mut owner = 0;
        unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
        let mut class = [0u16; 64];
        let length = unsafe { GetClassNameW(window, &mut class) } as usize;
        if owner == search.pid && String::from_utf16_lossy(&class[..length]) == search.class && unsafe { IsWindowVisible(window) }.as_bool() {
            search.found.push(window);
        }
        true.into()
    }
    let mut search = Search { pid, class, found: Vec::new() };
    let _ = unsafe { EnumDesktopWindows(Some(desktop()), Some(visit), LPARAM(&mut search as *mut Search as isize)) };
    search.found
}

pub fn find_window(pid: u32, class: &str) -> Option<HWND> {
    find_windows(pid, class).into_iter().next()
}
