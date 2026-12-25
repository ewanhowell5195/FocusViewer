mod common;

use common::{ANSWERS, CHILD, Child, LIMIT, automation, find_window, find_windows, launch, press};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use ui::changes::{Available, IGNORE_TEXT, PutOff, REMIND_TEXT, UPDATE_TEXT};
use ui::setup::*;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetWindowRgnBox, NULLREGION};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{IsWindowEnabled, VIRTUAL_KEY, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, PostMessageW, WM_CLOSE};

const DONE_TITLE: &str = "Setup finished";
const DONE_TEXT: &str = "Everything is in place.";

fn done(title: &str, text: &str) -> Outcome {
    Ok(Applied::Finished(Done { title: title.into(), text: text.into() }))
}

fn installed() -> Outcome {
    Ok(Applied::Installed(Done { title: DONE_TITLE.into(), text: DONE_TEXT.into() }))
}

fn saved(needs_admin: bool) -> Outcome {
    Ok(Applied::Saved { done: Done { title: DONE_TITLE.into(), text: DONE_TEXT.into() }, needs_admin })
}

const VERSION: &str = "1.2.3";
const INSTALLED: &str = "installed the update";
const LOCKED: &str = "the cache is locked";
const UNSAVED: &str = "6.6.6";
const READ_ONLY: &str = "the registry is read only";
const CLEARED_CACHE: &str = "cleared the thumbnails";

type Latest = Result<Option<&'static str>, &'static str>;

struct Fake {
    latest: Latest,
    put_off: Vec<PutOff>,
    answers: PathBuf,
}

impl Tasks for Fake {
    fn latest(&mut self) -> Result<Option<Available>, String> {
        self.latest.map(|found| found.map(|version| Available { version: version.into(), changes: Ok(Vec::new()) })).map_err(String::from)
    }

    fn install(&mut self) -> Result<(), String> {
        std::fs::write(&self.answers, INSTALLED).unwrap();
        Ok(())
    }

    fn put_off(&mut self, how: PutOff) -> Result<(), String> {
        if self.latest == Ok(Some(UNSAVED)) {
            return Err(READ_ONLY.into());
        }
        self.put_off.push(how);
        std::fs::write(&self.answers, format!("{:?}", self.put_off)).unwrap();
        Ok(())
    }

    fn clear_thumbnails(&mut self) -> Result<(), String> {
        std::fs::write(&self.answers, CLEARED_CACHE).unwrap();
        if self.latest.is_err() { Err(LOCKED.into()) } else { Ok(()) }
    }
}

const ROWS: [(&str, &str); 5] = [("glb", "glTF model, binary"), ("obj", "Wavefront OBJ model"), ("json", "Minecraft Java model, blockstate or item definition, or Bedrock geometry"), ("jpm", "OptiFine entity part"), ("png", "PNG image")];

fn extensions() -> Vec<&'static str> {
    ROWS.iter().map(|(extension, _)| *extension).collect()
}

fn tab_of(extension: &str) -> Tab {
    match extension {
        "png" => Tab::Images,
        "json" | "jpm" => Tab::Minecraft,
        _ => Tab::Models,
    }
}

fn openable() -> Vec<&'static str> {
    extensions().into_iter().filter(|extension| *extension != "png").collect()
}

fn form(thumbnails: &[&str], opening: &[&str]) -> Form {
    Form {
        rows: ROWS.iter().map(|(extension, description)| Row { tab: tab_of(extension), extension, description, thumbnails: thumbnails.contains(extension), opening: openable().contains(extension).then(|| opening.contains(extension)) }).collect(),
        first_frames: false,
        classic_menu: false,
        new_menu: Some(NewMenu { on: true, needs_admin: false }),
        start_menu: true,
        updates: true,
        installed: false,
        update: false,
        newer: None,
        icon: None,
        version: VERSION,
    }
}

fn sample() -> Form {
    form(&["glb", "json"], &["obj"])
}

