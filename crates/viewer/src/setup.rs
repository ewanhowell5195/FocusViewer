use crate::install::Choices;
use crate::system::wide;
use anyhow::Result;
use focusviewer::formats::FORMATS;
use std::cell::RefCell;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{COLOR_BTNFACE, CreateFontIndirectW, DeleteObject, FW_SEMIBOLD, HBRUSH, HFONT, HGDIOBJ};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{BST_CHECKED, BST_UNCHECKED, CheckDlgButton, IsDlgButtonChecked};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, SystemParametersInfoForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

pub enum Outcome {
    Apply(Choices),
    Uninstall,
    Cancel,
}

pub struct Offer {
    pub installed: bool,
    pub update: bool,
    pub new_menu: Option<bool>,
}

pub const SETUP: &str = "--setup";
const TITLE: &str = "FocusViewer setup";
const THUMBNAILS: usize = 1000;
const OPENING: usize = 2000;
const CLASSIC: usize = 3001;
const NEW_MENU: usize = 3002;
const UNINSTALL: usize = 3003;
const UPDATES: usize = 3004;
const ALL_THUMBNAILS: usize = 4000;
const ALL_OPENING: usize = 4001;
const OK: usize = IDOK.0 as usize;
const CANCEL: usize = IDCANCEL.0 as usize;

thread_local! {
    static CHOSEN: RefCell<Option<Outcome>> = const { RefCell::new(None) };
}

fn checked(window: HWND, id: usize) -> bool {
    unsafe { IsDlgButtonChecked(window, id as i32) == BST_CHECKED.0 }
}

fn check(window: HWND, id: usize, on: bool) {
    let _ = unsafe { CheckDlgButton(window, id as i32, if on { BST_CHECKED } else { BST_UNCHECKED }) };
}

fn read(window: HWND) -> Choices {
    let pick = |first: usize| FORMATS.iter().enumerate().filter(|(index, _)| checked(window, first + index)).map(|(_, format)| format.extension).collect();
    Choices { thumbnails: pick(THUMBNAILS), opening: pick(OPENING), classic_menu: checked(window, CLASSIC), new_menu: checked(window, NEW_MENU), updates: checked(window, UPDATES) }
}

fn refresh_headers(window: HWND) {
    for (header, first) in [(ALL_THUMBNAILS, THUMBNAILS), (ALL_OPENING, OPENING)] {
        check(window, header, (0..FORMATS.len()).all(|index| checked(window, first + index)));
    }
}

fn describe(extension: &str) -> Option<&'static str> {
    Some(match extension {
        "glb" => "glTF model, binary",
        "gltf" => "glTF model",
        "fbx" => "Autodesk FBX model",
        "obj" => "Wavefront OBJ model",
        "mtl" => "OBJ materials",
        "stl" => "STL model, usually for 3D printing",
        "ply" => "Stanford PLY model or point cloud",
        "dae" => "COLLADA model",
        "3mf" => "3D Manufacturing Format model",
        "3ds" => "3D Studio model",
        "off" => "Object File Format model",
        "usd" => "Pixar USD scene",
        "usda" => "Pixar USD scene, text",
        "usdc" => "Pixar USD scene, binary",
        "usdz" => "Pixar USD package, used for Apple AR",
        "vox" => "MagicaVoxel model",
        "bbmodel" => "Blockbench project",
        "json" => "Minecraft Java model, blockstate or item definition, or Bedrock geometry",
        "jem" => "OptiFine entity model",
        "jpm" => "OptiFine entity part",
        _ => return None,
    })
}

fn finish(window: HWND, outcome: Outcome) {
    CHOSEN.with_borrow_mut(|chosen| *chosen = Some(outcome));
    let _ = unsafe { DestroyWindow(window) };
}

