#![cfg_attr(not(test), windows_subsystem = "windows")]

use anyhow::{Context, Result};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use viewer::handlers::PROGRAM;
use viewer::install::{self, Choices, Place, install, uninstall};
use viewer::package;
use viewer::setup::{self, Offer, Outcome, SETUP};
use viewer::thumbnails::{SERVE, serve};
use viewer::update::UPDATE;
use viewer::watcher::{self, WATCH};
use ui::message::Message;
use ui::setup::{Applied, Done, FAILED as SETUP_FAILED};
use viewer::{Source, Viewer, system};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn tell_after(work: impl FnOnce() -> (Done, bool)) -> bool {
    let mut work = Some(work);
    let mut told = None;
    let shown = if ui::runtime::ready() {
        ui::message::ask(None, Some(1), || {
            let (done, _) = told.insert(work.take().expect("a message is only made once")());
            Message { heading: done.title.clone(), text: done.text.clone(), primary: None, close: "OK".into(), other: None }
        })
        .map(drop)
        .map_err(|error| format!("\n\nThe usual message window could not be shown: {error}"))
    } else {
        Err(String::new())
    };
    let (done, good) = told.unwrap_or_else(|| work.take().expect("the message was never made")());
    if let Err(why) = shown {
        let text = system::wide(format!("{}\n\n{}{why}", done.title, done.text));
        unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("FocusViewer"), if good { MB_ICONINFORMATION } else { MB_ICONERROR }) };
    }
    good
}

fn has_terminal() -> bool {
    unsafe { GetStdHandle(STD_OUTPUT_HANDLE).is_ok_and(|handle| !handle.is_invalid()) || AttachConsole(ATTACH_PARENT_PROCESS).is_ok() }
}

fn report(failed: &str, work: impl FnOnce() -> Result<Done>) {
    let good = if has_terminal() {
        let result = work();
        match &result {
            Ok(done) => println!("\n{}.\n\n{}", done.title, done.text),
            Err(error) => eprintln!("\n{error:#}"),
        }
        result.is_ok()
    } else {
        tell_after(|| match work() {
            Ok(done) => (done, true),
            Err(error) => (Done { title: failed.into(), text: format!("{error:#}") }, false),
        })
    };
    if !good {
        std::process::exit(1);
    }
}

fn uninstalled() -> Done {
    Done { title: "FocusViewer is uninstalled".into(), text: "Whatever made your thumbnails before has been put back.".into() }
}

