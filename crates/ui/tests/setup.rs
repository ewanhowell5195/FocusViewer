mod common;

use common::{ANSWERS, CHILD, Child, LIMIT, automation, find_window, launch, press};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use ui::setup::*;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetWindowRgnBox, NULLREGION};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, PostMessageW, WM_CLOSE};

const DONE_TITLE: &str = "Setup finished";
const DONE_TEXT: &str = "Everything is in place.";

fn done(title: &str, text: &str) -> Outcome {
    Ok(Done { title: title.into(), text: text.into() })
}
const VERSION: &str = "1.2.3";
const INSTALLED: &str = "installed the update";

type Latest = Result<Option<&'static str>, &'static str>;

struct Fake {
    latest: Latest,
    answers: PathBuf,
}

impl Updates for Fake {
    fn latest(&mut self) -> Result<Option<String>, String> {
        self.latest.map(|found| found.map(String::from)).map_err(String::from)
    }

    fn install(&mut self) -> Result<(), String> {
        std::fs::write(&self.answers, INSTALLED).unwrap();
        Ok(())
    }
}

const ROWS: [(&str, &str); 4] = [("glb", "glTF model, binary"), ("obj", "Wavefront OBJ model"), ("json", "Minecraft Java model, blockstate or item definition, or Bedrock geometry"), ("jpm", "OptiFine entity part")];

fn extensions() -> Vec<&'static str> {
    ROWS.iter().map(|(extension, _)| *extension).collect()
}

fn form(thumbnails: &[&str], opening: &[&str]) -> Form {
    Form {
        rows: ROWS.iter().map(|(extension, description)| Row { extension, description, thumbnails: thumbnails.contains(extension), opening: opening.contains(extension) }).collect(),
        classic_menu: false,
        new_menu: Some(NewMenu { on: true, needs_admin: false }),
        updates: true,
        installed: false,
        update: false,
        icon: None,
        version: VERSION,
    }
}

fn sample() -> Form {
    form(&["glb", "json"], &["obj"])
}

fn sample_picked() -> Picked {
    Picked { thumbnails: vec!["glb", "json"], opening: vec!["obj"], classic_menu: false, new_menu: true, updates: true }
}

struct Session {
    child: Child,
    automation: IUIAutomation,
    window: HWND,
    root: IUIAutomationElement,
    started_hidden: bool,
    first_shown: RECT,
}

fn open(test: &str, form: fn() -> Form) -> Option<Session> {
    open_with(test, form, done(DONE_TITLE, DONE_TEXT))
}

fn open_with(test: &str, form: fn() -> Form, outcome: Outcome) -> Option<Session> {
    open_updating(test, form, outcome, Ok(None))
}

fn installed_form() -> Form {
    Form { installed: true, ..sample() }
}

