mod common;

use common::{ANSWERS, CHILD, Child, LIMIT, automation, find_window, launch, press};
use std::ffi::c_void;
use std::time::{Duration, Instant};
use ui::changes::{self, Available, IGNORE_TEXT, REMIND_TEXT, UPDATE_TEXT, Version, unknown_changes_text, version_title};
use ui::menu::{self, Entry, Mark};
use ui::message::{Message, ask};
use ui::setup::{available_text, available_title};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, GetFocus, IsWindowEnabled, SetFocus, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_RIGHT};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::w;

const MENU: &str = "Microsoft.UI.Content.PopupWindowSiteBridge";
const MESSAGE: &str = "WinUIDesktopWin32WindowClass";
const OWNER: &str = "FocusViewerTestOwner";

unsafe extern "system" fn proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

struct Shown {
    child: Child,
    window: HWND,
    automation: IUIAutomation,
}

fn show(test: &str, class: &str, work: fn(*mut c_void) -> String) -> Option<Shown> {
    if std::env::var(CHILD).as_deref() == Ok(test) {
        let owner = unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let module = GetModuleHandleW(None).unwrap();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: module.into(), lpszClassName: w!("FocusViewerTestOwner"), ..Default::default() });
            let owner = CreateWindowExW(WINDOW_EX_STYLE(0), w!("FocusViewerTestOwner"), w!("Owner"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 100, 100, 800, 600, None, None, Some(module.into()), None).unwrap();
            let _ = SetFocus(Some(owner));
            owner
        };
        let answer = work(owner.0);
        let after = unsafe { format!("enabled {} active {} focused {}", IsWindowEnabled(owner).as_bool(), GetActiveWindow() == owner, GetFocus() == owner) };
        ui::island::forget(owner.0);
        std::fs::write(std::env::var(ANSWERS).unwrap(), format!("{answer}, {after}")).unwrap();
        return None;
    }
    let child = launch(test);
    let automation = automation();
    let window = wait("the window", || {
        child.check();
        find_window(child.pid, class)
    });
    Some(Shown { child, window, automation })
}

fn wait<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = found() {
            return value;
        }
        assert!(start.elapsed() < LIMIT, "{what} never appeared");
        std::thread::sleep(Duration::from_millis(30));
    }
}

impl Shown {
    fn named(&self, name: &str) -> IUIAutomationElement {
        wait(name, || unsafe {
            let root = self.automation.ElementFromHandle(self.window).ok()?;
            let found = root.FindAll(TreeScope_Descendants, &self.automation.CreateTrueCondition().unwrap()).ok()?;
            (0..found.Length().ok()?).filter_map(|index| found.GetElement(index).ok()).find(|element| element.CurrentName().is_ok_and(|found| found == name))
        })
    }

    fn invoke(&self, name: &str) {
        let invoke: IUIAutomationInvokePattern = unsafe { self.named(name).GetCurrentPatternAs(UIA_InvokePatternId) }.unwrap();
        unsafe { invoke.Invoke() }.unwrap();
    }

    fn focused(&self, name: &str) {
        let element = self.named(name);
        wait("the focus", || unsafe { element.CurrentHasKeyboardFocus() }.unwrap().as_bool().then_some(()));
    }

    fn finish(self) -> String {
        self.child.finish().expect("no answer was given")
    }
}

fn given(answer: &str) -> String {
    format!("{answer}, enabled true active true focused true")
}

fn command(id: usize, label: &str, shortcut: &str, mark: Mark) -> Entry {
    Entry::Command { id, label: label.into(), shortcut: shortcut.into(), mark, enabled: true }
}

fn open_menu(owner: *mut c_void) -> String {
    let styles = vec![command(10, "Off", "", Mark::Radio(true)), command(11, "Front only", "", Mark::Radio(false))];
    let entries = [
        command(1, "Reset view", "R", Mark::Plain),
        Entry::Command { id: 2, label: "Copy".into(), shortcut: String::new(), mark: Mark::Plain, enabled: false },
        command(3, "Floor & shadow", "G", Mark::Check(true)),
        Entry::Separator,
        Entry::Submenu { toggle: Some(9), label: "Wireframe".into(), shortcut: "W".into(), entries: styles },
    ];
    menu::show(owner, (200, 150), &entries, true).unwrap().to_string()
}