fn view(path: Option<OsString>) -> Result<()> {
    let path = path.map(std::path::absolute).transpose()?;
    let window = Viewer::open(path.map(Source::File))?;
    if !outside_install_folder() {
        Viewer::check_for_updates(window);
    }
    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        if ui::island::pre_translate(&message as *const MSG as *const std::ffi::c_void) {
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

struct SetUp {
    done: Done,
    open_defaults: bool,
    shown: bool,
}

fn set_up(interactive: bool) -> Result<Option<SetUp>> {
    let program = std::env::current_exe()?;
    let from = program.parent().context("the program has no folder")?;
    let place = Place::standard()?;
    let result = match stage(&program, from)? {
        Some(stage) if interactive => {
            let code = relaunch(&stage);
            let _ = std::fs::remove_dir_all(&stage);
            std::process::exit(code?);
        }
        Some(stage) => {
            let result = set_up_in(&stage, &place, false);
            let _ = std::fs::remove_dir_all(&stage);
            result
        }
        None => set_up_in(from, &place, interactive),
    };
    if matches!(result, Ok(Some(_))) {
        install::restart_previews(&place)?;
    }
    result
}

fn relaunch(stage: &Path) -> Result<i32> {
    let program = stage.join(PROGRAM);
    let status = std::process::Command::new(&program).arg(SETUP).status().with_context(|| format!("{} could not be started", program.display()))?;
    Ok(status.code().unwrap_or(1))
}

#[cfg(feature = "bundle")]
const BUNDLED: &[(&str, &[u8])] = &[(viewer::handlers::LIBRARY, include_bytes!(env!("FOCUSVIEWER_SHELL"))), (viewer::handlers::MENU_LIBRARY, include_bytes!(env!("FOCUSVIEWER_MENU")))];
#[cfg(not(feature = "bundle"))]
const BUNDLED: &[(&str, &[u8])] = &[];

fn stage(program: &Path, from: &Path) -> Result<Option<PathBuf>> {
    if BUNDLED.is_empty() || (BUNDLED.iter().all(|(name, _)| from.join(name).is_file()) && ui::runtime::is_beside(from)) {
        return Ok(None);
    }
    let stage = std::env::temp_dir().join(format!("FocusViewer-setup-{}", std::process::id()));
    std::fs::create_dir_all(&stage).with_context(|| format!("{} could not be created", stage.display()))?;
    let staged = stage.join(PROGRAM);
    if std::fs::hard_link(program, &staged).is_err() {
        std::fs::copy(program, &staged).with_context(|| format!("{PROGRAM} could not be copied to {}", stage.display()))?;
    }
    for (name, bytes) in BUNDLED {
        std::fs::write(stage.join(name), bytes).with_context(|| format!("{name} could not be written to {}", stage.display()))?;
    }
    #[cfg(feature = "bundle")]
    ui::runtime::unpack(&stage).with_context(|| format!("the WinUI runtime could not be written to {}", stage.display()))?;
    Ok(Some(stage))
}

const THUMBNAIL_CACHE: &str = "Explorer keeps the thumbnails it has already made. To replace them, clear Thumbnails in Disk Cleanup.";

fn apply(from: &Path, place: &Place, current: &Option<Choices>, update: bool, newer: &Option<String>, choices: &Choices) -> Result<SetUp> {
    let mut installed = install(from, place, choices)?;
    if let Some(before) = current {
        installed.chosen_elsewhere.retain(|extension| !before.opening.contains(extension));
    }
    let mut done = match (newer, update, current.is_some()) {
        (Some(newer), ..) => Done { title: "FocusViewer is downgraded".into(), text: format!("Version {} has replaced version {newer}, and your settings are kept.", env!("CARGO_PKG_VERSION")) },
        (None, true, _) => Done { title: "FocusViewer is updated".into(), text: format!("Version {} is installed, and your settings are kept.", env!("CARGO_PKG_VERSION")) },
        (None, false, true) => Done { title: "FocusViewer settings are saved".into(), text: THUMBNAIL_CACHE.into() },
        (None, false, false) => Done { title: "FocusViewer is installed".into(), text: format!("Version {} is installed.", env!("CARGO_PKG_VERSION")) },
    };
    if installed.menu_declined {
        done.text += "\n\nAdmin access was declined, so Preview with FocusViewer is only under Show more options.";
    }
    let open_defaults = !installed.chosen_elsewhere.is_empty();
    if open_defaults {
        let list: Vec<String> = installed.chosen_elsewhere.iter().map(|extension| format!(".{extension}")).collect();
        done.text += &format!("\n\nYou picked another app to open {} before, and Windows only lets you change that yourself. Default apps opens next so you can pick FocusViewer.", list.join(", "));
    }
    Ok(SetUp { done, open_defaults, shown: false })
}

fn set_up_in(from: &Path, place: &Place, interactive: bool) -> Result<Option<SetUp>> {
    let current = install::current(place)?;
    let update = install::differs(from, place)?;
    let newer = install::newer_version(place)?;
    let choices = match &current {
        Some(choices) => choices.clone(),
        None => install::defaults(place)?,
    };
    let saves = current.is_some() && !update && newer.is_none();
    if !interactive {
        let mut set_up = apply(from, place, &current, update, &newer, &choices)?;
        if !saves {
            set_up.done.text += &format!("\n\n{THUMBNAIL_CACHE}");
        }
        return Ok(Some(set_up));
    }
    let menu_approval = || if package::supported() { package::needs_admin(&place.folder).map(Some) } else { Ok(None) };
    let offer = Offer { installed: current.is_some(), update, newer: newer.clone(), new_menu: menu_approval()? };
    let mut current = current;
    let mut finished = None;
    setup::ask(&choices, &offer, |outcome| {
        let installs = !saves && matches!(outcome, Outcome::Apply(_));
        let set_up = match outcome {
            Outcome::Apply(chosen) => {
                let set_up = apply(from, place, &current, update, &newer, &chosen)?;
                if saves && !set_up.open_defaults {
                    current = Some(chosen);
                    return Ok(Applied::Saved { done: set_up.done, needs_admin: menu_approval()?.unwrap_or(false) });
                }
                set_up
            }
            Outcome::Uninstall => {
                uninstall(place)?;
                SetUp { done: uninstalled(), open_defaults: false, shown: false }
            }
        };
        let done = set_up.done.clone();
        finished = Some(SetUp { shown: true, ..set_up });
        Ok(if installs { Applied::Installed(done) } else { Applied::Finished(done) })
    })?;
    Ok(finished)
}

fn finish_setup(interactive: bool) {
    match set_up(interactive) {
        Ok(Some(set_up)) => {
            if !set_up.shown {
                report(SETUP_FAILED, || Ok(set_up.done));
            }
            if set_up.open_defaults {
                unsafe { ShellExecuteW(None, w!("open"), w!("ms-settings:defaultapps?registeredAppUser=FocusViewer"), None, None, SW_SHOWNORMAL) };
            }
        }
        Ok(None) => {}
        Err(error) => report(SETUP_FAILED, || Err(error)),
    }
}

fn outside_install_folder() -> bool {
    let program = std::env::current_exe().ok().and_then(|program| std::fs::canonicalize(program.parent()?).ok());
    let folder = Place::standard().ok().and_then(|place| std::fs::canonicalize(place.folder).ok());
    is_outside(program, folder)
}

fn is_outside(program: Option<PathBuf>, folder: Option<PathBuf>) -> bool {
    program.is_some() && program != folder
}

#[derive(Debug, PartialEq)]
enum Action {
    Serve,
    Watch,
    Install,
    Update,
    Setup,
    AddMenu,
    Uninstall,
    View(Option<OsString>),
}

fn route(args: &[OsString], outside_install_folder: impl FnOnce() -> bool) -> Action {
    match args.first().and_then(|arg| arg.to_str()) {
        Some(SERVE) => Action::Serve,
        Some(WATCH) => Action::Watch,
        Some("--install") => Action::Install,
        Some(UPDATE) => Action::Update,
        Some(SETUP) => Action::Setup,
        None if args.is_empty() && outside_install_folder() => Action::Setup,
        Some(package::ADD) => Action::AddMenu,
        Some("--uninstall") => Action::Uninstall,
        _ => Action::View(args.first().cloned()),
    }
}

fn add_menu(args: &[OsString]) -> Result<()> {
    let (Some(package), Some(folder)) = (args.get(1), args.get(2)) else { anyhow::bail!("{} needs a package and a folder", package::ADD) };
    let result = package::add(package.as_ref(), folder.as_ref());
    if let Err(error) = &result {
        let _ = std::fs::write(package::error_file(Path::new(package)), format!("{error:#}"));
    }
    result
}

fn exit_on_error<T>(result: Result<T>) {
    if let Err(error) = result {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match route(&args, outside_install_folder) {
        Action::Serve => exit_on_error(serve()),
        Action::Watch => exit_on_error(watcher::run()),
        Action::Install => finish_setup(false),
        Action::Update => exit_on_error(set_up(false)),
        Action::Setup => finish_setup(true),
        Action::AddMenu => {
            if add_menu(&args).is_err() {
                std::process::exit(1);
            }
        }
        Action::Uninstall => report("FocusViewer could not be uninstalled", || uninstall(&Place::standard()?).map(|()| uninstalled())),
        Action::View(path) => {
            if let Err(error) = view(path) {
                tell_after(|| (Done { title: "FocusViewer could not open".into(), text: format!("{error:#}") }, false));
                std::process::exit(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::ffi::OsStringExt;
    use viewer::handlers::{LIBRARY, MENU_LIBRARY, PROGRAM};
    use viewer::install::Shared;
    use viewer::system::wide;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteTreeW, RegSetKeyValueW};

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    fn never() -> bool {
        panic!("the install folder only matters without arguments")
    }

    #[test]
    fn a_bundled_program_stages_its_libraries_only_when_they_are_missing() {
        let folder = std::env::temp_dir().join(format!("focusviewer-test-stage-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let program = folder.join(PROGRAM);
        std::fs::write(&program, "the program").unwrap();
        let staged = stage(&program, &folder).unwrap();
        if BUNDLED.is_empty() {
            assert_eq!(staged, None);
        } else {
            let staged = staged.unwrap();
            assert_eq!(std::fs::read(staged.join(PROGRAM)).unwrap(), b"the program");
            for (name, bytes) in BUNDLED {
                assert_eq!(std::fs::read(staged.join(name)).unwrap(), *bytes, "{name}");
                std::fs::write(folder.join(name), bytes).unwrap();
            }
            std::fs::remove_dir_all(&staged).unwrap();
            assert_eq!(stage(&program, &folder).unwrap(), None);
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn arguments_pick_the_action() {
        assert_eq!(route(&args(&["--thumbnails"]), never), Action::Serve);
        assert_eq!(route(&args(&[SERVE]), never), Action::Serve);
        assert_eq!(route(&args(&["--watch"]), never), Action::Watch);
        assert_eq!(route(&args(&["--install"]), never), Action::Install);
        assert_eq!(route(&args(&["--update"]), never), Action::Update);
        assert_eq!(route(&args(&["--setup"]), never), Action::Setup);
        assert_eq!(route(&args(&[SETUP]), never), Action::Setup);
        assert_eq!(route(&args(&["--uninstall"]), never), Action::Uninstall);
        assert_eq!(route(&args(&["--add-menu-package", "a.msix", "C:\\folder"]), never), Action::AddMenu);
        assert_eq!(route(&args(&[package::ADD]), never), Action::AddMenu);
        assert_eq!(route(&args(&["model.glb"]), never), Action::View(Some("model.glb".into())));
        assert_eq!(route(&args(&["C:\\models\\a b.obj", "--setup"]), never), Action::View(Some("C:\\models\\a b.obj".into())));
        assert_eq!(route(&args(&["--Setup"]), never), Action::View(Some("--Setup".into())));
        assert_eq!(route(&args(&["--install", "extra"]), never), Action::Install);
        assert_eq!(route(&args(&[""]), never), Action::View(Some("".into())));
    }

    #[test]
    fn no_arguments_open_setup_only_outside_the_install_folder() {
        assert_eq!(route(&[], || true), Action::Setup);
        assert_eq!(route(&[], || false), Action::View(None));
    }

    #[test]
    fn a_path_that_is_not_unicode_still_opens() {
        let odd = OsString::from_wide(&[0x61, 0xd800, 0x2e, 0x67, 0x6c, 0x62]);
        assert!(odd.to_str().is_none());
        assert_eq!(route(std::slice::from_ref(&odd), never), Action::View(Some(odd)));
    }

    #[test]
    fn the_install_folder_is_told_apart() {
        let here = Some(PathBuf::from("C:\\Users\\me\\AppData\\Local\\Programs\\FocusViewer"));
        assert!(!is_outside(here.clone(), here.clone()));
        assert!(is_outside(Some(PathBuf::from("C:\\Users\\me\\Downloads")), here.clone()));
        assert!(is_outside(Some(PathBuf::from("C:\\Users\\me\\Downloads")), None));
        assert!(!is_outside(None, here));
        assert!(!is_outside(None, None));
    }

    #[test]
    fn adding_the_menu_package_needs_a_package_and_a_folder() {
        for given in [args(&[package::ADD]), args(&[package::ADD, "a.msix"])] {
            let error = add_menu(&given).expect_err("missing arguments should fail");
            assert_eq!(error.to_string(), "--add-menu-package needs a package and a folder");
        }
    }

    struct Sandbox {
        base: PathBuf,
        from: PathBuf,
        place: Place,
    }

    impl Sandbox {
        fn new(name: &str) -> Self {
            let base = std::env::temp_dir().join(format!("focusviewer-test-main{name}-{}", std::process::id()));
            let from = base.join("from");
            std::fs::create_dir_all(&from).unwrap();
            std::fs::create_dir_all(base.join("start menu")).unwrap();
            for name in [PROGRAM, LIBRARY, MENU_LIBRARY].into_iter().chain(ui::runtime::FILES.iter().copied()) {
                let file = from.join(name);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, name).unwrap();
            }
            let place = Place { software: format!("Software\\FocusViewerTestMain{name}{}", std::process::id()), low_software: format!("Software\\AppDataLow\\Software\\FocusViewerTestMain{name}{}", std::process::id()), folder: base.join("to"), start_menu: base.join("start menu"), menu: false, watch: false, shared: Shared::User(format!("Software\\FocusViewerTestMain{name}{}\\Shared", std::process::id())) };
            Self { base, from, place }
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let key = wide(&self.place.software);
            let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr())) };
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn a_silent_install_uses_the_defaults_then_keeps_the_choices() {
        let sandbox = Sandbox::new("keeps");
        let (from, place) = (&sandbox.from, &sandbox.place);
        let defaults = install::defaults(place).unwrap();
        let done = set_up_in(from, place, false).unwrap().unwrap();
        assert_eq!(done.done.title, "FocusViewer is installed");
        assert_eq!(done.done.text, format!("Version {} is installed.\n\n{THUMBNAIL_CACHE}", env!("CARGO_PKG_VERSION")));
        assert!(!done.open_defaults);
        assert_eq!(install::current(place).unwrap(), Some(defaults));

        let mut fewer = install::current(place).unwrap().unwrap();
        fewer.thumbnails.retain(|extension| *extension != "glb");
        fewer.opening = vec!["obj", "stl"];
        fewer.classic_menu = false;
        install(from, place, &fewer).unwrap();
        let done = set_up_in(from, place, false).unwrap().unwrap();
        assert_eq!(done.done, Done { title: "FocusViewer settings are saved".into(), text: THUMBNAIL_CACHE.into() });
        std::fs::write(from.join(LIBRARY), "a newer build").unwrap();
        let done = set_up_in(from, place, false).unwrap().unwrap();
        assert_eq!(done.done, Done { title: "FocusViewer is updated".into(), text: format!("Version {} is installed, and your settings are kept.\n\n{THUMBNAIL_CACHE}", env!("CARGO_PKG_VERSION")) });
        let entry = wide(format!("{}\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\FocusViewer", place.software));
        let version = wide("99.0.0");
        assert!(unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(entry.as_ptr()), w!("DisplayVersion"), REG_SZ.0, Some(version.as_ptr() as _), version.len() as u32 * 2) }.is_ok());
        let done = set_up_in(from, place, false).unwrap().unwrap();
        assert_eq!(done.done, Done { title: "FocusViewer is downgraded".into(), text: format!("Version {} has replaced version 99.0.0, and your settings are kept.\n\n{THUMBNAIL_CACHE}", env!("CARGO_PKG_VERSION")) });
        assert_eq!(install::newer_version(place).unwrap(), None);
        assert_eq!(install::current(place).unwrap(), Some(fewer));
        uninstall(place).unwrap();
        assert_eq!(install::current(place).unwrap(), None);
    }

    #[test]
    fn a_first_install_says_which_defaults_the_user_must_change_and_later_ones_do_not() {
        let sandbox = Sandbox::new("elsewhere");
        let (from, place) = (&sandbox.from, &sandbox.place);
        for extension in ["stl", "obj"] {
            let key = wide(format!("{}\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\.{extension}\\UserChoice", place.software));
            let value: Vec<u8> = wide("Other.Viewer").iter().flat_map(|unit| unit.to_le_bytes()).collect();
            let result = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), w!("ProgId"), REG_SZ.0, Some(value.as_ptr() as _), value.len() as u32) };
            assert!(result.is_ok());
        }
        let done = set_up_in(from, place, false).unwrap().unwrap();
        assert!(done.open_defaults);
        assert_eq!(done.done.title, "FocusViewer is installed");
        assert_eq!(done.done.text, format!("Version {} is installed.\n\nYou picked another app to open .obj, .stl before, and Windows only lets you change that yourself. Default apps opens next so you can pick FocusViewer.\n\n{THUMBNAIL_CACHE}", env!("CARGO_PKG_VERSION")));
        std::fs::write(from.join(LIBRARY), "a newer build").unwrap();
        let done = set_up_in(from, place, false).unwrap().unwrap();
        assert!(!done.open_defaults, "an update with the same choices leaves Default apps closed");
        assert_eq!(done.done, Done { title: "FocusViewer is updated".into(), text: format!("Version {} is installed, and your settings are kept.\n\n{THUMBNAIL_CACHE}", env!("CARGO_PKG_VERSION")) });
        uninstall(place).unwrap();
    }
}