fn open_updating(test: &str, form: fn() -> Form, outcome: Outcome, latest: Latest) -> Option<Session> {
    if std::env::var(CHILD).as_deref() == Ok(test) {
        let answers = PathBuf::from(std::env::var(ANSWERS).unwrap());
        let fake = Fake { latest, answers: answers.clone() };
        let result = run(
            form(),
            |answer| {
                std::fs::write(&answers, format!("{answer:?}")).unwrap();
                outcome
            },
            fake,
        );
        if let Err(error) = &result {
            std::fs::write(answers.with_extension("error"), format!("{error:?}")).unwrap();
        }
        result.unwrap();
        return None;
    }
    let child = launch(test);
    let automation = automation();
    let start = Instant::now();
    let window = loop {
        if let Some(window) = find_window(child.pid, "WinUIDesktopWin32WindowClass") {
            break window;
        }
        child.check();
        assert!(start.elapsed() < LIMIT, "no setup window appeared");
        std::thread::sleep(Duration::from_millis(5));
    };
    let started_hidden = hidden(window);
    while hidden(window) {
        assert!(start.elapsed() < LIMIT, "the setup window never showed");
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut first_shown = RECT::default();
    unsafe { GetWindowRect(window, &mut first_shown) }.unwrap();
    let root = loop {
        match unsafe { automation.ElementFromHandle(window) } {
            Ok(root) => break root,
            Err(error) => assert!(start.elapsed() < LIMIT, "the setup window never became reachable: {error:?}"),
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let session = Session { child, automation, window, root, started_hidden, first_shown };
    session.wait(APPLY);
    Some(session)
}

fn hidden(window: HWND) -> bool {
    let mut area = RECT::default();
    (unsafe { GetWindowRgnBox(window, &mut area) }) == NULLREGION
}

impl Session {
    fn all(&self) -> Vec<IUIAutomationElement> {
        unsafe {
            let condition = self.automation.CreateTrueCondition().unwrap();
            let Ok(found) = self.root.FindAll(TreeScope_Descendants, &condition) else { return Vec::new() };
            (0..found.Length().unwrap()).filter_map(|index| found.GetElement(index).ok()).collect()
        }
    }

    fn find(&self, id: &str) -> Option<IUIAutomationElement> {
        self.all().into_iter().find(|element| unsafe { element.CurrentAutomationId() }.is_ok_and(|found| found == id))
    }

    fn named(&self, name: &str) -> Option<IUIAutomationElement> {
        self.all().into_iter().find(|element| unsafe { element.CurrentName() }.is_ok_and(|found| found == name))
    }

    fn wait_until<T>(&self, what: &str, mut found: impl FnMut() -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            if let Some(value) = found() {
                return value;
            }
            assert!(start.elapsed() < LIMIT, "{what} never appeared");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn wait(&self, id: &str) -> IUIAutomationElement {
        self.wait_until(id, || self.find(id))
    }

    fn ticked(&self, id: &str) -> Option<bool> {
        let toggle: IUIAutomationTogglePattern = unsafe { self.wait(id).GetCurrentPatternAs(UIA_TogglePatternId) }.unwrap();
        let state = unsafe { toggle.CurrentToggleState() }.unwrap();
        if state == ToggleState_Indeterminate { None } else { Some(state == ToggleState_On) }
    }

    fn toggle(&self, id: &str) {
        let toggle: IUIAutomationTogglePattern = unsafe { self.wait(id).GetCurrentPatternAs(UIA_TogglePatternId) }.unwrap();
        unsafe { toggle.Toggle() }.unwrap();
    }

    fn invoke(&self, id: &str) {
        let invoke: IUIAutomationInvokePattern = unsafe { self.wait(id).GetCurrentPatternAs(UIA_InvokePatternId) }.unwrap();
        unsafe { invoke.Invoke() }.unwrap();
    }

    fn name(&self, id: &str) -> String {
        unsafe { self.wait(id).CurrentName() }.unwrap().display().to_string()
    }

    fn key(&self, key: VIRTUAL_KEY) {
        press(self.window, key);
    }

    fn close(&self) {
        unsafe { PostMessageW(Some(self.window), WM_CLOSE, WPARAM(0), LPARAM(0)) }.unwrap();
    }

    fn dismiss(&self, message: &str) {
        self.wait_until(message, || self.named(message));
        self.invoke("CloseButton");
    }

    fn finish(self) -> Option<String> {
        self.child.finish()
    }
}

fn applied(picked: Picked) -> Option<String> {
    Some(format!("{:?}", Answer::Apply(picked)))
}

#[test]
fn shows_the_given_choices_and_applies_them() {
    let Some(session) = open("shows_the_given_choices_and_applies_them", sample) else { return };
    for extension in extensions() {
        assert_eq!(session.ticked(&thumbnails_id(extension)), Some(["glb", "json"].contains(&extension)), "{extension}");
        assert_eq!(session.ticked(&opening_id(extension)), Some(extension == "obj"), "{extension}");
    }
    assert_eq!(session.ticked(ALL_THUMBNAILS), None);
    assert_eq!(session.ticked(ALL_OPENING), None);
    assert_eq!(session.ticked(CLASSIC), Some(false));
    assert_eq!(session.ticked(NEW_MENU), Some(true));
    assert_eq!(session.ticked(UPDATES), Some(true));
    assert_eq!(session.name(APPLY), "Install");
    assert!(session.find(UNINSTALL).is_none());
    for (_, description) in ROWS {
        assert!(session.named(description).is_some(), "{description}");
    }
    session.invoke(APPLY);
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(sample_picked()));
}

#[test]
fn everything_can_start_ticked() {
    let Some(session) = open("everything_can_start_ticked", || Form { classic_menu: true, ..form(&extensions(), &extensions()) }) else { return };
    assert_eq!(session.ticked(ALL_THUMBNAILS), Some(true));
    assert_eq!(session.ticked(ALL_OPENING), Some(true));
    assert_eq!(session.ticked(CLASSIC), Some(true));
    session.invoke(APPLY);
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(Picked { thumbnails: extensions(), opening: extensions(), classic_menu: true, new_menu: true, updates: true }));
}

#[test]
fn everything_can_start_unticked() {
    let Some(session) = open("everything_can_start_unticked", || Form { new_menu: Some(NewMenu { on: false, needs_admin: false }), updates: false, ..form(&[], &[]) }) else { return };
    assert_eq!(session.ticked(ALL_THUMBNAILS), Some(false));
    assert_eq!(session.ticked(ALL_OPENING), Some(false));
    assert_eq!(session.ticked(NEW_MENU), Some(false));
    assert_eq!(session.ticked(UPDATES), Some(false));
    session.invoke(APPLY);
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(Picked { thumbnails: vec![], opening: vec![], classic_menu: false, new_menu: false, updates: false }));
}

#[test]
fn column_headers_tick_and_clear_only_their_own_column() {
    let Some(session) = open("column_headers_tick_and_clear_only_their_own_column", sample) else { return };
    session.toggle(ALL_THUMBNAILS);
    assert_eq!(session.ticked(ALL_THUMBNAILS), Some(true));
    assert!(extensions().iter().all(|extension| session.ticked(&thumbnails_id(extension)) == Some(true)));
    assert_eq!(session.ticked(ALL_OPENING), None);
    assert!(extensions().iter().all(|extension| session.ticked(&opening_id(extension)) == Some(*extension == "obj")));
    session.toggle(ALL_THUMBNAILS);
    assert_eq!(session.ticked(ALL_THUMBNAILS), Some(false));
    assert!(extensions().iter().all(|extension| session.ticked(&thumbnails_id(extension)) == Some(false)));
    session.toggle(&thumbnails_id("obj"));
    assert_eq!(session.ticked(ALL_THUMBNAILS), None);
    session.toggle(ALL_OPENING);
    assert_eq!(session.ticked(ALL_OPENING), Some(true));
    session.invoke(APPLY);
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(Picked { thumbnails: vec!["obj"], opening: extensions(), ..sample_picked() }));
}