fn sample_picked() -> Picked {
    Picked { thumbnails: vec!["glb", "json"], first_frames: false, opening: vec!["obj"], classic_menu: false, new_menu: true, start_menu: true, updates: true }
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
        let fake = Fake { latest, put_off: Vec::new(), answers: answers.clone() };
        let result = run(
            form(),
            |answer| {
                std::fs::write(&answers, format!("{answer:?}")).unwrap();
                outcome.clone()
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
        self.under(&self.root)
    }

    fn under(&self, root: &IUIAutomationElement) -> Vec<IUIAutomationElement> {
        unsafe {
            let condition = self.automation.CreateTrueCondition().unwrap();
            let Ok(found) = root.FindAll(TreeScope_Descendants, &condition) else { return Vec::new() };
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
            self.child.check();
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

    fn open_tab(&self, tab: Tab) {
        let name = format!("{tab:?}");
        let item = self.all().into_iter().find(|element| unsafe { element.CurrentName() }.is_ok_and(|found| found == name) && unsafe { element.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) }.is_ok());
        let select: IUIAutomationSelectionItemPattern = unsafe { item.expect("the tab is missing").GetCurrentPatternAs(UIA_SelectionItemPatternId) }.unwrap();
        unsafe { select.Select() }.unwrap();
        let shown = if tab == Tab::General { UPDATES.into() } else { all_thumbnails_id(tab) };
        self.wait(&shown);
    }

    fn apply(&self) {
        self.open_tab(Tab::General);
        self.invoke(APPLY);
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

    fn offered(&self, name: &str) -> Option<IUIAutomationElement> {
        let window = find_windows(self.child.pid, "WinUIDesktopWin32WindowClass").into_iter().find(|window| *window != self.window && !hidden(*window))?;
        self.under(&unsafe { self.automation.ElementFromHandle(window) }.ok()?).into_iter().find(|element| unsafe { element.CurrentName() }.is_ok_and(|found| found == name))
    }

    fn answer(&self, name: &str) {
        let invoke: IUIAutomationInvokePattern = unsafe { self.wait_until(name, || self.offered(name)).GetCurrentPatternAs(UIA_InvokePatternId) }.unwrap();
        unsafe { invoke.Invoke() }.unwrap();
        self.wait_until("the question closing", || (find_windows(self.child.pid, "WinUIDesktopWin32WindowClass") == [self.window]).then_some(()));
    }

    fn idle(&self) {
        self.wait_until("the end of the work", || unsafe { self.wait(CANCEL).CurrentIsEnabled() }.unwrap().as_bool().then_some(()));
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
    for (tab, thumbnails, opening) in [(Tab::Models, None, Some(None)), (Tab::Minecraft, None, Some(Some(false))), (Tab::Images, Some(false), None)] {
        session.open_tab(tab);
        for (extension, description) in ROWS {
            assert_eq!(session.named(description).is_some(), tab_of(extension) == tab, "{description} on {tab:?}");
        }
        for extension in extensions().into_iter().filter(|extension| tab_of(extension) == tab) {
            assert_eq!(session.ticked(&thumbnails_id(extension)), Some(["glb", "json"].contains(&extension)), "{extension}");
        }
        for extension in openable().into_iter().filter(|extension| tab_of(extension) == tab) {
            assert_eq!(session.ticked(&opening_id(extension)), Some(extension == "obj"), "{extension}");
        }
        assert_eq!(session.ticked(&all_thumbnails_id(tab)), thumbnails, "{tab:?}");
        assert_eq!(session.find(&all_opening_id(tab)).map(|_| session.ticked(&all_opening_id(tab))), opening, "{tab:?}");
    }
    assert!(session.find(&opening_id("png")).is_none());
    session.open_tab(Tab::Minecraft);
    assert_eq!(session.ticked(FIRST_FRAMES), Some(false));
    session.open_tab(Tab::General);
    assert_eq!(session.ticked(CLASSIC), Some(false));
    assert_eq!(session.ticked(NEW_MENU), Some(true));
    assert_eq!(session.ticked(START_MENU), Some(true));
    assert_eq!(session.ticked(UPDATES), Some(true));
    assert_eq!(session.name(APPLY), "Install");
    assert!(session.find(UNINSTALL).is_none());
    session.apply();
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(sample_picked()));
}

#[test]
fn everything_can_start_ticked() {
    let Some(session) = open("everything_can_start_ticked", || Form { first_frames: true, classic_menu: true, ..form(&extensions(), &openable()) }) else { return };
    assert_eq!(session.ticked(&all_thumbnails_id(Tab::Models)), Some(true));
    assert_eq!(session.ticked(&all_opening_id(Tab::Models)), Some(true));
    session.open_tab(Tab::Images);
    assert_eq!(session.ticked(&all_thumbnails_id(Tab::Images)), Some(true));
    session.open_tab(Tab::Minecraft);
    assert_eq!(session.ticked(&all_thumbnails_id(Tab::Minecraft)), Some(true));
    assert_eq!(session.ticked(&all_opening_id(Tab::Minecraft)), Some(true));
    assert_eq!(session.ticked(FIRST_FRAMES), Some(true));
    assert!(session.find(TURN_ON_PNG).is_none());
    session.open_tab(Tab::General);
    assert_eq!(session.ticked(CLASSIC), Some(true));
    session.apply();
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(Picked { thumbnails: extensions(), first_frames: true, opening: openable(), classic_menu: true, new_menu: true, start_menu: true, updates: true }));
}

#[test]
fn everything_can_start_unticked() {
    let Some(session) = open("everything_can_start_unticked", || Form { new_menu: Some(NewMenu { on: false, needs_admin: false }), start_menu: false, updates: false, ..form(&[], &[]) }) else { return };
    assert_eq!(session.ticked(&all_thumbnails_id(Tab::Models)), Some(false));
    assert_eq!(session.ticked(&all_opening_id(Tab::Models)), Some(false));
    session.open_tab(Tab::General);
    assert_eq!(session.ticked(NEW_MENU), Some(false));
    assert_eq!(session.ticked(START_MENU), Some(false));
    assert_eq!(session.ticked(UPDATES), Some(false));
    session.apply();
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(Picked { thumbnails: vec![], first_frames: false, opening: vec![], classic_menu: false, new_menu: false, start_menu: false, updates: false }));
}

#[test]
fn column_headers_tick_and_clear_only_their_own_column() {
    let Some(session) = open("column_headers_tick_and_clear_only_their_own_column", sample) else { return };
    let (thumbnails, opening) = (all_thumbnails_id(Tab::Models), all_opening_id(Tab::Models));
    let both = |on: bool| ["glb", "obj"].iter().all(|extension| session.ticked(&thumbnails_id(extension)) == Some(on));
    session.toggle(&thumbnails);
    assert_eq!(session.ticked(&thumbnails), Some(true));
    assert!(both(true));
    assert_eq!(session.ticked(&opening), None);
    assert_eq!((session.ticked(&opening_id("glb")), session.ticked(&opening_id("obj"))), (Some(false), Some(true)));
    session.toggle(&thumbnails);
    assert_eq!(session.ticked(&thumbnails), Some(false));
    assert!(both(false));
    session.toggle(&thumbnails_id("obj"));
    assert_eq!(session.ticked(&thumbnails), None);
    session.toggle(&opening);
    assert_eq!(session.ticked(&opening), Some(true));
    session.open_tab(Tab::Minecraft);
    session.toggle(&all_opening_id(Tab::Minecraft));
    assert_eq!(session.ticked(&all_thumbnails_id(Tab::Minecraft)), None);
    session.apply();
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(Picked { thumbnails: vec!["obj", "json"], opening: openable(), ..sample_picked() }));
}