#[test]
fn a_menu_gives_back_the_picked_command() {
    let Some(shown) = show("a_menu_gives_back_the_picked_command", MENU, open_menu) else { return };
    assert!(!unsafe { shown.named("Copy").CurrentIsEnabled() }.unwrap().as_bool());
    assert!(unsafe { shown.named("Reset view").CurrentIsEnabled() }.unwrap().as_bool());
    shown.invoke("Reset view");
    assert_eq!(shown.finish(), given("1"));
}

#[test]
fn a_ticked_command_can_be_picked_again() {
    let Some(shown) = show("a_ticked_command_can_be_picked_again", MENU, open_menu) else { return };
    let toggle: IUIAutomationTogglePattern = unsafe { shown.named("Floor & shadow").GetCurrentPatternAs(UIA_TogglePatternId) }.unwrap();
    assert_eq!(unsafe { toggle.CurrentToggleState() }.unwrap(), ToggleState_On);
    unsafe { toggle.Toggle() }.unwrap();
    assert_eq!(shown.finish(), given("3"));
}

#[test]
fn escape_closes_a_menu() {
    let Some(shown) = show("escape_closes_a_menu", MENU, open_menu) else { return };
    shown.named("Reset view");
    press(shown.window, VK_ESCAPE);
    assert_eq!(shown.finish(), given("0"));
}

#[test]
fn the_keyboard_reaches_into_a_submenu() {
    let Some(shown) = show("the_keyboard_reaches_into_a_submenu", MENU, open_menu) else { return };
    let wireframe = shown.named("Wireframe");
    wait("the highlighted submenu", || {
        press(shown.window, VK_DOWN);
        std::thread::sleep(Duration::from_millis(100));
        unsafe { wireframe.CurrentHasKeyboardFocus() }.unwrap().as_bool().then_some(())
    });
    press(shown.window, VK_RIGHT);
    std::thread::sleep(Duration::from_millis(500));
    press(shown.window, VK_DOWN);
    press(shown.window, VK_RETURN);
    assert_eq!(shown.finish(), given("11"));
}

fn question(owner: *mut c_void) -> String {
    let message = || Message { heading: "An update is ready".into(), text: "It keeps your settings.".into(), primary: Some("Update".into()), close: "Cancel".into(), other: None };
    ask(Some(owner), None, message).unwrap().to_string()
}

#[test]
fn a_question_blocks_its_owner_until_it_is_accepted() {
    let Some(shown) = show("a_question_blocks_its_owner_until_it_is_accepted", MESSAGE, question) else { return };
    shown.named("An update is ready");
    shown.named("It keeps your settings.");
    let owner = find_window(shown.child.pid, OWNER).unwrap();
    wait("the blocked owner", || (!unsafe { IsWindowEnabled(owner) }.as_bool()).then_some(()));
    shown.focused("Update");
    shown.invoke("Update");
    assert_eq!(shown.finish(), given("true"));
}

#[test]
fn a_question_can_be_cancelled() {
    let Some(shown) = show("a_question_can_be_cancelled", MESSAGE, question) else { return };
    shown.focused("Update");
    shown.invoke("Cancel");
    assert_eq!(shown.finish(), given("false"));
}

#[test]
fn enter_accepts_a_question() {
    let Some(shown) = show("enter_accepts_a_question", MESSAGE, question) else { return };
    shown.focused("Update");
    press(shown.window, VK_RETURN);
    assert_eq!(shown.finish(), given("true"));
}

#[test]
fn escape_cancels_a_question() {
    let Some(shown) = show("escape_cancels_a_question", MESSAGE, question) else { return };
    shown.focused("Update");
    press(shown.window, VK_ESCAPE);
    assert_eq!(shown.finish(), given("false"));
}

#[test]
fn closing_a_question_cancels_it() {
    let Some(shown) = show("closing_a_question_cancels_it", MESSAGE, question) else { return };
    shown.focused("Update");
    unsafe { PostMessageW(Some(shown.window), WM_CLOSE, WPARAM(0), LPARAM(0)) }.unwrap();
    assert_eq!(shown.finish(), given("false"));
}