#[test]
fn clicked_boxes_are_what_gets_applied() {
    let Some(session) = open("clicked_boxes_are_what_gets_applied", sample) else { return };
    session.toggle(&thumbnails_id("glb"));
    session.toggle(&thumbnails_id("jpm"));
    session.toggle(&opening_id("json"));
    session.toggle(CLASSIC);
    session.toggle(NEW_MENU);
    session.invoke(APPLY);
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(Picked { thumbnails: vec!["json", "jpm"], opening: vec!["obj", "json"], classic_menu: true, new_menu: false, updates: true }));
}

#[test]
fn updates_can_be_turned_off() {
    let Some(session) = open("updates_can_be_turned_off", sample) else { return };
    session.toggle(UPDATES);
    session.invoke(APPLY);
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(Picked { updates: false, ..sample_picked() }));
}

#[test]
fn the_windows_11_box_asks_for_admin_when_it_has_to() {
    let Some(session) = open("the_windows_11_box_asks_for_admin_when_it_has_to", || Form { new_menu: Some(NewMenu { on: true, needs_admin: true }), ..sample() }) else { return };
    assert_eq!(session.name(NEW_MENU), NEW_MENU_ADMIN_TEXT);
}

#[test]
fn the_windows_11_box_skips_the_admin_note_when_it_is_not_needed() {
    let Some(session) = open("the_windows_11_box_skips_the_admin_note_when_it_is_not_needed", sample) else { return };
    assert_eq!(session.name(NEW_MENU), NEW_MENU_TEXT);
}