#[test]
fn the_minecraft_tab_can_turn_on_png() {
    let Some(session) = open("the_minecraft_tab_can_turn_on_png", sample) else { return };
    session.open_tab(Tab::Minecraft);
    session.invoke(TURN_ON_PNG);
    assert_eq!(session.ticked(&thumbnails_id("png")), Some(true));
    assert_eq!(session.ticked(&all_thumbnails_id(Tab::Images)), Some(true));
    session.open_tab(Tab::Minecraft);
    assert!(session.find(TURN_ON_PNG).is_none());
    session.open_tab(Tab::Images);
    session.toggle(&thumbnails_id("png"));
    session.open_tab(Tab::Minecraft);
    session.invoke(TURN_ON_PNG);
    session.apply();
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(Picked { thumbnails: vec!["glb", "json", "png"], ..sample_picked() }));
}

#[test]
fn clicked_boxes_are_what_gets_applied() {
    let Some(session) = open("clicked_boxes_are_what_gets_applied", sample) else { return };
    session.toggle(&thumbnails_id("glb"));
    session.open_tab(Tab::Images);
    session.toggle(&thumbnails_id("png"));
    session.open_tab(Tab::Minecraft);
    session.toggle(&opening_id("json"));
    session.toggle(FIRST_FRAMES);
    session.open_tab(Tab::General);
    session.toggle(CLASSIC);
    session.toggle(NEW_MENU);
    session.apply();
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(Picked { thumbnails: vec!["json", "png"], first_frames: true, opening: vec!["obj", "json"], classic_menu: true, new_menu: false, start_menu: true, updates: true }));
}