#[test]
fn a_message_needs_no_owner() {
    let alone = |_| ask(None, None, || Message { heading: "FocusViewer is uninstalled".into(), text: "All gone.".into(), primary: None, close: "OK".into(), other: None }).unwrap().to_string();
    let Some(shown) = show("a_message_needs_no_owner", MESSAGE, alone) else { return };
    shown.named("FocusViewer is uninstalled");
    shown.invoke("OK");
    assert!(shown.finish().starts_with("false, enabled true"));
}

fn many_changes() -> Vec<Version> {
    let version = |number: usize| Version {
        version: format!("1.{number}.0"),
        date: format!("{number} December 2026"),
        intro: (number == 1).then(|| "The first one.".into()),
        sections: vec![("New".into(), vec![format!("Thing {number} opens `.obj` files"), "Another thing that is long enough to need a second line, so the list has to wrap its text inside the window".into()]), ("Fixed".into(), vec![format!("Bug {number}")])],
    };
    (1..=12).rev().map(version).collect()
}

fn update_question(owner: *mut c_void) -> String {
    changes::ask(Some(owner), None, "1.0.0", &Available { version: "1.12.0".into(), changes: Ok(many_changes()) }).map(|decision| format!("{decision:?}")).unwrap()
}

#[test]
fn an_update_lists_every_change_since_the_current_version() {
    let Some(shown) = show("an_update_lists_every_change_since_the_current_version", MESSAGE, update_question) else { return };
    shown.named(&available_title("1.12.0"));
    shown.named(&available_text("1.0.0", "1.12.0"));
    shown.focused(UPDATE_TEXT);
    let first = shown.named(&version_title("1.12.0"));
    let last = shown.named(&version_title("1.1.0"));
    for text in ["12 December 2026", "Thing 12 opens .obj files", "Bug 1", "The first one."] {
        shown.named(text);
    }
    assert!(!unsafe { first.CurrentIsOffscreen() }.unwrap().as_bool());
    assert!(unsafe { last.CurrentIsOffscreen() }.unwrap().as_bool(), "a long list is not meant to fit");
    let scroll: IUIAutomationScrollItemPattern = unsafe { last.GetCurrentPatternAs(UIA_ScrollItemPatternId) }.unwrap();
    unsafe { scroll.ScrollIntoView() }.unwrap();
    wait("the oldest version", || (!unsafe { last.CurrentIsOffscreen() }.unwrap().as_bool()).then_some(()));
    shown.invoke(UPDATE_TEXT);
    assert_eq!(shown.finish(), given("Update"));
}

#[test]
fn escape_puts_an_update_off_until_later() {
    let Some(shown) = show("escape_puts_an_update_off_until_later", MESSAGE, update_question) else { return };
    shown.focused(UPDATE_TEXT);
    press(shown.window, VK_ESCAPE);
    assert_eq!(shown.finish(), given("PutOff(RemindLater)"));
}

#[test]
fn an_update_can_be_put_off_until_later() {
    let Some(shown) = show("an_update_can_be_put_off_until_later", MESSAGE, update_question) else { return };
    shown.focused(UPDATE_TEXT);
    shown.invoke(REMIND_TEXT);
    assert_eq!(shown.finish(), given("PutOff(RemindLater)"));
}

#[test]
fn an_update_can_be_ignored() {
    let Some(shown) = show("an_update_can_be_ignored", MESSAGE, update_question) else { return };
    shown.focused(UPDATE_TEXT);
    shown.invoke(IGNORE_TEXT);
    assert_eq!(shown.finish(), given("PutOff(Ignore)"));
}

#[test]
fn an_update_can_be_installed_without_its_list_of_changes() {
    let unknown = |owner| changes::ask(Some(owner), None, "1.0.0", &Available { version: "1.1.0".into(), changes: Err("the server is asleep".into()) }).map(|decision| format!("{decision:?}")).unwrap();
    let Some(shown) = show("an_update_can_be_installed_without_its_list_of_changes", MESSAGE, unknown) else { return };
    shown.named(&unknown_changes_text("the server is asleep"));
    shown.invoke(UPDATE_TEXT);
    assert_eq!(shown.finish(), given("Update"));
}