#[test]
fn the_windows_11_box_is_missing_where_it_is_unsupported() {
    let Some(session) = open("the_windows_11_box_is_missing_where_it_is_unsupported", || Form { new_menu: None, ..sample() }) else { return };
    assert!(session.find(NEW_MENU).is_none());
    session.invoke(APPLY);
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(Picked { new_menu: false, ..sample_picked() }));
}

#[test]
fn an_installed_copy_offers_save_and_uninstall() {
    let Some(session) = open("an_installed_copy_offers_save_and_uninstall", || Form { installed: true, ..sample() }) else { return };
    assert_eq!(session.name(APPLY), "Save");
    assert_eq!(session.name(UNINSTALL), "Uninstall");
}

#[test]
fn a_new_build_offers_update_and_uninstall() {
    let Some(session) = open("a_new_build_offers_update_and_uninstall", || Form { installed: true, update: true, ..sample() }) else { return };
    assert_eq!(session.name(APPLY), "Update");
    assert_eq!(session.name(UNINSTALL), "Uninstall");
}

#[test]
fn cancel_changes_nothing() {
    let Some(session) = open("cancel_changes_nothing", sample) else { return };
    session.toggle(UPDATES);
    session.invoke(CANCEL);
    assert_eq!(session.finish(), None);
}

#[test]
fn closing_changes_nothing() {
    let Some(session) = open("closing_changes_nothing", sample) else { return };
    session.close();
    assert_eq!(session.finish(), None);
}

#[test]
fn escape_changes_nothing() {
    let Some(session) = open("escape_changes_nothing", sample) else { return };
    session.key(VK_ESCAPE);
    assert_eq!(session.finish(), None);
}

#[test]
fn enter_applies() {
    let Some(session) = open("enter_applies", sample) else { return };
    session.key(VK_RETURN);
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(sample_picked()));
}

#[test]
fn uninstall_asks_first() {
    let Some(session) = open("uninstall_asks_first", || Form { installed: true, ..sample() }) else { return };
    session.invoke(UNINSTALL);
    session.wait_until(UNINSTALL_QUESTION, || session.named(UNINSTALL_QUESTION));
    session.invoke("CloseButton");
    session.wait_until("the question closing", || session.named(UNINSTALL_QUESTION).is_none().then_some(()));
    session.invoke(UNINSTALL);
    session.wait_until(UNINSTALL_QUESTION, || session.named(UNINSTALL_QUESTION));
    assert!(session.named(UNINSTALL_TEXT).is_some(), "the uninstall question has no description");
    session.invoke("PrimaryButton");
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), Some(format!("{:?}", Answer::Uninstall)));
}

#[test]
fn a_finished_setup_shows_a_heading_and_a_description() {
    let Some(session) = open("a_finished_setup_shows_a_heading_and_a_description", sample) else { return };
    session.invoke(APPLY);
    session.wait_until("the heading", || session.named(DONE_TITLE));
    session.dismiss(DONE_TEXT);
    assert_eq!(session.finish(), applied(sample_picked()));
}

#[test]
fn a_failed_setup_says_why() {
    let Some(session) = open_with("a_failed_setup_says_why", sample, Err("the registry said no".into())) else { return };
    session.invoke(APPLY);
    session.wait_until("the failure title", || session.named("Setup failed"));
    session.dismiss("the registry said no");
    assert_eq!(session.finish(), applied(sample_picked()));
}