#[test]
fn the_start_menu_and_updates_can_be_turned_off() {
    let Some(session) = open("the_start_menu_and_updates_can_be_turned_off", sample) else { return };
    session.open_tab(Tab::General);
    session.toggle(START_MENU);
    session.toggle(UPDATES);
    session.apply();
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(Picked { start_menu: false, updates: false, ..sample_picked() }));
}

#[test]
fn the_windows_11_box_asks_for_admin_when_it_has_to() {
    let Some(session) = open("the_windows_11_box_asks_for_admin_when_it_has_to", || Form { new_menu: Some(NewMenu { on: true, needs_admin: true }), ..sample() }) else { return };
    session.open_tab(Tab::General);
    assert_eq!(session.name(NEW_MENU), NEW_MENU_ADMIN_TEXT);
}

#[test]
fn the_windows_11_box_skips_the_admin_note_when_it_is_not_needed() {
    let Some(session) = open("the_windows_11_box_skips_the_admin_note_when_it_is_not_needed", sample) else { return };
    session.open_tab(Tab::General);
    assert_eq!(session.name(NEW_MENU), NEW_MENU_TEXT);
}

#[test]
fn the_windows_11_box_is_missing_where_it_is_unsupported() {
    let Some(session) = open("the_windows_11_box_is_missing_where_it_is_unsupported", || Form { new_menu: None, ..sample() }) else { return };
    session.open_tab(Tab::General);
    assert!(session.find(NEW_MENU).is_none());
    session.apply();
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(Picked { new_menu: false, ..sample_picked() }));
}

#[test]
fn an_installed_copy_offers_save_and_uninstall() {
    let Some(session) = open("an_installed_copy_offers_save_and_uninstall", || Form { installed: true, ..sample() }) else { return };
    assert_eq!(unsafe { session.root.CurrentName() }.unwrap().display().to_string(), "FocusViewer Setup 1.2.3");
    session.open_tab(Tab::General);
    assert_eq!(session.name(APPLY), "Save");
    assert_eq!(session.name(UNINSTALL), "Uninstall");
}

#[test]
fn saving_keeps_the_settings_open_for_more_changes() {
    let form = || Form { new_menu: Some(NewMenu { on: true, needs_admin: true }), ..installed_form() };
    let Some(session) = open_with("saving_keeps_the_settings_open_for_more_changes", form, saved(false)) else { return };
    session.open_tab(Tab::General);
    assert_eq!((session.name(CANCEL), session.name(NEW_MENU)), ("Cancel".into(), NEW_MENU_ADMIN_TEXT.into()));
    session.apply();
    session.dismiss(DONE_TITLE);
    session.wait_until("the message closing", || session.named(DONE_TITLE).is_none().then_some(()));
    assert_eq!((session.name(CANCEL), session.name(NEW_MENU)), ("Close".into(), NEW_MENU_TEXT.into()));
    session.toggle(UPDATES);
    session.apply();
    session.dismiss(DONE_TITLE);
    session.wait_until("the message closing", || session.named(DONE_TITLE).is_none().then_some(()));
    session.invoke(CANCEL);
    assert_eq!(session.finish(), applied(Picked { updates: false, ..sample_picked() }));
}

#[test]
fn settings_that_could_not_be_saved_stay_open() {
    let Some(session) = open_with("settings_that_could_not_be_saved_stay_open", installed_form, Err("the disk is full".into())) else { return };
    session.apply();
    session.dismiss(FAILED);
    session.wait_until("the message closing", || session.named(FAILED).is_none().then_some(()));
    session.invoke(CANCEL);
    assert_eq!(session.finish(), applied(sample_picked()));
}