unsafe extern "system" fn procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_COMMAND => {
            match wparam.0 & 0xffff {
                OK => finish(window, Outcome::Apply(read(window))),
                CANCEL => finish(window, Outcome::Cancel),
                UNINSTALL => {
                    let sure = unsafe { MessageBoxW(Some(window), w!("Uninstall FocusViewer?"), w!("FocusViewer"), MB_YESNO | MB_ICONQUESTION) };
                    if sure == IDYES {
                        finish(window, Outcome::Uninstall);
                    }
                }
                id @ (ALL_THUMBNAILS | ALL_OPENING) => {
                    let first = if id == ALL_THUMBNAILS { THUMBNAILS } else { OPENING };
                    let on = checked(window, id);
                    for index in 0..FORMATS.len() {
                        check(window, first + index, on);
                    }
                }
                id if (THUMBNAILS..THUMBNAILS + FORMATS.len()).contains(&id) || (OPENING..OPENING + FORMATS.len()).contains(&id) => refresh_headers(window),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            finish(window, Outcome::Cancel);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

struct Layout {
    window: HWND,
    dpi: u32,
    font: HFONT,
    bold: HFONT,
}

impl Layout {
    fn scale(&self, value: i32) -> i32 {
        value * self.dpi as i32 / 96
    }

    fn add(&self, class: PCWSTR, text: &str, style: WINDOW_STYLE, id: usize, place: [i32; 4], bold: bool) -> Result<HWND> {
        let text = wide(text);
        let [x, y, width, height] = place.map(|value| self.scale(value));
        let control = unsafe { CreateWindowExW(WINDOW_EX_STYLE::default(), class, PCWSTR(text.as_ptr()), WS_CHILD | WS_VISIBLE | style, x, y, width, height, Some(self.window), Some(HMENU(id as _)), Some(GetModuleHandleW(None)?.into()), None)? };
        unsafe { SendMessageW(control, WM_SETFONT, Some(WPARAM(if bold { self.bold.0 } else { self.font.0 } as usize)), Some(LPARAM(1))) };
        Ok(control)
    }

    fn check_box(&self, text: &str, id: usize, place: [i32; 4], on: bool) -> Result<()> {
        self.add(w!("BUTTON"), text, WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32), id, place, false)?;
        check(self.window, id, on);
        Ok(())
    }

    fn header_box(&self, text: &str, id: usize, place: [i32; 4]) -> Result<()> {
        self.add(w!("BUTTON"), text, WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32), id, place, true)?;
        Ok(())
    }

    fn button(&self, text: &str, id: usize, place: [i32; 4], default: bool) -> Result<HWND> {
        let style = if default { BS_DEFPUSHBUTTON } else { BS_PUSHBUTTON };
        self.add(w!("BUTTON"), text, WS_TABSTOP | WINDOW_STYLE(style as u32), id, place, false)
    }

    fn formats(&self, top: i32, choices: &Choices) -> Result<i32> {
        self.add(w!("STATIC"), "Format", WINDOW_STYLE::default(), 0, [FORMAT_X, top + 3, DESCRIPTION_X - FORMAT_X, 20], true)?;
        self.add(w!("STATIC"), "Description", WINDOW_STYLE::default(), 0, [DESCRIPTION_X, top + 3, THUMBNAILS_X - DESCRIPTION_X, 20], true)?;
        self.header_box("Thumbnails", ALL_THUMBNAILS, [THUMBNAILS_X, top, OPENING_X - THUMBNAILS_X, 22])?;
        self.header_box("Opening", ALL_OPENING, [OPENING_X, top, WIDTH - 16 - OPENING_X, 22])?;
        self.add(w!("STATIC"), "", WINDOW_STYLE(windows::Win32::System::SystemServices::SS_ETCHEDHORZ.0), 0, [16, top + 26, WIDTH - 32, 2], false)?;
        let mut row = top + 32;
        for (index, format) in FORMATS.iter().enumerate() {
            self.add(w!("STATIC"), &format!(".{}", format.extension), WINDOW_STYLE::default(), 0, [FORMAT_X, row + 3, DESCRIPTION_X - FORMAT_X, 20], false)?;
            self.add(w!("STATIC"), describe(format.extension).unwrap_or_default(), WINDOW_STYLE::default(), 0, [DESCRIPTION_X, row + 3, THUMBNAILS_X - DESCRIPTION_X - 8, 20], false)?;
            self.check_box("", THUMBNAILS + index, [THUMBNAILS_X, row, 22, 22], choices.thumbnails.contains(&format.extension))?;
            self.check_box("", OPENING + index, [OPENING_X, row, 22, 22], choices.opening.contains(&format.extension))?;
            row += ROW;
        }
        refresh_headers(self.window);
        self.add(w!("STATIC"), "Thumbnails covers the preview pane too. Opening makes FocusViewer the app that opens the file.", WINDOW_STYLE::default(), 0, [16, row + 6, WIDTH - 32, 20], false)?;
        Ok(row + 6 + 20 + 16)
    }
}