#[test]
fn the_window_only_shows_once_it_has_its_final_size() {
    let Some(session) = open("the_window_only_shows_once_it_has_its_final_size", sample) else { return };
    assert!(session.started_hidden, "the window was shown before it was sized");
    std::thread::sleep(Duration::from_millis(500));
    let mut now = RECT::default();
    unsafe { GetWindowRect(session.window, &mut now) }.unwrap();
    assert_eq!(session.first_shown, now);
}

#[test]
fn every_label_fits_in_the_window() {
    let Some(session) = open("every_label_fits_in_the_window", || Form { installed: true, new_menu: Some(NewMenu { on: true, needs_admin: true }), ..sample() }) else { return };
    let window = unsafe { session.root.CurrentBoundingRectangle() }.unwrap();
    let mut labels = 0;
    for element in session.all() {
        let kind = unsafe { element.CurrentControlType() }.unwrap();
        if kind != UIA_TextControlTypeId && kind != UIA_CheckBoxControlTypeId && kind != UIA_ButtonControlTypeId {
            continue;
        }
        let name = unsafe { element.CurrentName() }.unwrap().display().to_string();
        let area = unsafe { element.CurrentBoundingRectangle() }.unwrap();
        if area.right <= area.left {
            continue;
        }
        assert!(area.left >= window.left && area.right <= window.right, "{name} spills out of the window: {area:?} in {window:?}");
        labels += 1;
    }
    assert!(labels > ROWS.len() * 4, "only {labels} labels were found");
}

#[test]
fn only_an_installed_copy_can_check_for_updates() {
    let Some(session) = open("only_an_installed_copy_can_check_for_updates", sample) else { return };
    assert!(session.find(CHECK_UPDATES).is_none());
    session.close();
    assert_eq!(session.finish(), None);
}

#[test]
fn checking_for_updates_says_when_it_is_up_to_date() {
    let Some(session) = open_updating("checking_for_updates_says_when_it_is_up_to_date", installed_form, done(DONE_TITLE, DONE_TEXT), Ok(None)) else { return };
    assert_eq!(session.name(CHECK_UPDATES), CHECK_UPDATES_TEXT);
    session.invoke(CHECK_UPDATES);
    session.wait_until(UP_TO_DATE, || session.named(UP_TO_DATE));
    session.dismiss(&up_to_date_text(VERSION));
    session.wait_until("the message closing", || session.named(UP_TO_DATE).is_none().then_some(()));
    session.invoke(CANCEL);
    assert_eq!(session.finish(), None);
}

#[test]
fn a_found_update_asks_first_then_installs() {
    let Some(session) = open_updating("a_found_update_asks_first_then_installs", installed_form, done(DONE_TITLE, DONE_TEXT), Ok(Some("9.9.9"))) else { return };
    let title = available_title("9.9.9");
    session.invoke(CHECK_UPDATES);
    session.wait_until(&title, || session.named(&title));
    assert!(session.named(&available_text(VERSION, "9.9.9")).is_some(), "the question does not give both versions");
    session.invoke("CloseButton");
    session.wait_until("the question closing", || session.named(&title).is_none().then_some(()));
    session.invoke(CHECK_UPDATES);
    session.wait_until(&title, || session.named(&title));
    session.invoke("PrimaryButton");
    session.wait_until(UPDATED, || session.named(UPDATED));
    session.dismiss(&updated_text("9.9.9"));
    assert_eq!(session.finish().as_deref(), Some(INSTALLED));
}

#[test]
fn a_failed_update_check_says_why() {
    let Some(session) = open_updating("a_failed_update_check_says_why", installed_form, done(DONE_TITLE, DONE_TEXT), Err("GitHub could not be reached")) else { return };
    session.invoke(CHECK_UPDATES);
    session.wait_until(CHECK_FAILED, || session.named(CHECK_FAILED));
    session.dismiss("GitHub could not be reached");
    session.wait_until("the message closing", || session.named(CHECK_FAILED).is_none().then_some(()));
    session.invoke(CANCEL);
    assert_eq!(session.finish(), None);
}