#[test]
fn a_new_build_offers_update_and_uninstall() {
    let Some(session) = open("a_new_build_offers_update_and_uninstall", || Form { installed: true, update: true, ..sample() }) else { return };
    session.open_tab(Tab::General);
    assert_eq!(session.name(APPLY), "Update");
    assert_eq!(session.name(UNINSTALL), "Uninstall");
}

fn older_form() -> Form {
    Form { update: true, newer: Some("9.9.9".into()), ..installed_form() }
}

#[test]
fn an_older_setup_warns_first_and_can_still_install() {
    let Some(session) = open("an_older_setup_warns_first_and_can_still_install", older_form) else { return };
    session.wait_until(NEWER_INSTALLED, || session.named(NEWER_INSTALLED));
    assert!(session.named(&newer_text("9.9.9", VERSION)).is_some(), "the warning has no description");
    session.invoke("PrimaryButton");
    session.wait_until("the warning closing", || session.named(NEWER_INSTALLED).is_none().then_some(()));
    session.open_tab(Tab::General);
    assert_eq!(session.name(APPLY), "Downgrade");
    session.apply();
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(sample_picked()));
}

#[test]
fn refusing_a_downgrade_changes_nothing() {
    let Some(session) = open("refusing_a_downgrade_changes_nothing", older_form) else { return };
    session.dismiss(NEWER_INSTALLED);
    assert_eq!(session.finish(), None);
}

#[test]
fn enter_does_not_downgrade_from_the_warning() {
    let Some(session) = open("enter_does_not_downgrade_from_the_warning", older_form) else { return };
    session.wait_until(NEWER_INSTALLED, || session.named(NEWER_INSTALLED));
    session.key(VK_RETURN);
    assert_eq!(session.finish(), None);
}