const WIDTH: i32 = 560;
const ROW: i32 = 22;
const FORMAT_X: i32 = 16;
const DESCRIPTION_X: i32 = 92;
const THUMBNAILS_X: i32 = 376;
const OPENING_X: i32 = 472;

pub fn ask(choices: &Choices, offer: &Offer) -> Result<Outcome> {
    let class = w!("FocusViewerSetup");
    let instance = unsafe { GetModuleHandleW(None)? };
    let dpi = unsafe { GetDpiForSystem() };
    unsafe {
        let description = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(procedure),
            hInstance: instance.into(),
            hIcon: LoadIconW(Some(instance.into()), PCWSTR(1 as _)).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as _),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&description);
    }

    let mut metrics = NONCLIENTMETRICSW { cbSize: size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
    unsafe { SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS.0, metrics.cbSize, Some(&mut metrics as *mut _ as _), 0, dpi)? };
    let font = unsafe { CreateFontIndirectW(&metrics.lfMessageFont) };
    metrics.lfMessageFont.lfWeight = FW_SEMIBOLD.0 as i32;
    let bold = unsafe { CreateFontIndirectW(&metrics.lfMessageFont) };

    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let title = wide(TITLE);
    let window = unsafe { CreateWindowExW(WS_EX_CONTROLPARENT, class, PCWSTR(title.as_ptr()), style, CW_USEDEFAULT, CW_USEDEFAULT, 100, 100, None, None, Some(instance.into()), None)? };
    let layout = Layout { window, dpi, font, bold };

    let mut top = layout.formats(12, choices)?;
    layout.add(w!("STATIC"), "Context menu", WINDOW_STYLE::default(), 0, [16, top + 4, 260, 20], true)?;
    top += 30;
    layout.check_box("Preview with FocusViewer in the classic menu", CLASSIC, [16, top, WIDTH - 32, 22], choices.classic_menu)?;
    top += 24;
    if let Some(needs_admin) = offer.new_menu {
        let text = if needs_admin { "Preview with FocusViewer in the Windows 11 menu (asks for admin approval)" } else { "Preview with FocusViewer in the Windows 11 menu" };
        layout.check_box(text, NEW_MENU, [16, top, WIDTH - 32, 22], choices.new_menu)?;
        top += 24;
    }
    layout.add(w!("STATIC"), "Updates", WINDOW_STYLE::default(), 0, [16, top + 12, 260, 20], true)?;
    top += 38;
    layout.check_box("Install new versions automatically", UPDATES, [16, top, WIDTH - 32, 22], choices.updates)?;
    top += 24;
    top += 16;
    if offer.installed {
        layout.button("Uninstall", UNINSTALL, [16, top, 88, 28], false)?;
    }
    let apply_text = match (offer.update, offer.installed) {
        (true, _) => "Update",
        (false, true) => "Save",
        (false, false) => "Install",
    };
    let apply = layout.button(apply_text, OK, [WIDTH - 16 - 88 - 8 - 88, top, 88, 28], true)?;
    layout.button("Cancel", CANCEL, [WIDTH - 16 - 88, top, 88, 28], false)?;
    let height = top + 28 + 16;

    unsafe {
        let mut frame = RECT { left: 0, top: 0, right: layout.scale(WIDTH), bottom: layout.scale(height) };
        AdjustWindowRectExForDpi(&mut frame, style, false, WS_EX_CONTROLPARENT, dpi)?;
        let (width, height) = (frame.right - frame.left, frame.bottom - frame.top);
        let mut area = RECT::default();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut area as *mut _ as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0))?;
        let (x, y) = (area.left + (area.right - area.left - width) / 2, area.top + (area.bottom - area.top - height) / 2);
        SetWindowPos(window, None, x, y, width, height, SWP_NOZORDER)?;
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetFocus(Some(apply));
    }

    CHOSEN.with_borrow_mut(|chosen| *chosen = None);
    let mut message = MSG::default();
    while unsafe { IsWindow(Some(window)).as_bool() && GetMessageW(&mut message, None, 0, 0).0 > 0 } {
        unsafe {
            if !IsDialogMessageW(window, &message).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    unsafe {
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteObject(HGDIOBJ(bold.0));
    }
    Ok(CHOSEN.with_borrow_mut(|chosen| chosen.take()).unwrap_or(Outcome::Cancel))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::tests::{isolate, window_text};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::core::BOOL;
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};

    struct Dialog {
        thread: u32,
        window: HWND,
        asking: Option<JoinHandle<Outcome>>,
    }

    impl Drop for Dialog {
        fn drop(&mut self) {
            if self.asking.as_ref().is_some_and(|asking| !asking.is_finished()) {
                let _ = unsafe { PostMessageW(Some(self.window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
        }
    }

    fn all() -> Vec<&'static str> {
        FORMATS.iter().map(|format| format.extension).collect()
    }

    fn some() -> Choices {
        Choices { thumbnails: vec!["glb", "obj", "stl", "jpm"], opening: vec!["gltf", "fbx"], classic_menu: false, new_menu: true, updates: true }
    }

    fn find(thread: u32, class: &str) -> Option<HWND> {
        struct Search {
            class: String,
            found: Option<HWND>,
        }
        unsafe extern "system" fn visit(window: HWND, data: LPARAM) -> BOOL {
            let search = unsafe { &mut *(data.0 as *mut Search) };
            let mut name = [0u16; 64];
            let length = unsafe { GetClassNameW(window, &mut name) };
            if String::from_utf16_lossy(&name[..length as usize]) == search.class && unsafe { IsWindowVisible(window) }.as_bool() {
                search.found = Some(window);
                return false.into();
            }
            true.into()
        }
        let mut search = Search { class: class.into(), found: None };
        let _ = unsafe { EnumThreadWindows(thread, Some(visit), LPARAM(&mut search as *mut Search as isize)) };
        search.found
    }

    fn wait_for(thread: u32, class: &str) -> HWND {
        let start = Instant::now();
        loop {
            if let Some(window) = find(thread, class) {
                return window;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "no {class} window appeared");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn open(choices: Choices, offer: Offer) -> Dialog {
        let (send, receive) = std::sync::mpsc::channel();
        let asking = std::thread::spawn(move || {
            isolate();
            send.send(unsafe { GetCurrentThreadId() }).unwrap();
            ask(&choices, &offer).unwrap()
        });
        let thread = receive.recv().unwrap();
        let window = wait_for(thread, "FocusViewerSetup");
        Dialog { thread, window, asking: Some(asking) }
    }

    impl Dialog {
        fn control(&self, id: usize) -> Option<HWND> {
            unsafe { GetDlgItem(Some(self.window), id as i32) }.ok()
        }

        fn text(&self, id: usize) -> Option<String> {
            self.control(id).map(window_text)
        }

        fn ticked(&self, id: usize) -> bool {
            assert!(self.control(id).is_some(), "control {id} is missing");
            checked(self.window, id)
        }

        fn shown(&self) -> Choices {
            read(self.window)
        }

        fn command(&self, id: usize) {
            unsafe { SendMessageW(self.window, WM_COMMAND, Some(WPARAM(id)), Some(LPARAM(0))) };
        }

        fn click(&self, id: usize) {
            let control = self.control(id).unwrap();
            unsafe { SendMessageW(control, BM_CLICK, None, None) };
        }

        fn post(&self, message: u32, wparam: usize) {
            unsafe { PostMessageW(Some(self.window), message, WPARAM(wparam), LPARAM(0)) }.unwrap();
        }

        fn outcome(mut self) -> Outcome {
            let asking = self.asking.take().unwrap();
            let start = Instant::now();
            while !asking.is_finished() {
                assert!(start.elapsed() < Duration::from_secs(10), "the setup window did not close");
                std::thread::sleep(Duration::from_millis(10));
            }
            asking.join().unwrap()
        }

        fn answer(&self, button: MESSAGEBOX_RESULT) {
            let question = wait_for(self.thread, "#32770");
            let static_text = unsafe { GetDlgItem(Some(question), 0xffff) }.unwrap();
            assert_eq!(window_text(static_text), "Uninstall FocusViewer?");
            let target = unsafe { GetDlgItem(Some(question), button.0) }.unwrap();
            unsafe { PostMessageW(Some(question), WM_COMMAND, WPARAM(button.0 as usize), LPARAM(target.0 as isize)) }.unwrap();
            let start = Instant::now();
            while unsafe { IsWindow(Some(question)) }.as_bool() {
                assert!(start.elapsed() < Duration::from_secs(10), "the question did not close");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    fn applied(outcome: Outcome) -> Choices {
        match outcome {
            Outcome::Apply(choices) => choices,
            Outcome::Uninstall => panic!("expected Apply, got Uninstall"),
            Outcome::Cancel => panic!("expected Apply, got Cancel"),
        }
    }

    #[test]
    fn updates_can_be_turned_off() {
        let dialog = open(some(), Offer { installed: true, update: false, new_menu: Some(false) });
        dialog.click(UPDATES);
        dialog.post(WM_COMMAND, OK);
        assert_eq!(applied(dialog.outcome()), Choices { updates: false, ..some() });
    }

    #[test]
    fn shows_the_given_choices_and_installs_them() {
        let dialog = open(some(), Offer { installed: false, update: false, new_menu: Some(false) });
        for (index, format) in FORMATS.iter().enumerate() {
            assert_eq!(dialog.ticked(THUMBNAILS + index), some().thumbnails.contains(&format.extension), "{}", format.extension);
            assert_eq!(dialog.ticked(OPENING + index), some().opening.contains(&format.extension), "{}", format.extension);
        }
        assert!(dialog.control(THUMBNAILS + FORMATS.len()).is_none());
        assert!(dialog.control(OPENING + FORMATS.len()).is_none());
        assert!(!dialog.ticked(CLASSIC));
        assert!(dialog.ticked(NEW_MENU));
        assert_eq!(dialog.text(CLASSIC).as_deref(), Some("Preview with FocusViewer in the classic menu"));
        assert_eq!(dialog.text(NEW_MENU).as_deref(), Some("Preview with FocusViewer in the Windows 11 menu"));
        assert!(dialog.ticked(UPDATES));
        assert_eq!(dialog.text(UPDATES).as_deref(), Some("Install new versions automatically"));
        assert_eq!(dialog.text(OK).as_deref(), Some("Install"));
        assert_eq!(dialog.text(CANCEL).as_deref(), Some("Cancel"));
        assert_eq!(dialog.text(ALL_THUMBNAILS).as_deref(), Some("Thumbnails"));
        assert_eq!(dialog.text(ALL_OPENING).as_deref(), Some("Opening"));
        assert!(!dialog.ticked(ALL_THUMBNAILS) && !dialog.ticked(ALL_OPENING));
        assert!(dialog.control(UNINSTALL).is_none());
        assert_eq!(window_text(dialog.window), TITLE);
        assert_eq!(dialog.shown(), some());
        dialog.post(WM_COMMAND, OK);
        assert_eq!(applied(dialog.outcome()), some());
    }

    #[test]
    fn every_choice_can_start_ticked_or_unticked() {
        let full = Choices { thumbnails: all(), opening: all(), classic_menu: true, new_menu: true, updates: true };
        let dialog = open(full.clone(), Offer { installed: true, update: false, new_menu: Some(false) });
        assert_eq!(dialog.shown(), full);
        dialog.post(WM_COMMAND, OK);
        assert_eq!(applied(dialog.outcome()), full);

        let empty = Choices { thumbnails: Vec::new(), opening: Vec::new(), classic_menu: false, new_menu: false, updates: true };
        let dialog = open(empty.clone(), Offer { installed: true, update: false, new_menu: Some(false) });
        assert_eq!(dialog.shown(), empty);
        dialog.post(WM_COMMAND, OK);
        assert_eq!(applied(dialog.outcome()), empty);
    }

    #[test]
    fn column_headers_tick_and_clear_only_their_own_column() {
        let dialog = open(some(), Offer { installed: false, update: false, new_menu: Some(false) });
        dialog.click(ALL_THUMBNAILS);
        assert_eq!(dialog.shown(), Choices { thumbnails: all(), ..some() });
        assert!(dialog.ticked(ALL_THUMBNAILS) && !dialog.ticked(ALL_OPENING));
        dialog.click(ALL_THUMBNAILS);
        assert_eq!(dialog.shown(), Choices { thumbnails: Vec::new(), ..some() });
        dialog.click(ALL_OPENING);
        assert_eq!(dialog.shown(), Choices { thumbnails: Vec::new(), opening: all(), ..some() });
        dialog.click(OPENING);
        assert!(!dialog.ticked(ALL_OPENING), "a cleared row clears its header");
        dialog.click(OPENING);
        assert!(dialog.ticked(ALL_OPENING), "ticking the last row ticks its header");
        dialog.click(ALL_OPENING);
        dialog.click(ALL_THUMBNAILS);
        assert_eq!(dialog.shown(), Choices { thumbnails: all(), opening: Vec::new(), ..some() });
        dialog.post(WM_COMMAND, OK);
        assert_eq!(applied(dialog.outcome()), Choices { thumbnails: all(), opening: Vec::new(), ..some() });
    }

    #[test]
    fn every_format_has_a_description() {
        for format in &FORMATS {
            assert!(describe(format.extension).is_some(), "{}", format.extension);
        }
    }

    #[test]
    fn clicked_boxes_are_what_gets_applied() {
        let dialog = open(some(), Offer { installed: false, update: false, new_menu: Some(true) });
        let index = |extension: &str| FORMATS.iter().position(|format| format.extension == extension).unwrap();
        dialog.click(CLASSIC);
        dialog.click(NEW_MENU);
        dialog.click(THUMBNAILS + index("glb"));
        dialog.click(THUMBNAILS + index("ply"));
        dialog.click(OPENING + index("fbx"));
        dialog.click(OPENING + index("usdz"));
        let expected = Choices { thumbnails: vec!["obj", "stl", "ply", "jpm"], opening: vec!["gltf", "usdz"], classic_menu: true, new_menu: false, updates: true };
        assert_eq!(dialog.shown(), expected);
        dialog.post(WM_COMMAND, OK);
        assert_eq!(applied(dialog.outcome()), expected);
    }

    #[test]
    fn the_windows_11_box_asks_for_admin_only_when_it_has_to() {
        let dialog = open(some(), Offer { installed: false, update: false, new_menu: Some(true) });
        assert_eq!(dialog.text(NEW_MENU).as_deref(), Some("Preview with FocusViewer in the Windows 11 menu (asks for admin approval)"));
        assert!(dialog.ticked(NEW_MENU));
        dialog.post(WM_COMMAND, OK);
        assert!(applied(dialog.outcome()).new_menu);
    }

    #[test]
    fn the_windows_11_box_is_missing_where_it_is_unsupported() {
        let dialog = open(some(), Offer { installed: false, update: false, new_menu: None });
        assert!(dialog.control(NEW_MENU).is_none());
        assert!(dialog.control(CLASSIC).is_some());
        dialog.post(WM_COMMAND, OK);
        assert_eq!(applied(dialog.outcome()), Choices { new_menu: false, ..some() });
    }

    #[test]
    fn an_installed_copy_offers_save_and_uninstall() {
        let dialog = open(some(), Offer { installed: true, update: false, new_menu: Some(false) });
        assert_eq!(dialog.text(OK).as_deref(), Some("Save"));
        assert_eq!(dialog.text(UNINSTALL).as_deref(), Some("Uninstall"));
        dialog.post(WM_COMMAND, OK);
        assert_eq!(applied(dialog.outcome()), some());
    }

    #[test]
    fn a_new_build_offers_update_and_uninstall() {
        let dialog = open(some(), Offer { installed: true, update: true, new_menu: Some(false) });
        assert_eq!(dialog.text(OK).as_deref(), Some("Update"));
        assert_eq!(dialog.text(UNINSTALL).as_deref(), Some("Uninstall"));
        dialog.post(WM_COMMAND, OK);
        assert_eq!(applied(dialog.outcome()), some());
    }

    #[test]
    fn cancel_closing_and_escape_change_nothing() {
        for (message, wparam) in [(WM_COMMAND, CANCEL), (WM_CLOSE, 0), (WM_KEYDOWN, VK_ESCAPE.0 as usize)] {
            let dialog = open(some(), Offer { installed: true, update: false, new_menu: Some(false) });
            dialog.command(ALL_THUMBNAILS);
            dialog.click(CLASSIC);
            dialog.post(message, wparam);
            assert!(matches!(dialog.outcome(), Outcome::Cancel), "message {message:#x}");
        }
    }

    #[test]
    fn enter_applies() {
        let dialog = open(some(), Offer { installed: false, update: false, new_menu: Some(false) });
        dialog.post(WM_KEYDOWN, VK_RETURN.0 as usize);
        assert_eq!(applied(dialog.outcome()), some());
    }

    #[test]
    fn uninstall_asks_first() {
        let dialog = open(some(), Offer { installed: true, update: false, new_menu: Some(false) });
        dialog.post(WM_COMMAND, UNINSTALL);
        dialog.answer(IDNO);
        assert!(unsafe { IsWindow(Some(dialog.window)) }.as_bool());
        assert!(dialog.asking.as_ref().is_some_and(|asking| !asking.is_finished()));
        assert_eq!(dialog.shown(), some());
        dialog.post(WM_COMMAND, UNINSTALL);
        dialog.answer(IDYES);
        assert!(matches!(dialog.outcome(), Outcome::Uninstall));
    }
}