#[test]
fn cancel_changes_nothing() {
    let Some(session) = open("cancel_changes_nothing", sample) else { return };
    session.open_tab(Tab::General);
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
fn the_button_goes_through_every_tab_before_it_applies() {
    let Some(session) = open("the_button_goes_through_every_tab_before_it_applies", sample) else { return };
    for next in [all_thumbnails_id(Tab::Images), all_thumbnails_id(Tab::Minecraft), UPDATES.into()] {
        assert_eq!(session.name(APPLY), NEXT_TEXT);
        session.invoke(APPLY);
        session.wait(&next);
    }
    assert_eq!(session.name(APPLY), "Install");
    session.open_tab(Tab::Models);
    assert_eq!(session.name(APPLY), NEXT_TEXT);
    session.apply();
    session.dismiss(DONE_TITLE);
    assert_eq!(session.finish(), applied(sample_picked()));
}

#[test]
fn enter_goes_through_every_tab_then_applies() {
    let Some(session) = open("enter_goes_through_every_tab_then_applies", sample) else { return };
    for next in [all_thumbnails_id(Tab::Images), all_thumbnails_id(Tab::Minecraft), UPDATES.into()] {
        session.key(VK_RETURN);
        session.wait(&next);
    }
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
    session.apply();
    session.wait_until("the heading", || session.named(DONE_TITLE));
    session.dismiss(DONE_TEXT);
    assert_eq!(session.finish(), applied(sample_picked()));
}

#[test]
fn an_install_can_leave_the_thumbnails_alone() {
    let Some(session) = open_with("an_install_can_leave_the_thumbnails_alone", sample, installed()) else { return };
    session.apply();
    session.wait_until(DONE_TITLE, || session.named(DONE_TITLE));
    assert_eq!((session.name("PrimaryButton"), session.name("CloseButton")), (CLEAR_TEXT.into(), KEEP_TEXT.into()));
    session.dismiss(&with_clear_question(DONE_TEXT));
    assert_eq!(session.finish(), applied(sample_picked()));
}

#[test]
fn an_install_can_clear_the_thumbnails() {
    let Some(session) = open_with("an_install_can_clear_the_thumbnails", sample, installed()) else { return };
    session.apply();
    session.wait_until(DONE_TITLE, || session.named(DONE_TITLE));
    session.invoke("PrimaryButton");
    session.wait_until(CLEARED, || session.named(CLEARED));
    session.dismiss(CLEARED_TEXT);
    assert_eq!(session.finish().as_deref(), Some(CLEARED_CACHE));
}

#[test]
fn thumbnails_that_could_not_be_cleared_say_why() {
    let Some(session) = open_updating("thumbnails_that_could_not_be_cleared_say_why", sample, installed(), Err("")) else { return };
    session.apply();
    session.wait_until(DONE_TITLE, || session.named(DONE_TITLE));
    session.invoke("PrimaryButton");
    session.wait_until(CLEAR_FAILED, || session.named(CLEAR_FAILED));
    session.dismiss(LOCKED);
    assert_eq!(session.finish().as_deref(), Some(CLEARED_CACHE));
}

#[test]
fn a_failed_setup_says_why() {
    let Some(session) = open_with("a_failed_setup_says_why", sample, Err("the registry said no".into())) else { return };
    session.apply();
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
    for tab in TABS {
        session.open_tab(tab);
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
    }
    assert!(labels > ROWS.len() * 4, "only {labels} labels were found");
}

#[test]
fn only_an_installed_copy_can_check_for_updates() {
    let Some(session) = open("only_an_installed_copy_can_check_for_updates", sample) else { return };
    session.open_tab(Tab::General);
    assert!(session.find(CHECK_UPDATES).is_none());
    session.close();
    assert_eq!(session.finish(), None);
}

#[test]
fn checking_for_updates_says_when_it_is_up_to_date() {
    let Some(session) = open_updating("checking_for_updates_says_when_it_is_up_to_date", installed_form, done(DONE_TITLE, DONE_TEXT), Ok(None)) else { return };
    session.open_tab(Tab::General);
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
    session.open_tab(Tab::General);
    session.invoke(CHECK_UPDATES);
    session.wait_until(&title, || session.offered(&title));
    assert!(session.offered(&available_text(VERSION, "9.9.9")).is_some(), "the question does not give both versions");
    assert!(!unsafe { IsWindowEnabled(session.window) }.as_bool(), "the settings can be used behind the question");
    session.answer(UPDATE_TEXT);
    assert!(unsafe { IsWindowEnabled(session.window) }.as_bool());
    session.wait_until(UPDATED, || session.named(UPDATED));
    session.dismiss(&with_clear_question(&updated_text("9.9.9")));
    assert_eq!(session.finish().as_deref(), Some(INSTALLED));
}

#[test]
fn a_found_update_can_be_put_off_or_ignored() {
    let Some(session) = open_updating("a_found_update_can_be_put_off_or_ignored", installed_form, done(DONE_TITLE, DONE_TEXT), Ok(Some("9.9.9"))) else { return };
    session.open_tab(Tab::General);
    for text in [REMIND_TEXT, IGNORE_TEXT] {
        session.invoke(CHECK_UPDATES);
        session.answer(text);
        assert!(unsafe { IsWindowEnabled(session.window) }.as_bool());
        session.idle();
    }
    session.invoke(CANCEL);
    assert_eq!(session.finish().as_deref(), Some("[RemindLater, Ignore]"));
}

#[test]
fn an_unsaved_choice_about_an_update_says_why() {
    let Some(session) = open_updating("an_unsaved_choice_about_an_update_says_why", installed_form, done(DONE_TITLE, DONE_TEXT), Ok(Some(UNSAVED))) else { return };
    session.open_tab(Tab::General);
    session.invoke(CHECK_UPDATES);
    session.answer(IGNORE_TEXT);
    session.wait_until(PUT_OFF_FAILED, || session.named(PUT_OFF_FAILED));
    session.dismiss(READ_ONLY);
    session.wait_until("the message closing", || session.named(PUT_OFF_FAILED).is_none().then_some(()));
    session.invoke(CANCEL);
    assert_eq!(session.finish(), None);
}

#[test]
fn a_failed_update_check_says_why() {
    let Some(session) = open_updating("a_failed_update_check_says_why", installed_form, done(DONE_TITLE, DONE_TEXT), Err("GitHub could not be reached")) else { return };
    session.open_tab(Tab::General);
    session.invoke(CHECK_UPDATES);
    session.wait_until(CHECK_FAILED, || session.named(CHECK_FAILED));
    session.dismiss("GitHub could not be reached");
    session.wait_until("the message closing", || session.named(CHECK_FAILED).is_none().then_some(()));
    session.invoke(CANCEL);
    assert_eq!(session.finish(), None);
}
