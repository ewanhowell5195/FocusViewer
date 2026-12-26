use crate::json::{self, Json};
use crate::json_view::TextView;
use crate::overlay::{Button, Look, Note, Place};
use crate::screen::{Screen, device_lost};
use crate::setup::SETUP;
use crate::system::{self, point};
use crate::{install, update};
use crate::watch::Watch;
use anyhow::{Result, anyhow};
use glam::{Vec2, Vec3};
use focusviewer::camera::{Camera, FOV, View, box_radius};
use focusviewer::disk::Input;
use focusviewer::image::IMAGES;
use focusviewer::picture::{Picture, Shot, meta_path};
use focusviewer::render::{Background, Canvas, Model, Options, Quality, Renderer, Wire, Wireframe};
use focusviewer::scene::{Load, Scene};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::f32::consts::{PI, TAU};
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use ui::changes::Decision;
use ui::menu::{self as flyout, Mark};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleHandleExW};
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_SHIFT};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DragAcceptFiles, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, w};

const ARRIVED: u32 = WM_APP + 1;
const CHANGED: u32 = WM_APP + 2;
const BACKDROP: u32 = WM_APP + 3;
const CLASS: PCWSTR = w!("FocusViewerView");
const SAMPLES: u32 = 16;
const SHADOW_BUDGET: usize = 40_000_000;
const SHADOW_BUDGET_SOFTWARE: usize = 2_000_000;
const GLIDE: f32 = 0.22;
const WHEEL: f32 = 2.0;
const LABEL: f32 = 22.0;
const FRAME: f32 = 12.0;
const DOLLY: f32 = 0.01;
const BUTTONS: [(Command, &str); 2] = [(Command::Open, "Open a model"), (Command::Settings, "Settings")];
const BUTTON_WIDTH: f32 = 128.0;
const BUTTON_HEIGHT: f32 = 32.0;
const BUTTON_GAP: f32 = 8.0;
const DROP_TEXT: &str = "or drop a 3D model here";
const CLICK_SLACK: i32 = 4;
const OCCLUDED_WAIT: u32 = 200;
const MENU_FRAME: u32 = 16;
const PAINT_TIMER: usize = 1;
const NEWS_TIMER: usize = 3;
const NEWS_TIME: u32 = 12_000;
const MAX_PROBLEMS: usize = 4;

const DARK: Background = Background { inner: [0.085, 0.088, 0.095], outer: [0.024, 0.025, 0.028] };
const LIGHT: Background = Background { inner: [0.86, 0.87, 0.89], outer: [0.52, 0.53, 0.56] };
const EXPLORER_DARK: COLORREF = COLORREF(0x191919);
const EXPLORER_LIGHT: COLORREF = COLORREF(0xffffff);

#[derive(Clone)]
pub enum Source {
    File(PathBuf),
    Bytes(Arc<Vec<u8>>),
}

type Device = OnceLock<Option<ID3D11Device>>;

enum Loaded {
    Scene(Box<Scene>),
    Picture(Box<Picture>),
}

impl Source {
    fn image(&self) -> Option<&Path> {
        let Source::File(path) = self else { return None };
        path.extension().is_some_and(|extension| IMAGES.iter().any(|image| extension.eq_ignore_ascii_case(image))).then_some(path)
    }

    fn load(&self, swatches: bool, device: &Device) -> Result<Loaded> {
        match self.image() {
            Some(path) => Picture::open(path).map(|picture| Loaded::Picture(Box::new(picture))),
            None => self.scene(Load { swatches, device: Some(&|| device.wait().clone()), ..Default::default() }).map(|scene| Loaded::Scene(Box::new(scene))),
        }
    }

    fn scene(&self, load: Load) -> Result<Scene> {
        match self {
            Source::File(path) => Scene::open_as(path, load),
            Source::Bytes(bytes) => Scene::load(Input::Memory(bytes.to_vec()), None, load),
        }
    }
}

enum Arrival {
    Device(Result<Box<Renderer>>),
    Loaded(u32, Result<Loaded>),
    Found(Result<Option<update::Release>>),
    Updated(Result<String>),
    Cleared(Result<()>),
}

enum Question {
    Update(update::Release),
    ClearThumbnails(String),
}

struct Parcel(Arrival);

unsafe impl Send for Parcel {}

struct Spare(Renderer);

unsafe impl Send for Spare {}

#[cfg(not(test))]
static SPARE: std::sync::Mutex<Option<Spare>> = std::sync::Mutex::new(None);

#[cfg(test)]
thread_local! {
    static SPARE: RefCell<Option<Spare>> = const { RefCell::new(None) };
}

fn park(renderer: Renderer) {
    #[cfg(not(test))]
    {
        *SPARE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Spare(renderer));
    }
    #[cfg(test)]
    SPARE.set(Some(Spare(renderer)));
}

fn unpark() -> Option<Renderer> {
    #[cfg(not(test))]
    let spare = SPARE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    #[cfg(test)]
    let spare = SPARE.take();
    spare.map(|Spare(renderer)| renderer).filter(|renderer| !device_lost(renderer))
}

#[derive(Clone, Copy, PartialEq)]
enum Command {
    Open,
    Previous,
    Next,
    Reload,
    Reset,
    Play,
    NextClip,
    Floor,
    Wireframe,
    Invert,
    Materials,
    Wider,
    Narrower,
    Background,
    Info,
    Copy,
    Fullscreen,
    Settings,
    Close,
}

struct Entry {
    command: Command,
    label: &'static str,
    shortcut: &'static str,
    key: VIRTUAL_KEY,
    ctrl: bool,
    window_only: bool,
    starts_group: bool,
    in_menu: bool,
}

const fn entry(command: Command, label: &'static str, shortcut: &'static str, key: VIRTUAL_KEY) -> Entry {
    Entry { command, label, shortcut, key, ctrl: false, window_only: false, starts_group: false, in_menu: true }
}

const ENTRIES: [Entry; 19] = [
    Entry { ctrl: true, window_only: true, ..entry(Command::Open, "Open...", "Ctrl+O", VK_O) },
    Entry { window_only: true, ..entry(Command::Previous, "Previous model in folder", "Left", VK_LEFT) },
    Entry { window_only: true, ..entry(Command::Next, "Next model in folder", "Right", VK_RIGHT) },
    Entry { window_only: true, ..entry(Command::Reload, "Reload", "F5", VK_F5) },
    Entry { starts_group: true, ..entry(Command::Reset, "Reset view", "R", VK_R) },
    entry(Command::Play, "Play animation", "Space", VK_SPACE),
    entry(Command::NextClip, "Next animation", "N", VK_N),
    Entry { starts_group: true, ..entry(Command::Floor, "Floor shadow", "G", VK_G) },
    entry(Command::Wireframe, "Wireframe", "W", VK_W),
    entry(Command::Invert, "Invert faces", "F", VK_F),
    entry(Command::Materials, "Materials", "M", VK_M),
    entry(Command::Wider, "FOV", "[ and ]", VK_OEM_6),
    Entry { in_menu: false, ..entry(Command::Narrower, "Narrower FOV", "[", VK_OEM_4) },
    entry(Command::Background, "Light background", "B", VK_B),
    entry(Command::Info, "Details", "I", VK_I),
    Entry { ctrl: true, starts_group: true, ..entry(Command::Copy, "Copy image", "Ctrl+C", VK_C) },
    Entry { window_only: true, ..entry(Command::Fullscreen, "Full screen", "F11", VK_F11) },
    Entry { ctrl: true, window_only: true, ..entry(Command::Settings, "Settings...", "Ctrl+,", VK_OEM_COMMA) },
    Entry { window_only: true, ..entry(Command::Close, "Close", "Esc", VK_ESCAPE) },
];

const WIRES: [(Option<Wire>, &str); 4] = [(None, "Off"), (Some(Wire::Front), "Front only"), (Some(Wire::Through), "See through"), (Some(Wire::Alone), "Lines only")];
const WIRE_ITEMS: usize = 100;
const FIELDS: [(f32, &str); 8] = [(0.0, "Orthographic"), (15.0, "15°"), (30.0, "30°"), (45.0, "45°"), (60.0, "60°"), (90.0, "90°"), (120.0, "120°"), (150.0, "150°")];
const FIELD_ITEMS: usize = 300;
const HINT_TIME: u32 = 1500;
const WIRE_TOGGLE: usize = 200;
const MATERIAL_ITEMS: usize = 400;

#[derive(Clone, Copy, PartialEq)]
enum Grip {
    Orbit,
    Pan,
    Dolly,
}

struct Drag {
    grip: Grip,
    button: u32,
    start: (i32, i32),
    last: (i32, i32),
    moved: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Keep {
    Nothing,
    Stance,
    View,
}

struct Stance {
    offset: Vec3,
    zoom: f32,
}

struct Glide {
    from: Camera,
    to: Camera,
    start: Instant,
}

struct Shown {
    scene: Box<Scene>,
    model: Model,
    names: Vec<String>,
    vertices: usize,
    clip: usize,
    time: f32,
    flipped: f32,
    playing: bool,
}

struct Painted {
    picture: Box<Picture>,
    canvas: Canvas,
    drawn: Option<Shot>,
    playing: bool,
}

pub struct Viewer {
    window: HWND,
    embedded: bool,
    sender: Sender<Parcel>,
    receiver: Receiver<Parcel>,
    screen: Option<Screen>,
    waiting: Option<Loaded>,
    shown: Option<Shown>,
    painted: Option<Painted>,
    source: Option<Source>,
    load: u32,
    loading: bool,
    failure: Option<String>,
    lost_at: Option<Instant>,
    in_menu: bool,
    camera: Camera,
    untouched: bool,
    keep: Keep,
    stance: Stance,
    glide: Option<Glide>,
    drag: Option<Drag>,
    hot: Option<Command>,
    pressed: Option<Command>,
    sample: u32,
    ticked: Instant,
    dark: bool,
    backdrop: Option<COLORREF>,
    floor: bool,
    wireframe: Option<Wire>,
    wire: Wire,
    invert: bool,
    materials: bool,
    device: Arc<Device>,
    hidden: BTreeSet<String>,
    info: bool,
    windowed: Option<WINDOWPLACEMENT>,
    watch: Option<Watch>,
    text: Option<TextView>,
    news: Option<String>,
}

fn listed_names(scene: &Scene) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for material in scene.batches.iter().map(|batch| batch.material).collect::<BTreeSet<usize>>() {
        if !names.contains(&scene.names[material]) {
            names.push(scene.names[material].clone());
        }
    }
    names
}

fn hidden_flags(names: &[String], hidden: &BTreeSet<String>) -> Vec<bool> {
    names.iter().map(|name| hidden.contains(name)).collect()
}

fn srgb(value: f32) -> f32 {
    if value <= 0.0031308 { value * 12.92 } else { 1.055 * value.powf(1.0 / 2.4) - 0.055 }
}

fn is_dark(color: COLORREF) -> bool {
    let [red, green, blue, _] = color.0.to_le_bytes();
    red as u32 * 3 + green as u32 * 6 + (blue as u32) < 1280
}

fn picture_size(picture: &Picture) -> String {
    format!("{} x {} pixels", picture.width, picture.height)
}

fn framed(size: (u32, u32), picture: (u32, u32), margin: f32) -> [f32; 4] {
    let [across, down] = [size.0, size.1].map(|side| (side as f32 - margin * 2.0).max(1.0));
    let scale = (across / picture.0 as f32).min(down / picture.1 as f32);
    let [width, height] = [picture.0, picture.1].map(|side| (side as f32 * scale).round().max(1.0));
    [((size.0 as f32 - width) / 2.0).round(), ((size.1 as f32 - height) / 2.0).round(), width, height]
}

fn grouped(value: usize) -> String {
    let digits = value.to_string();
    digits.char_indices().flat_map(|(at, digit)| [(at > 0 && (digits.len() - at).is_multiple_of(3)).then_some(','), Some(digit)]).flatten().collect()
}

fn counted(value: usize, one: &str, many: &str) -> String {
    format!("{} {}", grouped(value), if value == 1 { one } else { many })
}

pub(crate) fn instance() -> windows::Win32::Foundation::HMODULE {
    let mut module = Default::default();
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    unsafe { GetModuleHandleExW(flags, PCWSTR(instance as *const () as *const u16), &mut module) }.expect("this module has no handle");
    module
}

fn client_size(window: HWND) -> (u32, u32) {
    let mut rect = RECT::default();
    let _ = unsafe { GetClientRect(window, &mut rect) };
    (rect.right.max(0) as u32, rect.bottom.max(0) as u32)
}

#[cfg(not(test))]
mod outside {
    use anyhow::Result;
    use focusviewer::gpu::Gpu;
    use std::cell::{Cell, RefCell};
    use ui::changes::{Decision, PutOff};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
    use windows::Win32::UI::WindowsAndMessaging::{CallNextHookEx, DestroyMenu, EndMenu, HMENU, MSG, MSGF_MENU, MenuItemFromPoint, SetWindowsHookExW, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, UnhookWindowsHookEx, WH_MSGFILTER, WM_LBUTTONUP};

    pub use crate::system::{ask_for_model, copy_image};

    pub fn device() -> Result<Gpu> {
        Gpu::hardware()
    }

    pub fn spawn(command: &mut std::process::Command) -> std::io::Result<()> {
        command.spawn().map(drop)
    }

    pub fn notice_leaving(window: HWND) {
        let mut leaving = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: window, dwHoverTime: 0 };
        let _ = unsafe { TrackMouseEvent(&mut leaving) };
    }

    pub fn saved_fov() -> Result<f32> {
        let place = crate::install::Place::standard()?;
        Ok(crate::install::field_of_view(&place)?.map_or(focusviewer::camera::FOV, |degrees| degrees as f32))
    }

    pub fn keep_fov(fov: f32) -> Result<()> {
        crate::install::keep_field_of_view(&crate::install::Place::standard()?, fov as u32)
    }

    pub fn confirm_update(window: HWND, release: &crate::update::Release) -> Result<Decision> {
        Ok(ui::changes::ask(Some(window.0), Some(1), env!("CARGO_PKG_VERSION"), &release.available)?)
    }

    pub fn install_update(release: &crate::update::Release) -> Result<()> {
        crate::update::install(release)
    }

    pub fn confirm_clearing(window: HWND, version: &str) -> Result<bool> {
        use ui::setup::{CLEAR_TEXT, KEEP_TEXT, UPDATED, with_clear_question};
        let message = || ui::message::Message { heading: UPDATED.into(), text: with_clear_question(&format!("Version {version} is installed and opens next time.")), primary: Some(CLEAR_TEXT.into()), close: KEEP_TEXT.into(), other: None };
        Ok(ui::message::ask(Some(window.0), Some(1), message)?)
    }

    pub fn clear_thumbnails() -> Result<()> {
        crate::cache::clear_thumbnails()
    }

    pub fn put_off_update(release: &crate::update::Release, how: PutOff) -> Result<()> {
        crate::update::put_off(&crate::install::Place::standard()?, &release.available.version, how)
    }

    thread_local! {
        static TOGGLES: RefCell<(HMENU, Vec<(i32, usize)>)> = RefCell::new((HMENU::default(), Vec::new()));
        static CLICKED: Cell<Option<usize>> = const { Cell::new(None) };
    }

    // prevhost.exe hosts the preview pane without registering the WinUI classes, and a downloaded exe has no runtime beside it.
    pub fn track(window: HWND, at: (i32, i32), entries: &[ui::menu::Entry], dark: bool, embedded: bool) -> Result<usize> {
        if !embedded && ui::runtime::ready() {
            return Ok(ui::menu::show(window.0, at, entries, dark)?);
        }
        let (menu, toggles) = super::classic_menu(entries)?;
        let mut place = POINT { x: at.0, y: at.1 };
        let _ = unsafe { ClientToScreen(window, &mut place) };
        TOGGLES.set((menu, toggles));
        CLICKED.set(None);
        let hook = unsafe { SetWindowsHookExW(WH_MSGFILTER, Some(filter), None, GetCurrentThreadId()) };
        let chosen = hook.map(|hook| {
            let chosen = unsafe { TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, place.x, place.y, None, window, None) }.0 as usize;
            let _ = unsafe { UnhookWindowsHookEx(hook) };
            chosen
        });
        TOGGLES.set((HMENU::default(), Vec::new()));
        unsafe { DestroyMenu(menu)? };
        Ok(CLICKED.take().unwrap_or(chosen?))
    }

    unsafe extern "system" fn filter(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == MSGF_MENU as i32 {
            let message = unsafe { &*(lparam.0 as *const MSG) };
            let clicked = TOGGLES.with_borrow(|(menu, toggles)| {
                let at = unsafe { MenuItemFromPoint(None, *menu, message.pt) };
                toggles.iter().find(|(position, _)| *position == at).map(|(_, id)| *id)
            });
            if message.message == WM_LBUTTONUP && let Some(id) = clicked {
                CLICKED.set(Some(id));
                let _ = unsafe { EndMenu() };
                return LRESULT(1);
            }
        }
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }
}

#[cfg(test)]
use tests::outside;

impl Viewer {
    pub fn open(source: Option<Source>) -> Result<HWND> {
        let dpi = unsafe { GetDpiForSystem() } as i32;
        let mut area = RECT::default();
        unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut area as *mut RECT as *mut c_void), Default::default())? };
        let size = ((1100 * dpi / 96).min((area.right - area.left) * 9 / 10), (820 * dpi / 96).min((area.bottom - area.top) * 9 / 10));
        let window = Self::create(None, WS_OVERLAPPEDWINDOW, (CW_USEDEFAULT, CW_USEDEFAULT, size.0, size.1), source)?;
        unsafe {
            DragAcceptFiles(window, true);
            let _ = ShowWindow(window, SW_SHOWDEFAULT);
        }
        Ok(window)
    }

    pub fn check_for_updates(window: HWND) {
        if let Some(cell) = unsafe { cell_of(window) } {
            cell.borrow().fetch(|| Arrival::Found(install::Place::standard().and_then(|place| update::check(&place))));
        }
    }

    pub fn embed(parent: HWND, area: RECT, source: Source, backdrop: Option<COLORREF>) -> Result<HWND> {
        let window = Self::create(Some(parent), WS_CHILD | WS_VISIBLE, (area.left, area.top, area.right - area.left, area.bottom - area.top), Some(source))?;
        if let Some(cell) = unsafe { cell_of(window) } {
            cell.borrow_mut().backdrop = backdrop;
        }
        Ok(window)
    }

    pub fn set_backdrop(window: HWND, color: COLORREF) -> windows::core::Result<()> {
        unsafe { PostMessageW(Some(window), BACKDROP, WPARAM(color.0 as usize), LPARAM(0)) }
    }

    fn create(parent: Option<HWND>, style: WINDOW_STYLE, (x, y, width, height): (i32, i32, i32, i32), source: Option<Source>) -> Result<HWND> {
        let dark = system::prefers_dark();
        let (sender, receiver) = channel();
        let viewer = Self {
            window: HWND::default(),
            embedded: parent.is_some(),
            sender,
            receiver,
            screen: None,
            waiting: None,
            shown: None,
            painted: None,
            source: None,
            load: 0,
            loading: false,
            failure: None,
            lost_at: None,
            in_menu: false,
            camera: Camera { fov: outside::saved_fov()?, ..Camera::start(Default::default()) },
            untouched: true,
            keep: Keep::Nothing,
            stance: Stance { offset: Vec3::ZERO, zoom: 1.0 },
            glide: None,
            drag: None,
            hot: None,
            pressed: None,
            sample: 0,
            ticked: Instant::now(),
            dark,
            backdrop: None,
            floor: true,
            wireframe: None,
            wire: Wire::Front,
            invert: false,
            materials: false,
            device: Arc::default(),
            hidden: BTreeSet::new(),
            info: false,
            windowed: None,
            watch: None,
            text: None,
            news: None,
        };
        let module = instance();
        let window = unsafe {
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(window_proc),
                hInstance: module.into(),
                hIcon: LoadIconW(Some(module.into()), PCWSTR(1 as _)).unwrap_or_default(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassExW(&class);
            let state = Box::into_raw(Box::new(RefCell::new(viewer)));
            CreateWindowExW(WINDOW_EX_STYLE(0), CLASS, w!("FocusViewer"), style | WS_CLIPCHILDREN, x, y, width, height, parent, None, Some(module.into()), Some(state as *const c_void))?
        };
        let cell = unsafe { cell_of(window) }.ok_or_else(|| anyhow!("the window could not be set up"))?;
        let mut viewer = cell.borrow_mut();
        viewer.dress();
        viewer.start_device();
        if let Some(source) = source {
            viewer.load(source);
        }
        Ok(window)
    }

    fn dress(&self) {
        let dark = BOOL::from(self.dark);
        let _ = unsafe { DwmSetWindowAttribute(self.window, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const BOOL as *const c_void, 4) };
    }

    fn fetch(&self, work: impl FnOnce() -> Arrival + Send + 'static) {
        let sender = self.sender.clone();
        let window = self.window.0 as usize;
        std::thread::spawn(move || {
            let arrival = work();
            if sender.send(Parcel(arrival)).is_ok() {
                let _ = unsafe { PostMessageW(Some(HWND(window as *mut c_void)), ARRIVED, WPARAM(0), LPARAM(0)) };
            }
        });
    }

    fn start_device(&mut self) {
        let device = Arc::<Device>::default();
        self.device = device.clone();
        if self.embedded && let Some(screen) = unpark().and_then(|renderer| Screen::new(renderer, self.window).ok()) {
            let _ = device.set(Some(screen.renderer.gpu.device.clone()));
            self.screen = Some(screen);
            return;
        }
        self.fetch(move || {
            let gpu = outside::device();
            let _ = device.set(gpu.as_ref().ok().map(|gpu| gpu.device.clone()));
            Arrival::Device(gpu.and_then(Renderer::new).map(Box::new))
        });
    }

    fn load(&mut self, source: Source) {
        self.load += 1;
        self.loading = true;
        self.failure = None;
        self.keep = Keep::Nothing;
        if !matches!((&self.source, &source), (Some(Source::File(old)), Source::File(new)) if old == new) {
            self.watch = None;
        }
        let load = self.load;
        let swatches = self.materials;
        let device = self.device.clone();
        self.source = Some(source.clone());
        self.show_title(None);
        if let Some(json) = json::read(&source) {
            return self.show_text(json);
        }
        self.fetch(move || {
            let loaded = catch_unwind(AssertUnwindSafe(|| source.load(swatches, &device))).unwrap_or_else(|_| Err(anyhow!("the file is damaged in a way that could not be handled")));
            Arrival::Loaded(load, loaded)
        });
        self.redraw();
    }

    fn remember_stance(&mut self) {
        if let Some(glide) = self.glide.take() {
            self.camera = glide.to;
        }
        if let Some(framed) = self.framed(self.camera) {
            self.stance = Stance { offset: (self.camera.target - framed.target) / framed.distance, zoom: self.camera.distance / framed.distance };
        }
    }

    fn clear_model(&mut self) {
        self.remember_stance();
        self.shown = None;
        self.painted = None;
        self.waiting = None;
        self.loading = false;
    }

    fn show_text(&mut self, json: Json) {
        self.clear_model();
        self.failure = None;
        if let Some(screen) = &mut self.screen {
            screen.release();
        }
        match &self.text {
            Some(text) => text.set(json),
            None => match TextView::new(self.window, json, self.dark) {
                Ok(text) => self.text = Some(text),
                Err(error) => return self.fail("This file could not be shown.", error),
            },
        }
        if let Some(Source::File(path)) = &self.source
            && self.watch.is_none()
            && let Err(error) = self.watch_files(vec![path.clone()])
        {
            self.close_text();
            return self.fail("Changes to this file will not be picked up.", error);
        }
        self.redraw();
    }

    fn close_text(&mut self) {
        self.text = None;
    }

    fn fail(&mut self, what: &str, error: anyhow::Error) {
        self.clear_model();
        self.failure = Some(format!("{what}\n{error:#}"));
        self.redraw();
    }

    fn arrived(&mut self) -> Option<Question> {
        let mut question = None;
        while let Ok(Parcel(arrival)) = self.receiver.try_recv() {
            match arrival {
                Arrival::Device(renderer) => match renderer.and_then(|renderer| Screen::new(*renderer, self.window)) {
                    Ok(mut screen) => {
                        if self.text.is_some() {
                            screen.release();
                        }
                        self.screen = Some(screen);
                    }
                    Err(error) => self.fail("Direct3D could not start.", error),
                },
                Arrival::Found(found) => match found {
                    Ok(release) => question = release.map(Question::Update).or(question),
                    Err(error) => self.show_news(format!("FocusViewer could not check for updates: {error:#}"), NEWS_TIME),
                },
                Arrival::Updated(result) => {
                    let news = match result {
                        Ok(version) => {
                            let news = format!("FocusViewer {version} is installed and opens next time");
                            question = Some(Question::ClearThumbnails(version));
                            news
                        }
                        Err(error) => format!("FocusViewer could not update: {error:#}"),
                    };
                    self.show_news(news, NEWS_TIME);
                }
                Arrival::Cleared(result) => {
                    let news = match result {
                        Ok(()) => ui::setup::CLEARED.into(),
                        Err(error) => format!("{}: {error:#}", ui::setup::CLEAR_FAILED),
                    };
                    self.show_news(news, NEWS_TIME);
                }
                Arrival::Loaded(load, loaded) if load == self.load => match loaded {
                    Ok(loaded) => {
                        self.close_text();
                        self.waiting = Some(loaded);
                    }
                    Err(error) => {
                        self.close_text();
                        let kind = self.kind();
                        let path = match &self.source {
                            Some(Source::File(path)) if self.watch.is_none() => Some(path.clone()),
                            _ => None,
                        };
                        if let Some(path) = path
                            && let Err(watching) = self.watch_files(vec![path])
                        {
                            self.fail(&format!("This {kind} could not be opened, and changes to it will not be picked up."), watching.context(error));
                        } else {
                            self.fail(&format!("This {kind} could not be opened."), error);
                        }
                    }
                },
                Arrival::Loaded(..) => {}
            }
        }
        if self.screen.is_some()
            && let Some(loaded) = self.waiting.take()
        {
            match loaded {
                Loaded::Scene(scene) => self.show(scene),
                Loaded::Picture(picture) => self.show_picture(picture),
            }
        }
        self.redraw();
        question
    }

    fn kind(&self) -> &'static str {
        if self.source.as_ref().is_some_and(|source| source.image().is_some()) { "image" } else { "model" }
    }

    fn show_picture(&mut self, mut picture: Box<Picture>) {
        self.clear_model();
        if self.watch.is_none()
            && let Some(path) = self.source.as_ref().and_then(Source::image).map(Path::to_path_buf)
            && let Err(error) = self.watch_files(vec![meta_path(&path), path])
        {
            picture.problem = Some(format!("Changes on disk will not be picked up: {error:#}"));
        }
        let (Some(screen), Some(pixels)) = (&self.screen, picture.fresh.take()) else { return };
        match Canvas::new(&screen.renderer.gpu, &pixels) {
            Ok(canvas) => {
                let playing = picture.animated();
                self.show_title(Some(picture_size(&picture)));
                self.painted = Some(Painted { picture, canvas, drawn: None, playing });
                self.ticked = Instant::now();
            }
            Err(error) => self.fail("This image could not be shown.", error),
        }
    }

    fn show(&mut self, mut scene: Box<Scene>) {
        if self.keep == Keep::Stance {
            self.remember_stance();
        }
        if matches!(self.source, Some(Source::File(_)))
            && self.watch.as_ref().is_none_or(|watch| watch.files != scene.files)
            && let Err(error) = self.watch_files(scene.files.clone())
        {
            scene.problems.push(format!("Changes on disk will not be picked up: {error:#}"));
        }
        let Some(screen) = &self.screen else { return };
        self.shown = None;
        self.painted = None;
        self.loading = false;
        let vertices = scene.vertices;
        let names = listed_names(&scene);
        self.hidden.retain(|name| names.contains(name));
        let quality = Quality::viewer(scene.triangles);
        match Model::upload(&screen.renderer.gpu, &mut scene, &quality) {
            Ok(mut model) => {
                model.hide(&hidden_flags(&scene.names, &self.hidden));
                scene.unload();
                let playing = !scene.rig.clips.is_empty() || model.flips();
                self.shown = Some(Shown { scene, model, names, vertices, clip: 0, time: 0.0, flipped: 0.0, playing });
                self.show_title(self.shown.as_ref().map(Shown::summary));
                self.ticked = Instant::now();
                match self.keep {
                    Keep::View => {}
                    Keep::Stance => {
                        if let Some(framed) = self.framed(self.camera) {
                            let offset = if self.grid() { Vec3::ZERO } else { self.stance.offset * framed.distance };
                            self.camera = Camera { target: framed.target + offset, distance: framed.distance * self.stance.zoom, ..framed };
                        }
                    }
                    Keep::Nothing => {
                        self.glide = None;
                        self.untouched = true;
                        self.camera = self.home().unwrap_or(self.camera);
                    }
                }
            }
            Err(error) => self.fail("This model could not be shown.", error),
        }
    }

    fn show_title(&self, stats: Option<String>) {
        if self.embedded {
            return;
        }
        let Some(Source::File(path)) = &self.source else { return };
        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
        let title = system::wide(match stats {
            Some(stats) => format!("{name} ({stats})"),
            None => name.into_owned(),
        });
        let _ = unsafe { SetWindowTextW(self.window, PCWSTR(title.as_ptr())) };
    }

    fn watch_files(&mut self, files: Vec<PathBuf>) -> Result<()> {
        self.watch = None;
        self.watch = Some(Watch::start(files, self.window, CHANGED)?);
        Ok(())
    }

    fn home(&self) -> Option<Camera> {
        self.framed(Camera { fov: self.camera.fov, ..Camera::start(Default::default()) })
    }

    fn framed(&self, mut camera: Camera) -> Option<Camera> {
        let (center, radius) = self.bounds()?;
        camera.frame_round(center, radius);
        Some(camera)
    }

    fn bounds(&self) -> Option<(Vec3, f32)> {
        let shown = self.shown.as_ref()?;
        if shown.model.cells > 0 {
            return Some((shown.model.center, shown.model.radius));
        }
        let (low, high) = shown.scene.mass;
        Some(((low + high) / 2.0, box_radius(high - low)))
    }

    fn aspect(&self) -> f32 {
        if self.grid() {
            return 1.0;
        }
        let (width, height) = client_size(self.window);
        width.max(1) as f32 / height.max(1) as f32
    }

    fn grid(&self) -> bool {
        self.shown.as_ref().is_some_and(|shown| shown.model.cells > 0)
    }

    fn label(&self) -> f32 {
        self.scaled(LABEL)
    }

    fn set_fov(&mut self, fov: f32) {
        self.glide = None;
        let radius = self.bounds().map_or(0.0, |(_, radius)| radius);
        self.camera.set_fov(fov, radius);
        let label = FIELDS.iter().find(|(field, _)| *field == fov).map_or("", |(_, label)| label);
        let news = match outside::keep_fov(fov) {
            Ok(()) => format!("FOV: {label}"),
            Err(error) => format!("The FOV could not be saved: {error:#}"),
        };
        self.show_news(news, HINT_TIME);
    }

    fn show_news(&mut self, news: String, time: u32) {
        self.news = Some(news);
        unsafe { SetTimer(Some(self.window), NEWS_TIMER, time, None) };
        self.redraw();
    }

    fn set_wireframe(&mut self, wireframe: Option<Wire>) {
        self.wireframe = wireframe;
        if let Some(wire) = wireframe {
            self.wire = wire;
        }
        self.redraw();
    }

    fn toggle_material(&mut self, name: &str) {
        if !self.hidden.remove(name) {
            self.hidden.insert(name.to_string());
        }
        if let Some(shown) = &mut self.shown {
            shown.model.hide(&hidden_flags(&shown.scene.names, &self.hidden));
        }
        self.redraw();
    }

    fn redraw(&mut self) {
        self.sample = 0;
        let _ = unsafe { InvalidateRect(Some(self.window), None, false) };
    }

    fn background(&self) -> Background {
        if self.source.as_ref().is_some_and(|source| source.image().is_some()) {
            let [red, green, blue, _] = self.behind_images().0.to_le_bytes();
            return Background::flat([red, green, blue]);
        }
        if self.dark { DARK } else { LIGHT }
    }

    fn behind_images(&self) -> COLORREF {
        let plain = if self.dark { EXPLORER_DARK } else { EXPLORER_LIGHT };
        self.backdrop.filter(|color| is_dark(*color) == self.dark).unwrap_or(plain)
    }

    fn glide_to(&mut self, to: Camera) {
        self.glide = Some(Glide { from: self.camera, to, start: Instant::now() });
        self.redraw();
    }

    fn step_glide(&mut self) {
        let Some(glide) = &self.glide else { return };
        let t = (glide.start.elapsed().as_secs_f32() / GLIDE).min(1.0);
        let ease = t * t * (3.0 - 2.0 * t);
        let (from, to) = (glide.from, glide.to);
        let mix = |a: f32, b: f32| a + (b - a) * ease;
        let turn = (to.yaw - from.yaw + PI).rem_euclid(TAU) - PI;
        self.camera = if t < 1.0 {
            Camera { target: from.target.lerp(to.target, ease), yaw: from.yaw + turn * ease, pitch: mix(from.pitch, to.pitch), distance: mix(from.distance, to.distance), fov: to.fov }
        } else {
            to
        };
        self.sample = 0;
        if t >= 1.0 {
            self.glide = None;
        }
    }

    fn scaled(&self, length: f32) -> f32 {
        (length * unsafe { GetDpiForWindow(self.window) } as f32 / 96.0).round()
    }

    fn button_place(&self, index: usize) -> [f32; 4] {
        let size = client_size(self.window);
        let (width, height, gap) = (self.scaled(BUTTON_WIDTH), self.scaled(BUTTON_HEIGHT), self.scaled(BUTTON_GAP));
        let row = BUTTONS.len() as f32 * (width + gap) - gap;
        let left = ((size.0 as f32 - row) / 2.0).floor() + index as f32 * (width + gap);
        let top = (size.1 as f32 / 2.0).floor() - height;
        [left, top, left + width, top + height]
    }

    fn has_buttons(&self) -> bool {
        self.source.is_none() && self.failure.is_none()
    }

    fn button_at(&self, at: (i32, i32)) -> Option<Command> {
        let inside = |[left, top, right, bottom]: [f32; 4]| (left..right).contains(&(at.0 as f32)) && (top..bottom).contains(&(at.1 as f32));
        (0..BUTTONS.len()).find(|index| self.has_buttons() && inside(self.button_place(*index))).map(|index| BUTTONS[index].0)
    }

    fn buttons(&self) -> Vec<Button> {
        if !self.has_buttons() {
            return Vec::new();
        }
        let look = |command| match (self.hot == Some(command), self.pressed) {
            (true, Some(pressed)) if pressed == command => Look::Pressed,
            (true, None) => Look::Hot,
            _ => Look::Plain,
        };
        BUTTONS.iter().enumerate().map(|(index, (command, text))| Button { place: self.button_place(index), text, look: look(*command), accent: index == 0 }).collect()
    }

    fn hover(&mut self, at: Option<(i32, i32)>) {
        let hot = at.filter(|_| self.drag.is_none()).and_then(|at| self.button_at(at));
        if hot == self.hot {
            return;
        }
        self.hot = hot;
        if hot.is_some() {
            outside::notice_leaving(self.window);
        }
        self.redraw();
    }

    fn hold(&mut self, command: Command) {
        self.pressed = Some(command);
        self.hot = Some(command);
        unsafe {
            SetCapture(self.window);
            let _ = SetFocus(Some(self.window));
        }
        self.redraw();
    }

    fn notes(&self) -> Vec<Note> {
        let mut notes = Vec::new();
        if let Some(failure) = &self.failure {
            notes.push(Note { place: Place::Middle, text: failure.clone() });
        } else if self.source.is_none() {
            let size = client_size(self.window);
            let top = self.button_place(0)[3] + self.scaled(BUTTON_GAP);
            notes.push(Note { place: Place::Hint { middle: size.0 as f32 / 2.0, top, width: size.0 as f32 }, text: DROP_TEXT.into() });
        }
        if let Some(news) = &self.news {
            notes.push(Note { place: Place::BottomRight, text: news.clone() });
        }
        if let Some(Painted { picture, .. }) = &self.painted {
            if self.info {
                let kind = if picture.animated() { "Animated" } else { "Still" };
                notes.push(Note { place: Place::TopLeft, text: format!("{}\n{kind}", picture_size(picture)) });
            }
            notes.extend(picture.problem.iter().map(|problem| Note { place: Place::BottomLeft, text: problem.clone() }));
        }
        let Some(shown) = &self.shown else { return notes };
        if shown.model.cells > 0 {
            let size = client_size(self.window);
            let label = self.label();
            for (cell, name) in shown.model.layout(size, label).iter().zip(&shown.scene.swatches).filter_map(|(cell, name)| Some((cell.as_ref()?, name))) {
                if cell.side >= label * 2.0 {
                    notes.push(Note { place: Place::Under { middle: cell.left + cell.side / 2.0, top: cell.top + cell.side, width: cell.side }, text: name.clone() });
                }
            }
        }
        if self.info {
            notes.push(Note { place: Place::TopLeft, text: shown.details() });
        }
        let problems = &shown.scene.problems;
        if !problems.is_empty() {
            let mut lines: Vec<String> = problems.iter().take(MAX_PROBLEMS).cloned().collect();
            if problems.len() > MAX_PROBLEMS {
                lines.push(format!("and {} more", problems.len() - MAX_PROBLEMS));
            }
            notes.push(Note { place: Place::BottomLeft, text: lines.join("\n") });
        }
        notes
    }

    fn paint(&mut self) -> Result<bool> {
        let size = client_size(self.window);
        if size.0 == 0 || size.1 == 0 {
            return Ok(false);
        }
        self.step_glide();
        let aspect = self.aspect();
        let label = self.label();
        let elapsed = self.ticked.elapsed().as_secs_f32().min(0.1);
        self.ticked = Instant::now();
        let notes = self.notes();
        let buttons = self.buttons();
        let background = self.background();
        let dpi = unsafe { GetDpiForWindow(self.window) } as f32;
        let Some(screen) = &mut self.screen else { return Ok(false) };
        screen.resize(size)?;
        let mut busy = self.glide.is_some();
        match (&mut self.shown, &mut self.painted) {
            (_, Some(Painted { picture, canvas, drawn, playing })) => {
                if *playing {
                    picture.advance(elapsed);
                    *playing = picture.animated();
                }
                if let Some(pixels) = picture.fresh.take() {
                    canvas.replace(&screen.renderer.gpu, &pixels);
                    *drawn = None;
                }
                let shot = picture.shot();
                if self.sample == 0 || *drawn != Some(shot) {
                    screen.renderer.draw_picture(canvas, &shot, framed(size, (picture.width, picture.height), FRAME * dpi / 96.0), size)?;
                    *drawn = Some(shot);
                    self.sample = SAMPLES;
                }
                busy |= *playing;
            }
            (Some(shown), None) => {
                let Shown { scene, model, clip, time, flipped, playing, .. } = shown;
                if *playing && let Some(running) = scene.rig.clips.get(*clip) {
                    *time = (*time + elapsed) % running.duration.max(1e-3);
                    model.pose(&screen.renderer.gpu, scene, Some((*clip, *time)))?;
                    model.refresh_shadows();
                }
                if *playing && model.flips() {
                    *flipped += elapsed;
                    if model.flip(&screen.renderer.gpu, *flipped)? {
                        self.sample = 0;
                    }
                }
                if !model.shadows_ready() {
                    let budget = if screen.renderer.gpu.software { SHADOW_BUDGET_SOFTWARE } else { SHADOW_BUDGET };
                    screen.renderer.draw_shadows(model, budget)?;
                    self.sample = 0;
                }
                if self.sample < SAMPLES {
                    let view: View = self.camera.view(aspect, model.center, model.radius);
                    let floor = if !self.floor || model.cells > 0 { 0.0 } else if self.dark { 0.45 } else { 0.3 };
                    let color = if self.dark { [0.15, 0.5, 1.0] } else { [0.0, 0.12, 0.6] };
                    let wireframe = self.wireframe.map(|wire| Wireframe { color, wire });
                    screen.renderer.draw(model, &view, &Options { floor, wireframe, label, invert: self.invert }, self.sample, size)?;
                    self.sample += 1;
                }
                busy |= *playing || !model.shadows_ready() || self.sample < SAMPLES;
            }
            (None, None) => screen.renderer.blank(size)?,
        }
        let visible = screen.present(&background, &notes, &buttons, dpi, self.dark)?;
        if !busy {
            screen.renderer.rest();
        }
        match next_frame(busy, visible, self.in_menu) {
            Some(Next::Now) => {
                let _ = unsafe { InvalidateRect(Some(self.window), None, false) };
            }
            Some(Next::After(wait)) => {
                unsafe { SetTimer(Some(self.window), PAINT_TIMER, wait, None) };
            }
            None => {}
        }
        Ok(busy)
    }

    fn paint_failed(&mut self, error: anyhow::Error) {
        let lost = self.screen.as_ref().is_some_and(Screen::lost);
        if !lost || self.lost_at.is_some_and(|at| at.elapsed() < Duration::from_secs(10)) {
            if lost {
                self.screen = None;
            }
            return self.fail("Drawing failed.", error);
        }
        self.lost_at = Some(Instant::now());
        self.shown = None;
        self.painted = None;
        self.screen = None;
        self.start_device();
        if let Some(source) = self.source.clone() {
            self.load(source);
            self.keep = Keep::View;
        }
    }

    fn paint_plain(&self) {
        let background = self.background();
        let encode = |channel: usize| (srgb((background.inner[channel] + background.outer[channel]) / 2.0) * 255.0).round() as u32;
        let (red, green, blue) = (encode(0), encode(1), encode(2));
        unsafe {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(self.window, &mut paint);
            let mut area = RECT::default();
            let _ = GetClientRect(self.window, &mut area);
            let brush = CreateSolidBrush(COLORREF(red | green << 8 | blue << 16));
            FillRect(dc, &area, brush);
            let _ = DeleteObject(brush.into());
            if let Some(failure) = &self.failure {
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(if self.dark { 0xeeeeee } else { 0x111111 }));
                let font = SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT));
                let mut text: Vec<u16> = failure.encode_utf16().collect();
                DrawTextW(dc, &mut text, &mut area, DT_CENTER | DT_WORDBREAK);
                SelectObject(dc, font);
            }
            let _ = EndPaint(self.window, &paint);
        }
    }

    fn grab(&mut self, grip: Grip, button: u32, at: (i32, i32)) {
        if self.drag.is_none() {
            self.drag = Some(Drag { grip, button, start: at, last: at, moved: false });
            unsafe {
                SetCapture(self.window);
                let _ = SetFocus(Some(self.window));
            }
        }
    }

    fn drag_to(&mut self, at: (i32, i32)) {
        let Some(drag) = &mut self.drag else { return };
        drag.moved |= (at.0 - drag.start.0).abs().max((at.1 - drag.start.1).abs()) >= CLICK_SLACK;
        if (drag.button == WM_RBUTTONDOWN && !drag.moved) || at == drag.last {
            return;
        }
        let Some(shown) = &self.shown else { return };
        let by = Vec2::new((at.0 - drag.last.0) as f32, (at.1 - drag.last.1) as f32);
        drag.last = at;
        let (width, height) = client_size(self.window);
        let size = Vec2::new(width.max(1) as f32, height.max(1) as f32);
        match drag.grip {
            Grip::Orbit => self.camera.orbit(by, size.y),
            Grip::Pan if shown.model.cells > 0 => return,
            Grip::Pan => self.camera.pan(by, size),
            Grip::Dolly => self.camera.zoom(-by.y * DOLLY, shown.model.radius),
        }
        self.moved_by_hand();
    }

    fn wheel(&mut self, steps: f32) {
        if let Some(shown) = &self.shown {
            self.camera.zoom(steps * WHEEL, shown.model.radius);
            self.moved_by_hand();
        }
    }

    fn moved_by_hand(&mut self) {
        self.glide = None;
        self.untouched = false;
        self.redraw();
    }

    fn center_on(&mut self, at: (i32, i32)) -> Result<()> {
        let size = client_size(self.window);
        let (Some(screen), Some(shown)) = (&self.screen, &self.shown) else { return Ok(()) };
        if shown.model.cells > 0 {
            self.reset();
            return Ok(());
        }
        let view = self.camera.view(size.0 as f32 / size.1 as f32, shown.model.center, shown.model.radius);
        let hit = screen.renderer.pick(&shown.model, &view, Vec2::new(at.0 as f32, at.1 as f32), size)?;
        match hit {
            Some(target) => {
                self.untouched = false;
                self.glide_to(Camera { target, ..self.camera });
            }
            None => self.reset(),
        }
        Ok(())
    }

    fn reset(&mut self) {
        if let Some(home) = self.home() {
            self.untouched = true;
            self.glide_to(home);
        }
    }

    fn resized(&mut self) {
        if let Some(text) = &self.text {
            text.fit();
        }
        let angle = self.glide.as_ref().map_or(self.camera, |glide| glide.to);
        if self.untouched && let Some(framed) = self.framed(angle) {
            self.glide = None;
            self.camera = framed;
        }
        self.redraw();
    }

    fn step_folder(&mut self, step: isize) {
        if let Some(Source::File(path)) = &self.source
            && let Some(next) = system::sibling(path, step)
        {
            self.load(Source::File(next));
            self.keep = Keep::Stance;
        }
    }

    fn copy(&mut self) -> Result<()> {
        let size = client_size(self.window);
        let background = self.background();
        if let (Some(screen), true) = (&mut self.screen, self.shown.is_some() || self.painted.is_some()) {
            outside::copy_image(self.window, &screen.renderer.capture(Some(&background))?, size)?;
        }
        Ok(())
    }

    fn clips(&self) -> usize {
        self.shown.as_ref().map_or(0, |shown| shown.scene.rig.clips.len())
    }

    fn offers(&self, command: Command) -> bool {
        if let Some(painted) = &self.painted {
            return match command {
                Command::Play => painted.picture.animated(),
                Command::Reset | Command::NextClip | Command::Floor | Command::Wireframe | Command::Invert | Command::Materials | Command::Wider | Command::Narrower => false,
                _ => true,
            };
        }
        match command {
            Command::Previous | Command::Next => matches!(self.source, Some(Source::File(_))),
            Command::Reload => self.source.is_some(),
            Command::Materials => self.source.is_some() && (self.materials || !self.grid()),
            Command::Reset | Command::Info | Command::Copy => self.shown.is_some(),
            Command::Play => self.clips() > 0 || self.shown.as_ref().is_some_and(|shown| shown.model.flips()),
            Command::NextClip => self.clips() > 1,
            _ => true,
        }
    }

    fn checked(&self, command: Command) -> bool {
        match command {
            Command::Play => self.shown.as_ref().is_some_and(|shown| shown.playing) || self.painted.as_ref().is_some_and(|painted| painted.playing),
            Command::Floor => self.floor,
            Command::Wireframe => self.wireframe.is_some(),
            Command::Invert => self.invert,
            Command::Materials => self.materials,
            Command::Background => !self.dark,
            Command::Info => self.info,
            Command::Fullscreen => self.windowed.is_some(),
            _ => false,
        }
    }

    fn apply(&mut self, command: Command) -> Result<()> {
        match command {
            Command::Previous => self.step_folder(-1),
            Command::Next => self.step_folder(1),
            Command::Reload => {
                if let Some(source) = self.source.clone() {
                    let keep = if self.shown.is_some() { Keep::View } else if self.untouched { Keep::Nothing } else { Keep::Stance };
                    self.load(source);
                    self.keep = keep;
                }
            }
            Command::Reset => self.reset(),
            Command::Play | Command::NextClip => {
                if let Some(shown) = &mut self.shown {
                    if command == Command::NextClip {
                        shown.clip = (shown.clip + 1) % shown.scene.rig.clips.len();
                        shown.time = 0.0;
                        shown.playing = true;
                    } else {
                        shown.playing = !shown.playing;
                    }
                }
                if let Some(painted) = &mut self.painted {
                    painted.playing = !painted.playing;
                }
                self.ticked = Instant::now();
            }
            Command::Floor => self.floor = !self.floor,
            Command::Invert => self.invert = !self.invert,
            Command::Materials => {
                self.materials = !self.materials;
                if let Some(source) = self.source.clone() {
                    self.load(source);
                }
            }
            Command::Wider | Command::Narrower => {
                let at = FIELDS.iter().position(|(fov, _)| *fov >= self.camera.fov).unwrap_or(FIELDS.len() - 1);
                let at = if command == Command::Wider { (at + 1).min(FIELDS.len() - 1) } else { at.saturating_sub(1) };
                self.set_fov(FIELDS[at].0);
            }
            Command::Wireframe => {
                let at = WIRES.iter().position(|(wire, _)| *wire == self.wireframe).unwrap_or(0);
                self.set_wireframe(WIRES[(at + 1) % WIRES.len()].0);
            }
            Command::Background => {
                self.dark = !self.dark;
                self.dress();
                if let Some(text) = &self.text {
                    text.set_dark(self.dark);
                }
            }
            Command::Info => self.info = !self.info,
            Command::Copy => return self.copy(),
            Command::Open | Command::Fullscreen | Command::Settings | Command::Close => {}
        }
        self.redraw();
        Ok(())
    }
}

impl Shown {
    fn swatch_summary(&self) -> Option<String> {
        let scene = &self.scene;
        (!scene.swatches.is_empty()).then(|| format!("{}, {}", counted(scene.swatches.len(), "material", "materials"), counted(scene.textures.len(), "texture", "textures")))
    }

    fn summary(&self) -> String {
        if let Some(summary) = self.swatch_summary() {
            return summary;
        }
        let scene = &self.scene;
        format!("{}, {}, {}", counted(scene.triangles, "triangle", "triangles"), counted(self.vertices, "vertex", "vertices"), counted(scene.materials.len() - 1, "material", "materials"))
    }

    fn details(&self) -> String {
        if let Some(summary) = self.swatch_summary() {
            return summary;
        }
        let scene = &self.scene;
        let size = scene.high - scene.low;
        let mut lines = vec![
            format!("{}, {}", counted(scene.triangles, "triangle", "triangles"), counted(self.vertices, "vertex", "vertices")),
            format!("{}, {}", counted(scene.materials.len() - 1, "material", "materials"), counted(scene.textures.len(), "texture", "textures")),
            format!("{:.3} x {:.3} x {:.3} m", size.x, size.y, size.z),
        ];
        if let Some(clip) = scene.rig.clips.get(self.clip) {
            let name = if clip.name.is_empty() { "Animation" } else { &clip.name };
            lines.push(format!("{name} ({} of {}), {:.1} s", self.clip + 1, scene.rig.clips.len(), clip.duration));
        }
        lines.join("\n")
    }
}

unsafe fn cell_of<'a>(window: HWND) -> Option<&'a RefCell<Viewer>> {
    unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const RefCell<Viewer>).as_ref() }
}

fn run(cell: &RefCell<Viewer>, command: Command) {
    let window = cell.borrow().window;
    match command {
        Command::Open => {
            if let Some(path) = outside::ask_for_model(window) {
                cell.borrow_mut().load(Source::File(path));
            }
        }
        Command::Fullscreen => toggle_fullscreen(cell, window),
        Command::Settings => {
            if let Err(error) = std::env::current_exe().and_then(|program| outside::spawn(std::process::Command::new(program).arg(SETUP))) {
                cell.borrow_mut().fail("Settings could not be opened.", error.into());
            }
        }
        Command::Close if cell.borrow().windowed.is_some() => toggle_fullscreen(cell, window),
        Command::Close => {
            let _ = unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        _ => {
            let mut viewer = cell.borrow_mut();
            if viewer.offers(command)
                && let Err(error) = viewer.apply(command)
            {
                viewer.fail("That did not work.", error);
            }
        }
    }
}

fn press(cell: &RefCell<Viewer>, key: VIRTUAL_KEY) -> bool {
    let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
    let embedded = cell.borrow().embedded;
    let found = ENTRIES.iter().find(|entry| entry.key == key && entry.ctrl == ctrl && !(entry.window_only && embedded));
    if let Some(entry) = found {
        run(cell, entry.command);
    }
    found.is_some()
}

fn toggle_fullscreen(cell: &RefCell<Viewer>, window: HWND) {
    let frame = WS_OVERLAPPEDWINDOW.0 as isize;
    let back = cell.borrow_mut().windowed.take();
    unsafe {
        let style = GetWindowLongPtrW(window, GWL_STYLE);
        if let Some(placement) = back {
            SetWindowLongPtrW(window, GWL_STYLE, style | frame);
            let _ = SetWindowPlacement(window, &placement);
            let _ = SetWindowPos(window, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED);
            return;
        }
        let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetWindowPlacement(window, &mut placement).is_err() || !GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut monitor).as_bool() {
            return;
        }
        cell.borrow_mut().windowed = Some(placement);
        let area = monitor.rcMonitor;
        SetWindowLongPtrW(window, GWL_STYLE, style & !frame);
        let _ = SetWindowPos(window, Some(HWND_TOP), area.left, area.top, area.right - area.left, area.bottom - area.top, SWP_FRAMECHANGED);
    }
}

fn choices<T: PartialEq>(options: &[(T, &str)], current: T, default: Option<T>, first: usize) -> Vec<flyout::Entry> {
    let named = |value: &T, label: &str| if default.as_ref() == Some(value) { format!("{label} - default") } else { label.into() };
    options.iter().enumerate().map(|(item, (value, label))| flyout::Entry::Command { id: first + item, label: named(value, label), shortcut: String::new(), mark: Mark::Radio(*value == current), enabled: true }).collect()
}

fn material_choices(grid: bool, grid_id: usize, names: &[String], hidden: &BTreeSet<String>) -> Vec<flyout::Entry> {
    let mut entries = vec![flyout::Entry::Command { id: grid_id, label: "Grid view".into(), shortcut: "M".into(), mark: Mark::Check(grid), enabled: true }];
    if !names.is_empty() {
        entries.push(flyout::Entry::Separator);
    }
    entries.extend(names.iter().enumerate().map(|(item, name)| flyout::Entry::Command { id: MATERIAL_ITEMS + item, label: name.clone(), shortcut: String::new(), mark: Mark::Check(!hidden.contains(name)), enabled: true }));
    entries
}

fn checkable(command: Command) -> bool {
    matches!(command, Command::Play | Command::Floor | Command::Wireframe | Command::Invert | Command::Materials | Command::Background | Command::Info | Command::Fullscreen)
}

fn menu_entries(viewer: &Viewer) -> Vec<flyout::Entry> {
    let group = |index: usize| ENTRIES[..=index].iter().filter(|entry| entry.starts_group).count();
    let names = viewer.shown.as_ref().map_or(&[][..], |shown| &shown.names[..]);
    let mut entries = Vec::new();
    let mut previous = None;
    for (index, entry) in ENTRIES.iter().enumerate().filter(|(_, entry)| entry.in_menu && !(entry.window_only && viewer.embedded) && viewer.offers(entry.command)) {
        if previous.is_some_and(|previous| previous != group(index)) {
            entries.push(flyout::Entry::Separator);
        }
        previous = Some(group(index));
        let (label, shortcut) = (entry.label.to_string(), entry.shortcut.to_string());
        entries.push(match entry.command {
            Command::Wider => flyout::Entry::Submenu { toggle: None, label, shortcut, entries: choices(&FIELDS, viewer.camera.fov, Some(FOV), FIELD_ITEMS) },
            Command::Wireframe => flyout::Entry::Submenu { toggle: Some(WIRE_TOGGLE), label, shortcut, entries: choices(&WIRES, viewer.wireframe, None, WIRE_ITEMS) },
            Command::Materials => flyout::Entry::Submenu { toggle: Some(index + 1), label, shortcut, entries: material_choices(viewer.materials, index + 1, names, &viewer.hidden) },
            command => {
                let mark = if checkable(command) { Mark::Check(viewer.checked(command)) } else { Mark::Plain };
                flyout::Entry::Command { id: index + 1, label, shortcut, mark, enabled: true }
            }
        });
    }
    entries
}

fn classic_text(label: &str, shortcut: &str) -> Vec<u16> {
    let label = label.replace('&', "&&");
    system::wide(if shortcut.is_empty() { label } else { format!("{label}\t{shortcut}") })
}

fn classic_menu(entries: &[flyout::Entry]) -> Result<(HMENU, Vec<(i32, usize)>)> {
    let menu = unsafe { CreatePopupMenu()? };
    let mut toggles = Vec::new();
    for (position, entry) in entries.iter().enumerate() {
        match entry {
            flyout::Entry::Separator => unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, None)? },
            flyout::Entry::Command { id, label, shortcut, mark, enabled } => {
                let checked = matches!(mark, Mark::Check(true) | Mark::Radio(true));
                let text = classic_text(label, shortcut);
                let state = if checked { MF_CHECKED } else { MF_UNCHECKED } | if *enabled { MF_ENABLED } else { MF_GRAYED };
                unsafe { AppendMenuW(menu, MF_STRING | state, *id, PCWSTR(text.as_ptr()))? };
            }
            flyout::Entry::Submenu { toggle, label, shortcut, entries } => {
                if let Some(id) = toggle {
                    toggles.push((position as i32, *id));
                }
                let text = classic_text(label, shortcut);
                unsafe { AppendMenuW(menu, MF_POPUP, classic_menu(entries)?.0.0 as usize, PCWSTR(text.as_ptr()))? };
            }
        }
    }
    Ok((menu, toggles))
}

pub(crate) fn text_menu(text: HWND, at: (i32, i32), entries: &[flyout::Entry]) -> usize {
    let Some(cell) = unsafe { GetParent(text) }.ok().and_then(|window| unsafe { cell_of(window) }) else { return 0 };
    let (window, dark, embedded) = {
        let viewer = cell.borrow();
        (viewer.window, viewer.dark, viewer.embedded)
    };
    let mut place = POINT { x: at.0, y: at.1 };
    let _ = unsafe { ScreenToClient(window, &mut place) };
    outside::track(window, (place.x, place.y), entries, dark, embedded).unwrap_or_else(|error| {
        cell.borrow_mut().fail("The menu could not be opened.", error);
        0
    })
}

fn show_menu(cell: &RefCell<Viewer>, at: (i32, i32)) -> Result<()> {
    let (window, entries, names, dark, embedded) = {
        let viewer = cell.borrow();
        let names = viewer.shown.as_ref().map(|shown| shown.names.clone()).unwrap_or_default();
        (viewer.window, menu_entries(&viewer), names, viewer.dark, viewer.embedded)
    };
    cell.borrow_mut().in_menu = true;
    let chosen = outside::track(window, at, &entries, dark, embedded);
    cell.borrow_mut().in_menu = false;
    let _ = unsafe { InvalidateRect(Some(window), None, false) };
    let chosen = chosen?;
    if chosen == WIRE_TOGGLE {
        let mut viewer = cell.borrow_mut();
        let toggled = match viewer.wireframe {
            Some(_) => None,
            None => Some(viewer.wire),
        };
        viewer.set_wireframe(toggled);
    } else if let Some((wire, _)) = chosen.checked_sub(WIRE_ITEMS).and_then(|item| WIRES.get(item)) {
        cell.borrow_mut().set_wireframe(*wire);
    } else if let Some((fov, _)) = chosen.checked_sub(FIELD_ITEMS).and_then(|item| FIELDS.get(item)) {
        cell.borrow_mut().set_fov(*fov);
    } else if let Some(name) = chosen.checked_sub(MATERIAL_ITEMS).and_then(|item| names.get(item)) {
        cell.borrow_mut().toggle_material(name);
    } else if chosen > 0 {
        run(cell, ENTRIES[chosen - 1].command);
    }
    Ok(())
}

fn ask<T>(cell: &RefCell<Viewer>, window: HWND, question: impl FnOnce() -> Result<T>) -> Result<T> {
    cell.borrow_mut().in_menu = true;
    let answer = question();
    cell.borrow_mut().in_menu = false;
    let _ = unsafe { InvalidateRect(Some(window), None, false) };
    answer
}

fn offer_to_clear(cell: &RefCell<Viewer>, window: HWND, version: &str) {
    match ask(cell, window, || outside::confirm_clearing(window, version)) {
        Ok(true) => cell.borrow().fetch(|| Arrival::Cleared(outside::clear_thumbnails())),
        Ok(false) => {}
        Err(error) => cell.borrow_mut().show_news(format!("FocusViewer could not ask about clearing thumbnails: {error:#}"), NEWS_TIME),
    }
}

fn offer_update(cell: &RefCell<Viewer>, window: HWND, release: update::Release) {
    match ask(cell, window, || outside::confirm_update(window, &release)) {
        Ok(Decision::Update) => cell.borrow().fetch(move || {
            let installed = outside::install_update(&release);
            Arrival::Updated(installed.map(|()| release.available.version))
        }),
        Ok(Decision::PutOff(how)) => {
            if let Err(error) = outside::put_off_update(&release, how) {
                cell.borrow_mut().show_news(format!("FocusViewer could not save your choice about the update: {error:#}"), NEWS_TIME);
            }
        }
        Err(error) => cell.borrow_mut().show_news(format!("FocusViewer could not ask about the update: {error:#}"), NEWS_TIME),
    }
}

#[derive(Debug, PartialEq)]
enum Next {
    Now,
    After(u32),
}

// Timers only fire when no repaint is waiting, and an open menu needs one to show its submenus.
fn next_frame(busy: bool, visible: bool, in_menu: bool) -> Option<Next> {
    match (busy, visible, in_menu) {
        (false, _, _) => None,
        (true, true, false) => Some(Next::Now),
        (true, true, true) => Some(Next::After(MENU_FRAME)),
        (true, false, _) => Some(Next::After(OCCLUDED_WAIT)),
    }
}

fn handle(cell: &RefCell<Viewer>, window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    match message {
        WM_ENTERMENULOOP => cell.try_borrow_mut().ok()?.in_menu = true,
        WM_EXITMENULOOP => {
            cell.try_borrow_mut().ok()?.in_menu = false;
            let _ = unsafe { InvalidateRect(Some(window), None, false) };
        }
        WM_ERASEBKGND => return Some(LRESULT(1)),
        WM_PAINT => {
            let mut viewer = cell.try_borrow_mut().ok()?;
            if viewer.screen.is_none() || viewer.text.is_some() {
                viewer.paint_plain();
            } else {
                let _ = unsafe { ValidateRect(Some(window), None) };
                if let Err(error) = viewer.paint() {
                    viewer.paint_failed(error);
                }
            }
        }
        WM_TIMER => {
            let _ = unsafe { KillTimer(Some(window), wparam.0) };
            if wparam.0 == NEWS_TIMER {
                let mut viewer = cell.try_borrow_mut().ok()?;
                viewer.news = None;
                viewer.redraw();
            }
            let _ = unsafe { InvalidateRect(Some(window), None, false) };
        }
        WM_SIZE => {
            cell.try_borrow_mut().ok()?.resized();
            let _ = unsafe { UpdateWindow(window) };
        }
        WM_DPICHANGED => {
            let area = unsafe { *(lparam.0 as *const RECT) };
            let _ = unsafe { SetWindowPos(window, None, area.left, area.top, area.right - area.left, area.bottom - area.top, SWP_NOZORDER | SWP_NOACTIVATE) };
        }
        ARRIVED => {
            let question = cell.try_borrow_mut().ok()?.arrived();
            match question {
                Some(Question::Update(release)) => offer_update(cell, window, release),
                Some(Question::ClearThumbnails(version)) => offer_to_clear(cell, window, &version),
                None => {}
            }
        }
        WM_SETTINGCHANGE => cell.try_borrow_mut().ok()?.redraw(),
        CHANGED => run(cell, Command::Reload),
        BACKDROP => {
            let mut viewer = cell.try_borrow_mut().ok()?;
            viewer.backdrop = Some(COLORREF(wparam.0 as u32));
            viewer.redraw();
        }
        WM_LBUTTONDOWN | WM_MBUTTONDOWN | WM_RBUTTONDOWN => {
            let held = if message == WM_LBUTTONDOWN { cell.try_borrow().ok()?.button_at(point(lparam)) } else { None };
            if let Some(command) = held {
                cell.try_borrow_mut().ok()?.hold(command);
                return Some(LRESULT(0));
            }
            let modified = wparam.0 as u32 & (MK_CONTROL | MK_SHIFT).0 != 0;
            let grip = match message {
                WM_MBUTTONDOWN => Grip::Dolly,
                _ if (message == WM_LBUTTONDOWN) != modified => Grip::Orbit,
                _ => Grip::Pan,
            };
            cell.try_borrow_mut().ok()?.grab(grip, message, point(lparam));
        }
        WM_MOUSEMOVE => {
            let mut viewer = cell.try_borrow_mut().ok()?;
            viewer.drag_to(point(lparam));
            viewer.hover(Some(point(lparam)));
        }
        WM_MOUSELEAVE => cell.try_borrow_mut().ok()?.hover(None),
        WM_LBUTTONUP | WM_MBUTTONUP | WM_RBUTTONUP => {
            let down = message - 1;
            let released = if message == WM_LBUTTONUP { cell.try_borrow_mut().ok()?.pressed.take() } else { None };
            if let Some(command) = released {
                let _ = unsafe { ReleaseCapture() };
                cell.borrow_mut().redraw();
                let on_it = cell.borrow().button_at(point(lparam)) == Some(command);
                if on_it {
                    run(cell, command);
                }
                return Some(LRESULT(0));
            }
            let ended = {
                let mut viewer = cell.try_borrow_mut().ok()?;
                if viewer.drag.as_ref().is_some_and(|drag| drag.button == down) { viewer.drag.take() } else { None }
            };
            if let Some(drag) = ended {
                let _ = unsafe { ReleaseCapture() };
                if message == WM_RBUTTONUP && !drag.moved && let Err(error) = show_menu(cell, point(lparam)) {
                    cell.borrow_mut().fail("The menu could not be opened.", error);
                }
            }
        }
        WM_CAPTURECHANGED => {
            let mut viewer = cell.try_borrow_mut().ok()?;
            viewer.drag = None;
            if viewer.pressed.take().is_some() {
                viewer.redraw();
            }
        }
        WM_LBUTTONDBLCLK => {
            let mut viewer = cell.try_borrow_mut().ok()?;
            if let Err(error) = viewer.center_on(point(lparam)) {
                viewer.paint_failed(error);
            }
        }
        WM_MOUSEWHEEL => cell.try_borrow_mut().ok()?.wheel((wparam.0 >> 16) as i16 as f32 / WHEEL_DELTA as f32),
        WM_KEYDOWN if press(cell, VIRTUAL_KEY(wparam.0 as u16)) => {}
        WM_SYSKEYDOWN if wparam.0 as u16 == VK_RETURN.0 && !cell.borrow().embedded => run(cell, Command::Fullscreen),
        WM_DROPFILES => {
            if let Some(path) = system::dropped(HDROP(wparam.0 as *mut c_void)) {
                cell.try_borrow_mut().ok()?.load(Source::File(path));
            }
        }
        WM_DESTROY => {
            ui::island::forget(window.0);
            let mut viewer = cell.try_borrow_mut().ok()?;
            if !viewer.embedded {
                unsafe { PostQuitMessage(0) };
            } else if let Some(mut screen) = viewer.screen.take() {
                screen.release();
                park(screen.renderer);
            }
        }
        _ => return None,
    }
    Some(LRESULT(0))
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if message == WM_NCCREATE {
            let state = (*(lparam.0 as *const CREATESTRUCTW)).lpCreateParams as *const RefCell<Viewer>;
            (*state).borrow_mut().window = window;
            SetWindowLongPtrW(window, GWLP_USERDATA, state as isize);
        }
        if message == WM_NCDESTROY {
            let state = SetWindowLongPtrW(window, GWLP_USERDATA, 0) as *mut RefCell<Viewer>;
            if !state.is_null() {
                drop(Box::from_raw(state));
            }
        }
        let handled = cell_of(window).and_then(|cell| handle(cell, window, message, wparam, lparam));
        handled.unwrap_or_else(|| DefWindowProcW(window, message, wparam, lparam))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::tests::{Folder, drop_files, isolate, window_text};
    use std::cell::{Cell, Ref};
    use std::path::Path;
    use ui::changes::PutOff;
    use windows::Win32::System::SystemServices::MK_LBUTTON;

    pub mod outside {
        use anyhow::{Result, bail};
        use focusviewer::gpu::Gpu;
        use std::cell::{Cell, RefCell};
        use ui::changes::{Decision, PutOff};
        use std::ffi::OsString;
        use std::path::PathBuf;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::*;
        use windows::core::PWSTR;

        #[derive(Clone, Debug, PartialEq)]
        pub struct Item {
            pub text: String,
            pub id: usize,
            pub checked: bool,
            pub enabled: bool,
            pub separator: bool,
            pub sub: Vec<Item>,
        }

        thread_local! {
            pub static ANSWER: Cell<usize> = const { Cell::new(0) };
            pub static SAVED_FOV: Cell<Option<f32>> = const { Cell::new(None) };
            pub static MENUS: RefCell<Vec<Vec<Item>>> = const { RefCell::new(Vec::new()) };
            pub static CHOICE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
            pub static ASKED: Cell<usize> = const { Cell::new(0) };
            pub static SPAWNED: RefCell<Vec<(OsString, Vec<OsString>)>> = const { RefCell::new(Vec::new()) };
            pub static SPAWN_FAILS: Cell<bool> = const { Cell::new(false) };
            pub static COPIED: RefCell<Vec<(u32, u32)>> = const { RefCell::new(Vec::new()) };
            pub static OFFERED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
            pub static DECISION: Cell<Decision> = const { Cell::new(Decision::PutOff(PutOff::RemindLater)) };
            pub static PUT_OFF: RefCell<Vec<(String, PutOff)>> = const { RefCell::new(Vec::new()) };
            pub static CLEAR_OFFERS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
            pub static ACCEPT_CLEARING: Cell<bool> = const { Cell::new(false) };
        }

        pub fn reset() {
            ANSWER.set(0);
            MENUS.take();
            CHOICE.take();
            ASKED.set(0);
            SPAWNED.take();
            SPAWN_FAILS.set(false);
            COPIED.take();
            OFFERED.take();
            DECISION.set(Decision::PutOff(PutOff::RemindLater));
            PUT_OFF.take();
            CLEAR_OFFERS.take();
            ACCEPT_CLEARING.set(false);
        }

        pub fn device() -> Result<Gpu> {
            Gpu::software()
        }

        pub fn spawn(command: &mut std::process::Command) -> std::io::Result<()> {
            if SPAWN_FAILS.get() {
                return Err(std::io::Error::other("nothing can be started here"));
            }
            SPAWNED.with_borrow_mut(|spawned| spawned.push((command.get_program().to_owned(), command.get_args().map(OsString::from).collect())));
            Ok(())
        }

        pub fn saved_fov() -> anyhow::Result<f32> {
            Ok(SAVED_FOV.get().unwrap_or(focusviewer::camera::FOV))
        }

        pub fn keep_fov(fov: f32) -> anyhow::Result<()> {
            SAVED_FOV.set(Some(fov));
            Ok(())
        }

        pub fn confirm_update(_: HWND, release: &crate::update::Release) -> Result<Decision> {
            OFFERED.with_borrow_mut(|offered| offered.push(release.available.version.clone()));
            Ok(DECISION.get())
        }

        pub fn install_update(_: &crate::update::Release) -> Result<()> {
            Ok(())
        }

        pub fn confirm_clearing(_: HWND, version: &str) -> Result<bool> {
            CLEAR_OFFERS.with_borrow_mut(|offers| offers.push(version.to_string()));
            Ok(ACCEPT_CLEARING.get())
        }

        pub fn clear_thumbnails() -> Result<()> {
            Ok(())
        }

        pub fn put_off_update(release: &crate::update::Release, how: PutOff) -> Result<()> {
            PUT_OFF.with_borrow_mut(|put_off| put_off.push((release.available.version.clone(), how)));
            Ok(())
        }

        pub fn track(_: HWND, _: (i32, i32), entries: &[ui::menu::Entry], _: bool, _: bool) -> anyhow::Result<usize> {
            let (menu, _) = super::super::classic_menu(entries)?;
            MENUS.with_borrow_mut(|menus| menus.push(read(menu)));
            unsafe { DestroyMenu(menu)? };
            Ok(ANSWER.replace(0))
        }

        pub fn notice_leaving(_: HWND) {}

        pub fn ask_for_model(_: HWND) -> Option<PathBuf> {
            ASKED.set(ASKED.get() + 1);
            CHOICE.take()
        }

        pub fn copy_image(_: HWND, bgra: &[u8], (width, height): (u32, u32)) -> Result<()> {
            if bgra.len() != width as usize * height as usize * 4 {
                bail!("{} bytes are not a {width} by {height} image", bgra.len());
            }
            COPIED.with_borrow_mut(|copied| copied.push((width, height)));
            Ok(())
        }

        fn read(menu: HMENU) -> Vec<Item> {
            (0..unsafe { GetMenuItemCount(Some(menu)) }.max(0) as u32)
                .map(|at| {
                    let mut text = [0u16; 128];
                    let mut info = MENUITEMINFOW {
                        cbSize: size_of::<MENUITEMINFOW>() as u32,
                        fMask: MIIM_ID | MIIM_STATE | MIIM_STRING | MIIM_SUBMENU | MIIM_FTYPE,
                        dwTypeData: PWSTR(text.as_mut_ptr()),
                        cch: text.len() as u32,
                        ..Default::default()
                    };
                    unsafe { GetMenuItemInfoW(menu, at, true, &mut info) }.unwrap();
                    Item {
                        text: String::from_utf16_lossy(&text[..info.cch as usize]),
                        id: info.wID as usize,
                        checked: info.fState.0 & MFS_CHECKED.0 != 0,
                        enabled: info.fState.0 & MFS_GRAYED.0 == 0,
                        separator: info.fType.0 & MFT_SEPARATOR.0 != 0,
                        sub: if info.hSubMenu.is_invalid() { Vec::new() } else { read(info.hSubMenu) },
                    }
                })
                .collect()
        }
    }

    use outside::{ANSWER, ASKED, CHOICE, COPIED, Item, MENUS, SAVED_FOV, SPAWN_FAILS, SPAWNED};

    fn model(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/tests/models").join(name)
    }

    fn bytes(name: &str) -> Vec<u8> {
        std::fs::read(model(name)).unwrap()
    }

    fn spot((x, y): (i32, i32)) -> isize {
        ((y as u16 as isize) << 16) | x as u16 as isize
    }

    fn notches(count: i16) -> usize {
        ((count * WHEEL_DELTA as i16) as u16 as usize) << 16
    }

    fn with_ctrl<T>(work: impl FnOnce() -> T) -> T {
        let mut keys = [0u8; 256];
        unsafe { GetKeyboardState(&mut keys) }.unwrap();
        keys[VK_CONTROL.0 as usize] = 0x80;
        unsafe { SetKeyboardState(&keys) }.unwrap();
        let result = work();
        keys[VK_CONTROL.0 as usize] = 0;
        unsafe { SetKeyboardState(&keys) }.unwrap();
        result
    }

    fn describe(camera: Camera) -> String {
        format!("target {} yaw {} pitch {} distance {}", camera.target, camera.yaw, camera.pitch, camera.distance)
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() <= 1e-4 * a.abs().max(b.abs()).max(1.0)
    }

    fn close_to(a: Vec3, b: Vec3) -> bool {
        (a - b).length() <= 1e-4 * a.length().max(b.length()).max(1.0)
    }

    fn same(a: Camera, b: Camera) -> bool {
        close_to(a.target, b.target) && close(a.yaw, b.yaw) && close(a.pitch, b.pitch) && close(a.distance, b.distance)
    }

    #[track_caller]
    fn assert_same(found: Camera, expected: Camera) {
        assert!(same(found, expected), "camera is {} but should be {}", describe(found), describe(expected));
    }

    fn label(item: &Item) -> &str {
        if item.separator { "-" } else { item.text.split('\t').next().unwrap() }
    }

    fn labels(items: &[Item]) -> Vec<&str> {
        items.iter().map(label).collect()
    }

    fn id_of(command: Command) -> usize {
        ENTRIES.iter().position(|entry| entry.command == command).unwrap() + 1
    }

    fn host(source: Source) -> (HWND, HWND) {
        let parent = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), None, WS_OVERLAPPED, 0, 0, 320, 240, None, None, None, None) }.unwrap();
        let window = Viewer::embed(parent, RECT { left: 0, top: 0, right: 300, bottom: 200 }, source, None).unwrap();
        (parent, window)
    }

    struct Kept {
        yaw: f32,
        pitch: f32,
        offset: Vec3,
        zoom: f32,
    }

    struct Test {
        window: HWND,
        parent: Option<HWND>,
        quit: Cell<bool>,
    }

    impl Test {
        fn new(source: Option<Source>) -> Self {
            isolate();
            outside::reset();
            let window = Viewer::create(None, WS_OVERLAPPEDWINDOW, (0, 0, 320, 240), source).unwrap();
            let test = Self { window, parent: None, quit: Cell::new(false) };
            test.loaded();
            test
        }

        fn open(name: &str) -> Self {
            let test = Self::new(Some(Source::File(model(name))));
            test.assert_shown();
            test
        }

        fn open_file(path: &Path) -> Self {
            Self::new(Some(Source::File(path.to_path_buf())))
        }

        fn embedded(source: Source) -> Self {
            isolate();
            outside::reset();
            let (parent, window) = host(source);
            let test = Self { window, parent: Some(parent), quit: Cell::new(false) };
            test.loaded();
            test
        }

        fn cell(&self) -> &RefCell<Viewer> {
            unsafe { cell_of(self.window) }.expect("the viewer window is gone")
        }

        fn viewer(&self) -> Ref<'_, Viewer> {
            self.cell().borrow()
        }

        fn alive(&self) -> bool {
            unsafe { IsWindow(Some(self.window)) }.as_bool()
        }

        fn pump(&self) {
            let mut message = MSG::default();
            while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                if message.message == WM_QUIT {
                    self.quit.set(true);
                    continue;
                }
                unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }

        fn send(&self, message: u32, wparam: usize, lparam: isize) {
            unsafe { SendMessageW(self.window, message, Some(WPARAM(wparam)), Some(LPARAM(lparam))) };
            self.pump();
        }

        fn wait(&self, done: impl Fn(&Viewer) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                self.pump();
                if done(&self.viewer()) {
                    return;
                }
                assert!(Instant::now() < deadline, "the viewer did not get there in time");
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        fn loaded(&self) {
            self.wait(|viewer| viewer.screen.is_some() && !viewer.loading && viewer.waiting.is_none());
        }

        fn reloaded(&self, after: u32) {
            self.wait(|viewer| viewer.load > after && viewer.screen.is_some() && !viewer.loading && viewer.waiting.is_none());
        }

        #[track_caller]
        fn assert_shown(&self) {
            let viewer = self.viewer();
            assert!(viewer.shown.is_some(), "nothing is shown: {:?}", viewer.failure);
            assert!(viewer.failure.is_none(), "{:?}", viewer.failure);
        }

        fn paint(&self) -> bool {
            let mut viewer = self.cell().borrow_mut();
            match viewer.paint() {
                Ok(busy) => busy,
                Err(error) => {
                    viewer.paint_failed(error);
                    false
                }
            }
        }

        fn settle(&self) -> usize {
            let failure = self.viewer().failure.clone();
            let deadline = Instant::now() + Duration::from_secs(60);
            let mut paints = 1;
            while self.paint() {
                paints += 1;
                assert!(Instant::now() < deadline, "the viewer never stopped drawing");
            }
            assert_eq!(self.viewer().failure, failure, "drawing changed what the viewer says");
            paints
        }

        fn key(&self, key: VIRTUAL_KEY) {
            self.send(WM_KEYDOWN, key.0 as usize, 0);
        }

        fn ctrl_key(&self, key: VIRTUAL_KEY) {
            with_ctrl(|| self.key(key));
        }

        fn drag(&self, down: u32, flags: u32, from: (i32, i32), to: (i32, i32)) {
            self.send(down, flags as usize, spot(from));
            for step in 1..=4 {
                self.send(WM_MOUSEMOVE, flags as usize, spot((from.0 + (to.0 - from.0) * step / 4, from.1 + (to.1 - from.1) * step / 4)));
            }
            self.send(down + 1, 0, spot(to));
        }

        fn right_click(&self, at: (i32, i32), answer: usize) -> Vec<Item> {
            ANSWER.set(answer);
            let before = MENUS.with_borrow(Vec::len);
            self.send(WM_RBUTTONDOWN, 0, spot(at));
            self.send(WM_RBUTTONUP, 0, spot(at));
            MENUS.with_borrow(|menus| {
                assert_eq!(menus.len(), before + 1, "no menu was shown");
                menus.last().unwrap().clone()
            })
        }

        fn camera(&self) -> Camera {
            self.viewer().camera
        }

        fn home(&self) -> Camera {
            self.viewer().home().unwrap()
        }

        fn middle(&self) -> (i32, i32) {
            let (width, height) = client_size(self.window);
            (width as i32 / 2, height as i32 / 2)
        }

        fn full_title(&self) -> String {
            window_text(self.window)
        }

        fn title(&self) -> String {
            let title = self.full_title();
            title.split(" (").next().unwrap_or_default().to_string()
        }

        fn stance(&self) -> Kept {
            let viewer = self.viewer();
            let camera = viewer.camera;
            let framed = viewer.framed(camera).unwrap();
            Kept { yaw: camera.yaw, pitch: camera.pitch, offset: (camera.target - framed.target) / framed.distance, zoom: camera.distance / framed.distance }
        }

        #[track_caller]
        fn assert_stance(&self, expected: &Kept) {
            let found = self.stance();
            assert!(close(found.yaw, expected.yaw) && close(found.pitch, expected.pitch), "angle changed");
            assert!(close(found.zoom, expected.zoom), "zoom {} became {}", expected.zoom, found.zoom);
            assert!(close_to(found.offset, expected.offset), "pan {} became {}", expected.offset, found.offset);
        }

        fn touch(&self) {
            self.drag(WM_LBUTTONDOWN, MK_LBUTTON.0, (100, 100), (150, 120));
            self.send(WM_MOUSEWHEEL, notches(2), 0);
            self.drag(WM_RBUTTONDOWN, 0, (100, 100), (125, 110));
        }

        fn rect(&self) -> RECT {
            let mut rect = RECT::default();
            unsafe { GetWindowRect(self.window, &mut rect) }.unwrap();
            rect
        }

        fn style(&self) -> u32 {
            unsafe { GetWindowLongPtrW(self.window, GWL_STYLE) as u32 }
        }

        fn notes(&self) -> Vec<Note> {
            self.viewer().notes()
        }
    }

    #[test]
    fn a_closed_preview_hands_its_renderer_to_the_next() {
        let first = Test::embedded(Source::File(model("still.glb")));
        let device = first.viewer().screen.as_ref().unwrap().renderer.gpu.device.clone();
        drop(first);
        let (parent, window) = host(Source::File(model("moving.glb")));
        let reused = unsafe { cell_of(window) }.unwrap().borrow().screen.as_ref().map(|screen| screen.renderer.gpu.device.clone());
        assert_eq!(reused, Some(device), "the second preview draws straight away with the first one's device");
        unsafe { DestroyWindow(parent) }.unwrap();
        let test = Test::embedded(Source::File(model("still.glb")));
        test.assert_shown();
    }

    impl Drop for Test {
        fn drop(&mut self) {
            unsafe {
                if self.alive() {
                    let _ = DestroyWindow(self.window);
                }
                if let Some(parent) = self.parent {
                    let _ = DestroyWindow(parent);
                }
            }
            self.pump();
        }
    }

    #[test]
    fn entries_are_consistent() {
        for (at, entry) in ENTRIES.iter().enumerate() {
            assert!(ENTRIES[..at].iter().all(|other| (other.key, other.ctrl) != (entry.key, entry.ctrl)), "{} shares a shortcut", entry.label);
            assert!(ENTRIES[..at].iter().all(|other| other.command != entry.command), "{} is listed twice", entry.label);
            assert_eq!(entry.shortcut.starts_with("Ctrl+"), entry.ctrl, "{}", entry.label);
        }
        assert!(ENTRIES.len() < WIRE_ITEMS);
        let window_only: Vec<&str> = ENTRIES.iter().filter(|entry| entry.window_only).map(|entry| entry.label).collect();
        assert_eq!(window_only, ["Open...", "Previous model in folder", "Next model in folder", "Reload", "Full screen", "Settings...", "Close"]);
        let styles: Vec<(Option<Wire>, &str)> = WIRES.to_vec();
        assert_eq!(styles, [(None, "Off"), (Some(Wire::Front), "Front only"), (Some(Wire::Through), "See through"), (Some(Wire::Alone), "Lines only")]);
    }

    #[test]
    fn numbers_are_grouped_in_thousands() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1,000");
        assert_eq!(grouped(123456), "123,456");
        assert_eq!(grouped(1234567), "1,234,567");
        assert_eq!(counted(1, "vertex", "vertices"), "1 vertex");
        assert_eq!(counted(0, "vertex", "vertices"), "0 vertices");
        assert_eq!(counted(2500, "vertex", "vertices"), "2,500 vertices");
    }

    #[test]
    fn an_empty_window_asks_for_a_model_and_stays_idle() {
        let test = Test::new(None);
        {
            let viewer = test.viewer();
            assert!(viewer.screen.as_ref().unwrap().renderer.gpu.software);
            for command in [Command::Previous, Command::Next, Command::Reload, Command::Reset, Command::Play, Command::NextClip, Command::Info, Command::Copy] {
                assert!(!viewer.offers(command));
            }
            for command in [Command::Open, Command::Floor, Command::Wireframe, Command::Background, Command::Fullscreen, Command::Settings, Command::Close] {
                assert!(viewer.offers(command));
            }
            assert!(viewer.checked(Command::Floor));
            assert!(!viewer.checked(Command::Wireframe) && !viewer.checked(Command::Info) && !viewer.checked(Command::Fullscreen) && !viewer.checked(Command::Play));
            assert_eq!(viewer.dark, system::prefers_dark());
            assert_eq!(viewer.checked(Command::Background), !viewer.dark);
        }
        assert_eq!(test.notes().iter().map(|note| note.text.as_str()).collect::<Vec<_>>(), [DROP_TEXT]);
        assert_eq!(test.viewer().buttons().iter().map(|button| (button.text, button.accent)).collect::<Vec<_>>(), [("Open a model", true), ("Settings", false)]);
        assert_eq!(test.settle(), 1);
        for key in [VK_R, VK_SPACE, VK_N, VK_I, VK_LEFT, VK_RIGHT, VK_F5] {
            test.key(key);
        }
        test.ctrl_key(VK_C);
        test.send(WM_MOUSEWHEEL, notches(1), 0);
        test.drag(WM_LBUTTONDOWN, MK_LBUTTON.0, (10, 10), (60, 40));
        test.drag(WM_MBUTTONDOWN, 0, (10, 10), (60, 40));
        test.send(WM_LBUTTONDBLCLK, 0, spot((20, 20)));
        assert_eq!(test.settle(), 1);
        let viewer = test.viewer();
        assert!(viewer.failure.is_none() && viewer.shown.is_none() && viewer.source.is_none() && !viewer.info);
        assert!(COPIED.with_borrow(Vec::is_empty));
    }

    #[test]
    fn a_still_model_draws_until_it_settles_then_stops() {
        let test = Test::open("still.glb");
        assert_eq!(test.full_title(), "still.glb (3,154 triangles, 3,314 vertices, 5 materials)");
        {
            let viewer = test.viewer();
            assert!(!viewer.shown.as_ref().unwrap().playing);
            for command in [Command::Previous, Command::Next, Command::Reload, Command::Reset, Command::Info, Command::Copy] {
                assert!(viewer.offers(command));
            }
            assert!(!viewer.offers(Command::Play) && !viewer.offers(Command::NextClip));
            assert!(viewer.watch.as_ref().is_some_and(|watch| watch.files.contains(&model("still.glb"))));
        }
        test.send(WM_PAINT, 0, 0);
        assert_eq!(test.viewer().sample, 1);
        assert!(test.settle() >= SAMPLES as usize - 1);
        assert_eq!(test.viewer().sample, SAMPLES);
        assert!(!test.paint());
        assert_eq!(test.viewer().sample, SAMPLES);
        test.key(VK_G);
        assert_eq!(test.viewer().sample, 0);
        assert_eq!(test.settle(), SAMPLES as usize);
        test.pump();
        assert!(!test.paint());
    }

    #[test]
    fn model_details_describe_the_model() {
        let test = Test::open("still.glb");
        assert!(!test.notes().iter().any(|note| note.place == Place::TopLeft));
        test.key(VK_I);
        assert!(test.viewer().info && test.viewer().checked(Command::Info));
        let details = test.notes().into_iter().find(|note| note.place == Place::TopLeft).expect("no details are shown").text;
        let lines: Vec<&str> = details.lines().collect();
        assert_eq!(lines.len(), 3, "{details}");
        assert!(lines[0].contains("triangles") && lines[0].contains("vertices"), "{details}");
        assert!(lines[1].contains("material") && lines[1].contains("texture"), "{details}");
        assert!(lines[2].ends_with(" m") && lines[2].matches(" x ").count() == 2, "{details}");
        test.settle();
        test.key(VK_I);
        assert!(!test.notes().iter().any(|note| note.place == Place::TopLeft));
    }

    #[test]
    fn an_animated_model_plays_by_default_and_can_pause_and_switch() {
        let test = Test::open("moving.glb");
        {
            let viewer = test.viewer();
            let shown = viewer.shown.as_ref().unwrap();
            assert!(shown.playing && shown.clip == 0);
            assert_eq!(viewer.clips(), 3);
            assert!(viewer.offers(Command::Play) && viewer.offers(Command::NextClip) && viewer.checked(Command::Play));
            assert!(shown.details().contains("(1 of 3)"));
        }
        for _ in 0..30 {
            assert!(test.paint(), "an animation stopped drawing");
        }
        let time = test.viewer().shown.as_ref().unwrap().time;
        std::thread::sleep(Duration::from_millis(30));
        test.paint();
        assert!(test.viewer().shown.as_ref().unwrap().time > time);
        test.key(VK_SPACE);
        assert!(!test.viewer().shown.as_ref().unwrap().playing && !test.viewer().checked(Command::Play));
        test.settle();
        let paused = test.viewer().shown.as_ref().unwrap().time;
        std::thread::sleep(Duration::from_millis(30));
        test.settle();
        assert_eq!(test.viewer().shown.as_ref().unwrap().time, paused);
        test.key(VK_SPACE);
        assert!(test.viewer().shown.as_ref().unwrap().playing);
        assert!(test.paint());
        let mut clips = Vec::new();
        for _ in 0..3 {
            test.key(VK_SPACE);
            test.key(VK_N);
            let viewer = test.viewer();
            let shown = viewer.shown.as_ref().unwrap();
            assert!(shown.playing && shown.time == 0.0);
            clips.push(shown.clip);
        }
        assert_eq!(clips, [1, 2, 0]);
        test.key(VK_N);
        assert!(test.viewer().shown.as_ref().unwrap().details().contains("(2 of 3)"));
    }

    #[test]
    fn a_found_update_is_only_installed_once_accepted() {
        let test = Test::open("still.glb");
        let found = || Arrival::Found(Ok(Some(update::Release::named("9.9.9"))));
        let installed = |viewer: &Viewer| viewer.notes().iter().any(|note| note.text == "FocusViewer 9.9.9 is installed and opens next time");
        for how in [PutOff::RemindLater, PutOff::Ignore] {
            outside::DECISION.set(Decision::PutOff(how));
            test.viewer().fetch(found);
            test.wait(|_| outside::OFFERED.with_borrow(|offered| !offered.is_empty()));
            assert_eq!(outside::OFFERED.take(), ["9.9.9"]);
            test.pump();
            assert!(!installed(&test.viewer()), "an update was installed after {how:?}");
            assert_eq!(outside::PUT_OFF.take(), [("9.9.9".into(), how)]);
        }
        outside::DECISION.set(Decision::Update);
        test.viewer().fetch(found);
        test.wait(installed);
        assert_eq!(outside::OFFERED.take(), ["9.9.9"]);
        assert!(outside::PUT_OFF.take().is_empty());
    }

    #[test]
    fn an_installed_update_offers_to_clear_the_thumbnails() {
        let test = Test::open("still.glb");
        let updated = || Arrival::Updated(Ok("9.9.9".into()));
        let cleared = |viewer: &Viewer| viewer.notes().iter().any(|note| note.text == ui::setup::CLEARED);
        test.viewer().fetch(|| Arrival::Updated(Err(anyhow!("the download stopped"))));
        test.wait(|viewer| viewer.notes().iter().any(|note| note.text == "FocusViewer could not update: the download stopped"));
        assert!(outside::CLEAR_OFFERS.take().is_empty());
        test.viewer().fetch(updated);
        test.wait(|_| outside::CLEAR_OFFERS.with_borrow(|offers| !offers.is_empty()));
        assert_eq!(outside::CLEAR_OFFERS.take(), ["9.9.9"]);
        test.pump();
        assert!(!cleared(&test.viewer()), "the thumbnails were cleared without a yes");
        outside::ACCEPT_CLEARING.set(true);
        test.viewer().fetch(updated);
        test.wait(cleared);
        test.viewer().fetch(|| Arrival::Cleared(Err(anyhow!("the cache is locked"))));
        test.wait(|viewer| viewer.notes().iter().any(|note| note.text == "Thumbnails could not be cleared: the cache is locked"));
    }

    #[test]
    fn an_open_menu_gets_quiet_moments_while_an_animation_plays() {
        assert_eq!(next_frame(true, true, false), Some(Next::Now));
        assert_eq!(next_frame(true, true, true), Some(Next::After(MENU_FRAME)));
        assert_eq!(next_frame(true, false, false), Some(Next::After(OCCLUDED_WAIT)));
        assert_eq!(next_frame(true, false, true), Some(Next::After(OCCLUDED_WAIT)));
        assert_eq!(next_frame(false, true, true), None);
        let test = Test::open("moving.glb");
        test.send(WM_ENTERMENULOOP, 1, 0);
        assert!(test.viewer().in_menu);
        let time = test.viewer().shown.as_ref().unwrap().time;
        std::thread::sleep(Duration::from_millis(30));
        assert!(test.paint(), "the animation stopped while the menu was open");
        assert!(test.viewer().shown.as_ref().unwrap().time > time);
        test.send(WM_EXITMENULOOP, 1, 0);
        assert!(!test.viewer().in_menu);
    }

    #[test]
    fn an_animated_texture_plays_by_default() {
        let test = Test::open("pack/assets/minecraft/models/block/lamp.json");
        {
            let viewer = test.viewer();
            let shown = viewer.shown.as_ref().unwrap();
            assert!(shown.model.flips() && viewer.clips() == 0 && shown.playing);
            assert!(viewer.offers(Command::Play) && viewer.checked(Command::Play) && !viewer.offers(Command::NextClip));
        }
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(300) {
            assert!(test.paint(), "an animated texture stopped drawing");
        }
        assert!(test.viewer().shown.as_ref().unwrap().flipped > 0.0);
        test.key(VK_SPACE);
        test.settle();
        assert!(!test.paint());
    }

    #[test]
    fn the_materials_menu_hides_and_shows_each_material() {
        let test = Test::open("still.glb");
        let names = test.viewer().shown.as_ref().unwrap().names.clone();
        assert!(names.len() > 1);
        let materials = |test: &Test| test.right_click((50, 50), 0).into_iter().find(|item| label(item) == "Materials").unwrap().sub;
        let listed = materials(&test);
        assert_eq!(labels(&listed), ["Grid view", "-"].into_iter().chain(names.iter().map(String::as_str)).collect::<Vec<_>>());
        assert_eq!(listed[0].id, id_of(Command::Materials));
        assert_eq!(listed[2..].iter().map(|item| item.id).collect::<Vec<_>>(), (MATERIAL_ITEMS..MATERIAL_ITEMS + names.len()).collect::<Vec<_>>());
        assert!(listed[2..].iter().all(|item| item.checked));
        test.right_click((50, 50), MATERIAL_ITEMS + 1);
        assert!(test.viewer().hidden.contains(&names[1]));
        assert_eq!(materials(&test)[2..].iter().map(|item| item.checked).collect::<Vec<_>>(), (0..names.len()).map(|index| index != 1).collect::<Vec<_>>());
        let load = test.viewer().load;
        test.key(VK_F5);
        test.reloaded(load);
        test.assert_shown();
        assert!(test.viewer().hidden.contains(&names[1]), "a reload keeps materials hidden");
        let load = test.viewer().load;
        test.right_click((50, 50), id_of(Command::Materials));
        test.reloaded(load);
        test.assert_shown();
        assert!(test.viewer().grid());
        let listed = materials(&test);
        assert!(listed[0].checked);
        assert!(listed.iter().any(|item| label(item) == names[1] && !item.checked), "the grid keeps the material hidden");
        test.right_click((50, 50), MATERIAL_ITEMS + listed[2..].iter().position(|item| label(item) == names[1]).unwrap());
        assert!(test.viewer().hidden.is_empty());
    }

    #[test]
    fn hidden_materials_stay_hidden_in_the_next_model_only_if_it_has_them() {
        let folder = Folder::new("window-hidden");
        let first = folder.write("a.glb", bytes("still.glb"));
        folder.write("b.glb", bytes("still.glb"));
        folder.write("c.stl", bytes("tetra.stl"));
        let test = Test::open_file(&first);
        test.assert_shown();
        let names = test.viewer().shown.as_ref().unwrap().names.clone();
        test.right_click((50, 50), MATERIAL_ITEMS + 1);
        let step = |key: VIRTUAL_KEY| {
            let load = test.viewer().load;
            test.key(key);
            test.reloaded(load);
            test.assert_shown();
        };
        step(VK_RIGHT);
        assert_eq!(test.viewer().hidden.iter().collect::<Vec<_>>(), [&names[1]], "the next model has the same material, so it stays hidden");
        step(VK_RIGHT);
        assert!(!test.viewer().shown.as_ref().unwrap().names.contains(&names[1]));
        assert!(test.viewer().hidden.is_empty(), "a model without the material forgets it was hidden");
        step(VK_LEFT);
        assert!(test.viewer().hidden.is_empty());
    }

    #[test]
    fn m_shows_a_model_as_its_materials_and_back() {
        let test = Test::open("still.glb");
        let load = test.viewer().load;
        test.key(VK_M);
        test.reloaded(load);
        test.assert_shown();
        {
            let viewer = test.viewer();
            assert!(viewer.grid() && viewer.checked(Command::Materials));
            let shown = viewer.shown.as_ref().unwrap();
            assert!(shown.model.cells > 1 && shown.model.cells == shown.scene.swatches.len());
        }
        assert!(test.full_title().contains(" materials, "), "{}", test.full_title());
        assert!(test.camera() == test.home(), "the grid opens framed");
        let load = test.viewer().load;
        test.key(VK_M);
        test.reloaded(load);
        test.assert_shown();
        assert!(!test.viewer().grid() && !test.viewer().checked(Command::Materials));
        assert_eq!(test.full_title(), "still.glb (3,154 triangles, 3,314 vertices, 5 materials)");
        assert!(!Test::open("tex.mtl").viewer().offers(Command::Materials), "a materials file is already a grid");
    }

    #[test]
    fn a_material_library_shows_a_grid_of_swatches() {
        let test = Test::open("tex.mtl");
        {
            let viewer = test.viewer();
            assert!(viewer.grid());
            assert_eq!(viewer.aspect(), 1.0);
            let shown = viewer.shown.as_ref().unwrap();
            assert_eq!(shown.model.cells, 10);
            assert!(shown.details().starts_with("10 materials, "), "{}", shown.details());
            assert!(!shown.playing && !viewer.offers(Command::Play));
        }
        let names: Vec<String> = test.notes().into_iter().filter(|note| matches!(note.place, Place::Under { .. })).map(|note| note.text).collect();
        assert!(!names.is_empty(), "the swatches have no names");
        assert!(names.iter().all(|name| test.viewer().shown.as_ref().unwrap().scene.swatches.contains(name)));
        test.settle();
        let home = test.camera();
        test.drag(WM_RBUTTONDOWN, 0, (100, 100), (160, 140));
        assert_same(test.camera(), home);
        assert!(MENUS.with_borrow(Vec::is_empty));
        test.send(WM_LBUTTONDBLCLK, 0, spot(test.middle()));
        assert!(test.viewer().glide.is_some() && test.viewer().untouched);
        test.settle();
        assert_same(test.camera(), home);
    }

    #[test]
    fn the_wireframe_key_cycles_through_every_style() {
        let test = Test::open("still.glb");
        let mut seen = vec![test.viewer().wireframe];
        for _ in 0..4 {
            test.key(VK_W);
            let viewer = test.viewer();
            assert_eq!(viewer.checked(Command::Wireframe), viewer.wireframe.is_some());
            seen.push(viewer.wireframe);
            drop(viewer);
            test.settle();
        }
        assert_eq!(seen, [None, Some(Wire::Front), Some(Wire::Through), Some(Wire::Alone), None]);
    }

    #[test]
    fn floor_and_background_toggle_and_redraw() {
        let test = Test::open("still.glb");
        test.settle();
        let dark = test.viewer().dark;
        test.key(VK_G);
        assert!(!test.viewer().floor && !test.viewer().checked(Command::Floor) && test.viewer().sample == 0);
        test.settle();
        test.key(VK_G);
        assert!(test.viewer().floor);
        test.key(VK_B);
        assert_eq!(test.viewer().dark, !dark);
        assert_eq!(test.viewer().checked(Command::Background), dark);
        assert_eq!(test.viewer().sample, 0);
        test.settle();
        test.key(VK_B);
        assert_eq!(test.viewer().dark, dark);
        test.settle();
    }

    #[test]
    fn ctrl_picks_which_command_a_key_runs() {
        let test = Test::open("still.glb");
        test.settle();
        test.ctrl_key(VK_W);
        assert_eq!(test.viewer().wireframe, None);
        test.ctrl_key(VK_G);
        assert!(test.viewer().floor);
        test.touch();
        let touched = test.camera();
        test.ctrl_key(VK_R);
        assert!(test.viewer().glide.is_none());
        assert_same(test.camera(), touched);
        test.key(VK_C);
        assert!(COPIED.with_borrow(Vec::is_empty));
        test.settle();
        test.ctrl_key(VK_C);
        assert_eq!(COPIED.take(), [client_size(test.window)]);
        assert!(test.viewer().failure.is_none());
        test.key(VK_OEM_COMMA);
        assert!(SPAWNED.with_borrow(Vec::is_empty));
        test.ctrl_key(VK_OEM_COMMA);
        let program = std::env::current_exe().unwrap().into_os_string();
        assert_eq!(SPAWNED.take(), [(program, vec![std::ffi::OsString::from(SETUP)])]);
        test.key(VK_O);
        assert_eq!(ASKED.get(), 0);
        test.ctrl_key(VK_O);
        assert_eq!(ASKED.get(), 1);
        assert_eq!(test.title(), "still.glb");
        CHOICE.set(Some(model("pillar.glb")));
        test.ctrl_key(VK_O);
        assert_eq!(ASKED.get(), 2);
        test.loaded();
        test.assert_shown();
        assert_eq!(test.title(), "pillar.glb");
    }

    #[test]
    fn settings_that_cannot_start_say_so() {
        let test = Test::open("still.glb");
        SPAWN_FAILS.set(true);
        test.ctrl_key(VK_OEM_COMMA);
        let failure = test.viewer().failure.clone().expect("no failure is shown");
        assert!(failure.starts_with("Settings could not be opened."), "{failure}");
        assert!(test.notes().iter().any(|note| note.place == Place::Middle && note.text == failure));
        test.settle();
    }

    #[test]
    fn mouse_drags_orbit_pan_and_dolly() {
        let test = Test::open("still.glb");
        test.settle();
        let home = test.camera();
        assert!(test.viewer().untouched);
        test.drag(WM_LBUTTONDOWN, MK_LBUTTON.0, (100, 100), (160, 130));
        let orbited = test.camera();
        assert!(!close(orbited.yaw, home.yaw) && !close(orbited.pitch, home.pitch));
        assert!(close_to(orbited.target, home.target) && close(orbited.distance, home.distance));
        assert!(!test.viewer().untouched && test.viewer().sample == 0);
        test.drag(WM_RBUTTONDOWN, 0, (100, 100), (160, 130));
        let panned = test.camera();
        assert!(!close_to(panned.target, orbited.target));
        assert!(close(panned.yaw, orbited.yaw) && close(panned.pitch, orbited.pitch) && close(panned.distance, orbited.distance));
        assert!(MENUS.with_borrow(Vec::is_empty));
        for flags in [MK_SHIFT.0, MK_CONTROL.0] {
            let before = test.camera();
            test.drag(WM_LBUTTONDOWN, flags, (100, 100), (130, 90));
            let after = test.camera();
            assert!(!close_to(after.target, before.target) && close(after.yaw, before.yaw), "a modified left drag should pan");
            let before = after;
            test.drag(WM_RBUTTONDOWN, flags, (100, 100), (130, 90));
            let after = test.camera();
            assert!(close_to(after.target, before.target) && !close(after.yaw, before.yaw), "a modified right drag should orbit");
        }
        let before = test.camera();
        test.drag(WM_MBUTTONDOWN, 0, (100, 150), (100, 100));
        let closer = test.camera();
        assert!(closer.distance < before.distance && close_to(closer.target, before.target) && close(closer.yaw, before.yaw));
        test.drag(WM_MBUTTONDOWN, 0, (100, 100), (100, 150));
        assert!(close(test.camera().distance, before.distance));
        test.send(WM_RBUTTONDOWN, 0, spot((100, 100)));
        test.send(WM_MOUSEMOVE, 0, spot((102, 101)));
        assert_same(test.camera(), before);
        test.send(WM_MOUSEMOVE, 0, spot((110, 100)));
        assert!(!close_to(test.camera().target, before.target));
        test.send(WM_RBUTTONUP, 0, spot((110, 100)));
        assert!(MENUS.with_borrow(Vec::is_empty));
        test.settle();
    }

    #[test]
    fn the_wheel_zooms_at_once_and_stops_a_glide() {
        let test = Test::open("still.glb");
        test.settle();
        let start = test.camera();
        test.send(WM_MOUSEWHEEL, notches(1), 0);
        let closer = test.camera();
        assert!(close(closer.distance, start.distance * 0.95f32.powf(WHEEL)));
        assert!(test.viewer().glide.is_none() && !test.viewer().untouched);
        test.send(WM_MOUSEWHEEL, notches(-1), 0);
        assert!(close(test.camera().distance, start.distance));
        test.send(WM_MOUSEWHEEL, notches(3), 0);
        test.key(VK_R);
        assert!(test.viewer().glide.is_some());
        test.send(WM_MOUSEWHEEL, notches(1), 0);
        assert!(test.viewer().glide.is_none());
        let radius = test.viewer().shown.as_ref().unwrap().model.radius;
        for _ in 0..200 {
            test.send(WM_MOUSEWHEEL, notches(1), 0);
        }
        assert!(test.camera().distance >= radius * 1e-3 * 0.999);
        for _ in 0..400 {
            test.send(WM_MOUSEWHEEL, notches(-1), 0);
        }
        assert!(test.camera().distance <= radius * 60.0 * 1.001);
        test.settle();
    }

    #[test]
    fn reset_glides_back_home() {
        let test = Test::open("still.glb");
        test.settle();
        let home = test.camera();
        assert_same(home, test.home());
        test.touch();
        let touched = test.camera();
        assert!(!same(touched, home));
        test.key(VK_R);
        assert!(test.viewer().glide.is_some() && test.viewer().untouched);
        assert_same(test.camera(), touched);
        std::thread::sleep(Duration::from_millis((GLIDE * 400.0) as u64));
        test.paint();
        let midway = test.camera();
        assert!(!same(midway, touched) && !same(midway, home), "the camera should be part way home");
        test.settle();
        assert!(test.viewer().glide.is_none());
        assert_same(test.camera(), home);
    }

    #[test]
    fn a_double_click_centres_on_the_model_or_resets_on_the_background() {
        let test = Test::open("still.glb");
        test.settle();
        let home = test.camera();
        test.send(WM_LBUTTONDBLCLK, 0, spot(test.middle()));
        let target = test.viewer().glide.as_ref().expect("a double click on the model should glide").to.target;
        assert!(!close_to(target, home.target) && !test.viewer().untouched);
        test.settle();
        let centred = test.camera();
        assert!(close_to(centred.target, target) && close(centred.yaw, home.yaw) && close(centred.distance, home.distance));
        test.send(WM_LBUTTONDBLCLK, 0, spot((1, 1)));
        assert!(test.viewer().untouched);
        test.settle();
        assert_same(test.camera(), home);
    }

    #[test]
    fn losing_the_mouse_capture_ends_a_drag() {
        let test = Test::open("still.glb");
        test.settle();
        test.send(WM_LBUTTONDOWN, MK_LBUTTON.0 as usize, spot((100, 100)));
        assert!(test.viewer().drag.is_some());
        assert_eq!(unsafe { GetCapture() }, test.window);
        test.send(WM_CAPTURECHANGED, 0, 0);
        assert!(test.viewer().drag.is_none());
        let before = test.camera();
        test.send(WM_MOUSEMOVE, MK_LBUTTON.0 as usize, spot((160, 140)));
        test.send(WM_LBUTTONUP, 0, spot((160, 140)));
        assert_same(test.camera(), before);
        test.send(WM_LBUTTONDOWN, MK_LBUTTON.0 as usize, spot((100, 100)));
        test.send(WM_LBUTTONUP, 0, spot((100, 100)));
        assert!(test.viewer().drag.is_none());
        assert_ne!(unsafe { GetCapture() }, test.window);
    }

    #[test]
    fn the_right_click_menu_lists_what_can_be_done() {
        let test = Test::open("still.glb");
        let items = test.right_click((50, 50), 0);
        assert_eq!(labels(&items), ["Open...", "Previous model in folder", "Next model in folder", "Reload", "-", "Reset view", "-", "Floor shadow", "Wireframe", "Invert faces", "Materials", "FOV", "Light background", "Details", "-", "Copy image", "Full screen", "Settings...", "Close"]);
        let dark = test.viewer().dark;
        for item in items.iter().filter(|item| !item.separator) {
            let entry = ENTRIES.iter().find(|entry| entry.label == label(item)).unwrap();
            assert_eq!(item.text, format!("{}\t{}", entry.label, entry.shortcut));
            if entry.command == Command::Wireframe {
                assert_eq!(labels(&item.sub), ["Off", "Front only", "See through", "Lines only"]);
                assert_eq!(item.sub.iter().map(|style| style.id).collect::<Vec<_>>(), [WIRE_ITEMS, WIRE_ITEMS + 1, WIRE_ITEMS + 2, WIRE_ITEMS + 3]);
                assert_eq!(item.sub.iter().map(|style| style.checked).collect::<Vec<_>>(), [true, false, false, false]);
                continue;
            }
            if entry.command == Command::Materials {
                assert_eq!(labels(&item.sub)[..2], ["Grid view", "-"]);
                assert!(!item.sub[0].checked);
                continue;
            }
            if entry.command == Command::Wider {
                assert_eq!(labels(&item.sub), ["Orthographic", "15\u{b0}", "30\u{b0} - default", "45\u{b0}", "60\u{b0}", "90\u{b0}", "120\u{b0}", "150\u{b0}"]);
                assert_eq!(item.sub.iter().map(|field| field.id).collect::<Vec<_>>(), (FIELD_ITEMS..FIELD_ITEMS + FIELDS.len()).collect::<Vec<_>>());
                continue;
            }
            assert_eq!(item.id, id_of(entry.command));
            assert!(item.sub.is_empty());
            let checked = match entry.command {
                Command::Floor => true,
                Command::Background => !dark,
                _ => false,
            };
            assert_eq!(item.checked, checked, "{}", entry.label);
        }
        test.key(VK_W);
        test.key(VK_I);
        let items = test.right_click((50, 50), 0);
        let wireframe = items.iter().find(|item| label(item) == "Wireframe").unwrap();
        assert_eq!(wireframe.sub.iter().map(|style| style.checked).collect::<Vec<_>>(), [false, true, false, false]);
        assert!(items.iter().find(|item| label(item) == "Details").unwrap().checked);
    }

    #[test]
    fn the_right_click_menu_runs_the_chosen_command() {
        let test = Test::open("still.glb");
        test.right_click((50, 50), id_of(Command::Info));
        assert!(test.viewer().info);
        test.right_click((50, 50), WIRE_ITEMS + 2);
        assert_eq!(test.viewer().wireframe, Some(Wire::Through));
        test.right_click((50, 50), WIRE_ITEMS + 3);
        assert_eq!(test.viewer().wireframe, Some(Wire::Alone));
        test.right_click((50, 50), WIRE_ITEMS);
        assert_eq!(test.viewer().wireframe, None);
        test.right_click((50, 50), WIRE_TOGGLE);
        assert_eq!(test.viewer().wireframe, Some(Wire::Alone), "clicking Wireframe brings back the last style");
        test.right_click((50, 50), WIRE_TOGGLE);
        assert_eq!(test.viewer().wireframe, None);
        test.right_click((50, 50), id_of(Command::Invert));
        assert!(test.viewer().invert && test.viewer().checked(Command::Invert));
        test.key(VK_F);
        assert!(!test.viewer().invert);
        test.right_click((50, 50), FIELD_ITEMS + 4);
        assert_eq!(test.camera().fov, 60.0);
        assert!((test.camera().distance - test.home().distance).abs() < test.home().distance * 1e-3, "the model stays framed the same way");
        assert_eq!(SAVED_FOV.get(), Some(60.0));
        assert!(test.notes().iter().any(|note| note.text == "FOV: 60\u{b0}"));
        let menu = MENUS.with_borrow(|menus| menus.last().cloned()).unwrap();
        let fields = &menu.iter().find(|item| item.text.starts_with("FOV\t")).unwrap().sub;
        assert_eq!(fields.iter().map(|item| (item.text.as_str(), item.checked)).collect::<Vec<_>>()[..3], [("Orthographic", false), ("15\u{b0}", false), ("30\u{b0} - default", true)]);
        for _ in 0..4 {
            test.key(VK_OEM_6);
        }
        assert_eq!(test.camera().fov, 150.0, "wider stops at the widest");
        for _ in 0..FIELDS.len() {
            test.key(VK_OEM_4);
        }
        assert!(test.camera().orthographic(), "narrower ends at orthographic");
        let next = Test::open("pillar.glb");
        assert!(next.camera().orthographic(), "a new window starts with the saved field of view");
        assert_eq!(next.home().fov, 0.0);
        test.key(VK_OEM_6);
        test.key(VK_OEM_6);
        assert_eq!(test.camera().fov, 30.0);
        test.right_click((50, 50), id_of(Command::Floor));
        assert!(!test.viewer().floor);
        test.right_click((50, 50), 0);
        assert!(!test.viewer().floor && test.viewer().failure.is_none());
        test.right_click((50, 50), id_of(Command::Settings));
        assert_eq!(SPAWNED.with_borrow(Vec::len), 1);
        let load = test.viewer().load;
        test.right_click((50, 50), id_of(Command::Reload));
        test.reloaded(load);
        test.assert_shown();
        test.settle();
        test.right_click((50, 50), id_of(Command::Copy));
        assert_eq!(COPIED.with_borrow(Vec::len), 1);
        test.right_click((50, 50), id_of(Command::Close));
        assert!(!test.alive());
    }

    fn middle_of(test: &Test, index: usize) -> (i32, i32) {
        let [left, top, right, bottom] = test.viewer().button_place(index);
        (((left + right) / 2.0) as i32, ((top + bottom) / 2.0) as i32)
    }

    #[test]
    fn an_empty_window_has_buttons_to_open_a_model_and_the_settings() {
        let test = Test::new(None);
        let (open, settings) = (middle_of(&test, 0), middle_of(&test, 1));
        test.send(WM_LBUTTONDOWN, 0, spot(settings));
        test.send(WM_LBUTTONUP, 0, spot(settings));
        SPAWNED.with_borrow(|spawned| assert_eq!(spawned.iter().map(|(_, args)| args.clone()).collect::<Vec<_>>(), [vec![std::ffi::OsString::from(SETUP)]]));
        CHOICE.set(Some(model("pillar.glb")));
        test.send(WM_LBUTTONDOWN, 0, spot(open));
        assert_eq!(ASKED.get(), 0, "a button acts when it is let go");
        test.send(WM_LBUTTONUP, 0, spot(open));
        assert_eq!(ASKED.get(), 1);
        test.loaded();
        assert!(test.viewer().shown.is_some() && test.viewer().buttons().is_empty() && test.notes().is_empty());
        test.send(WM_LBUTTONDOWN, 0, spot(settings));
        assert!(test.viewer().drag.is_some(), "the model can be dragged where the buttons were");
        test.send(WM_LBUTTONUP, 0, spot(settings));
        assert_eq!(SPAWNED.with_borrow(Vec::len), 1);
    }

    #[test]
    fn the_buttons_show_the_mouse_and_can_be_backed_out_of() {
        let test = Test::new(None);
        let looks = || test.viewer().buttons().iter().map(|button| button.look).collect::<Vec<_>>();
        let (open, settings) = (middle_of(&test, 0), middle_of(&test, 1));
        assert!(looks() == [Look::Plain, Look::Plain]);
        test.send(WM_MOUSEMOVE, 0, spot(open));
        assert!(looks() == [Look::Hot, Look::Plain]);
        test.send(WM_LBUTTONDOWN, 0, spot(open));
        assert!(looks() == [Look::Pressed, Look::Plain]);
        test.send(WM_MOUSEMOVE, 0, spot(settings));
        assert!(looks() == [Look::Plain, Look::Plain]);
        test.send(WM_LBUTTONUP, 0, spot(settings));
        assert!(looks() == [Look::Plain, Look::Hot]);
        test.send(WM_MOUSELEAVE, 0, 0);
        assert!(looks() == [Look::Plain, Look::Plain]);
        assert_eq!((ASKED.get(), SPAWNED.with_borrow(Vec::len)), (0, 0));
    }

    #[test]
    fn the_right_click_menu_groups_stay_apart_without_a_model() {
        let test = Test::new(None);
        let items = test.right_click((50, 50), 0);
        assert_eq!(labels(&items), ["Open...", "-", "Floor shadow", "Wireframe", "Invert faces", "FOV", "Light background", "-", "Full screen", "Settings...", "Close"]);
    }

    #[test]
    fn the_right_click_menu_offers_animation_for_animated_models() {
        let test = Test::open("moving.glb");
        let items = test.right_click((50, 50), id_of(Command::NextClip));
        let play = items.iter().find(|item| label(item) == "Play animation").expect("no play entry");
        assert!(play.checked);
        assert!(items.iter().any(|item| label(item) == "Next animation"));
        assert_eq!(test.viewer().shown.as_ref().unwrap().clip, 1);
        test.right_click((50, 50), id_of(Command::Play));
        assert!(!test.viewer().shown.as_ref().unwrap().playing);
    }

    #[test]
    fn an_embedded_viewer_leaves_out_window_commands() {
        let test = Test::embedded(Source::Bytes(Arc::new(bytes("still.glb"))));
        test.assert_shown();
        let items = test.right_click((50, 50), 0);
        assert_eq!(labels(&items), ["Reset view", "-", "Floor shadow", "Wireframe", "Invert faces", "Materials", "FOV", "Light background", "Details", "-", "Copy image"]);
        let load = test.viewer().load;
        for key in [VK_ESCAPE, VK_F5, VK_F11, VK_LEFT, VK_RIGHT] {
            test.key(key);
        }
        test.ctrl_key(VK_O);
        test.ctrl_key(VK_OEM_COMMA);
        test.send(WM_SYSKEYDOWN, VK_RETURN.0 as usize, 0);
        assert!(test.alive() && test.viewer().windowed.is_none() && test.viewer().load == load);
        assert_eq!(ASKED.get(), 0);
        assert!(SPAWNED.with_borrow(Vec::is_empty));
        test.key(VK_W);
        assert_eq!(test.viewer().wireframe, Some(Wire::Front));
        test.settle();
        test.ctrl_key(VK_C);
        assert_eq!(COPIED.take(), [client_size(test.window)]);
        test.touch();
        test.key(VK_R);
        assert!(test.viewer().glide.is_some());
        test.settle();
        unsafe { DestroyWindow(test.window) }.unwrap();
        test.pump();
        assert!(!test.quit.get());
    }

    #[test]
    fn an_embedded_viewer_does_not_take_the_keyboard_focus() {
        let test = Test::embedded(Source::File(model("moving.glb")));
        test.assert_shown();
        for _ in 0..5 {
            test.paint();
        }
        test.pump();
        assert!(unsafe { GetFocus() }.is_invalid(), "opening the viewer took the focus");
        test.send(WM_LBUTTONDOWN, MK_LBUTTON.0 as usize, spot((50, 50)));
        test.send(WM_LBUTTONUP, 0, spot((50, 50)));
        assert_eq!(unsafe { GetFocus() }, test.window);
    }

    #[test]
    fn escape_closes_the_window() {
        let test = Test::open("still.glb");
        test.key(VK_ESCAPE);
        assert!(!test.alive());
        assert!(test.quit.get());
    }

    #[test]
    fn full_screen_fills_the_monitor_and_escape_leaves_it_first() {
        let test = Test::open("still.glb");
        let windowed = test.rect();
        let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        assert!(unsafe { GetMonitorInfoW(MonitorFromWindow(test.window, MONITOR_DEFAULTTONEAREST), &mut monitor) }.as_bool());
        let leave = |how: &dyn Fn()| {
            test.cell().borrow_mut().windowed.as_mut().unwrap().showCmd = SW_HIDE.0 as u32;
            how();
            assert!(test.alive() && test.viewer().windowed.is_none() && !test.viewer().checked(Command::Fullscreen));
            assert_eq!(test.style() & WS_OVERLAPPEDWINDOW.0, WS_OVERLAPPEDWINDOW.0);
            assert_eq!(test.rect(), windowed);
        };
        let enter = |how: &dyn Fn()| {
            how();
            assert!(test.viewer().windowed.is_some() && test.viewer().checked(Command::Fullscreen));
            assert_eq!(test.style() & WS_CAPTION.0, 0);
            assert_eq!(test.rect(), monitor.rcMonitor);
        };
        enter(&|| test.key(VK_F11));
        leave(&|| test.key(VK_ESCAPE));
        enter(&|| test.send(WM_SYSKEYDOWN, VK_RETURN.0 as usize, 0));
        leave(&|| test.send(WM_SYSKEYDOWN, VK_RETURN.0 as usize, 0));
        enter(&|| test.right_click((50, 50), id_of(Command::Fullscreen)).clear());
        let items = test.right_click((50, 50), 0);
        assert!(items.iter().find(|item| label(item) == "Full screen").unwrap().checked);
        leave(&|| test.key(VK_F11));
        assert!(!unsafe { IsWindowVisible(test.window) }.as_bool());
    }

    #[test]
    fn stepping_through_a_folder_keeps_the_view_and_wraps_around() {
        let folder = Folder::new("window-step");
        let first = folder.write("1 still.glb", bytes("still.glb"));
        folder.write("2 pillar.glb", bytes("pillar.glb"));
        folder.write("10 moving.glb", bytes("moving.glb"));
        folder.write("notes.txt", "not a model");
        let test = Test::open_file(&first);
        test.assert_shown();
        test.touch();
        let stance = test.stance();
        let mut titles = Vec::new();
        for key in [VK_RIGHT, VK_RIGHT, VK_RIGHT, VK_LEFT, VK_LEFT] {
            test.key(key);
            test.loaded();
            test.assert_shown();
            test.assert_stance(&stance);
            assert!(!test.viewer().untouched);
            titles.push(test.title());
        }
        assert_eq!(titles, ["2 pillar.glb", "10 moving.glb", "1 still.glb", "10 moving.glb", "2 pillar.glb"]);
        test.settle();
    }

    #[test]
    fn a_broken_model_shows_an_error_and_stepping_carries_on() {
        let folder = Folder::new("window-broken-step");
        let first = folder.write("1.glb", bytes("still.glb"));
        folder.write("2.glb", "this is not a model at all");
        folder.write("3.glb", bytes("pillar.glb"));
        let test = Test::open_file(&first);
        test.assert_shown();
        test.touch();
        let stance = test.stance();
        test.key(VK_RIGHT);
        test.loaded();
        {
            let viewer = test.viewer();
            assert!(viewer.shown.is_none());
            let failure = viewer.failure.as_ref().expect("a broken model should say so");
            assert!(failure.starts_with("This model could not be opened."), "{failure}");
            assert!(viewer.offers(Command::Next) && viewer.offers(Command::Reload) && !viewer.offers(Command::Reset));
        }
        assert_eq!(test.title(), "2.glb");
        let failure = test.viewer().failure.clone().unwrap();
        assert!(test.notes().iter().any(|note| note.place == Place::Middle && note.text == failure));
        test.paint();
        assert_eq!(test.viewer().failure.as_ref(), Some(&failure));
        test.key(VK_RIGHT);
        test.loaded();
        test.assert_shown();
        assert_eq!(test.title(), "3.glb");
        test.assert_stance(&stance);
    }

    #[test]
    fn damaged_files_never_crash_the_viewer() {
        let still = bytes("still.glb");
        let folder = Folder::new("window-damaged");
        for (name, content) in [("empty.glb", Vec::new()), ("half.glb", still[..still.len() / 2].to_vec()), ("noise.obj", (0..4096u32).map(|at| (at * 7919 % 251) as u8).collect()), ("wrong.stl", b"solid nothing\nfacet".to_vec())] {
            let test = Test::open_file(&folder.write(name, &content));
            assert!(test.viewer().shown.is_none() && test.viewer().failure.is_some(), "{name} should fail to open");
            test.settle();
            let embedded = Test::embedded(Source::Bytes(Arc::new(content)));
            assert!(embedded.viewer().failure.is_some(), "{name} should fail to open from bytes");
            assert!(embedded.viewer().watch.is_none());
            embedded.settle();
        }
    }

    #[test]
    fn json_that_is_not_a_model_opens_as_text() {
        let folder = Folder::new("window-json");
        let path = folder.write("package.json", "{\n  \"name\": \"thing\",\n  \"tags\": [\n    \"a\",\n    \"b\"\n  ]\n}");
        let test = Test::open_file(&path);
        {
            let viewer = test.viewer();
            assert!(viewer.failure.is_none() && viewer.shown.is_none());
            let text = viewer.text.as_ref().expect("the json should show as text");
            let (mut inner, mut outer) = (RECT::default(), RECT::default());
            unsafe { GetClientRect(text.window, &mut inner) }.unwrap();
            unsafe { GetClientRect(test.window, &mut outer) }.unwrap();
            assert_eq!((inner.right, inner.bottom), (outer.right, outer.bottom));
            assert!(viewer.watch.is_some());
        }
        {
            let viewer = test.viewer();
            let text = viewer.text.as_ref().unwrap();
            assert_eq!(text.rows(), 7);
            let send = |message: u32, at: (i32, i32), keys: usize| unsafe { SendMessageW(text.window, message, Some(WPARAM(keys)), Some(LPARAM(spot(at)))) };
            send(WM_LBUTTONDOWN, text.gutter_of(2), 1);
            assert_eq!(text.rows(), 4, "the tags block folds");
            send(WM_LBUTTONDOWN, text.gutter_of(2), 1);
            assert_eq!(text.rows(), 7, "and opens again");
            let redraws = || crate::json_view::REDRAWS.get();
            let before = redraws();
            send(WM_LBUTTONDOWN, text.gutter_of(2), 1);
            assert!(redraws() > before, "folding repaints");
            send(WM_LBUTTONDOWN, text.gutter_of(2), 1);
            send(WM_LBUTTONDOWN, text.place_of(1, 2), 1);
            let before = redraws();
            send(WM_MOUSEMOVE, text.place_of(2, 4), 1);
            assert!(redraws() > before, "the selection repaints while dragging");
            assert_eq!(text.selected(), "\"name\": \"thing\",\r\n  \"t");
            send(WM_MOUSEMOVE, text.place_of(3, 7), 1);
            send(WM_LBUTTONUP, text.place_of(3, 7), 0);
            assert_eq!(text.selected(), "\"name\": \"thing\",\r\n  \"tags\": [\r\n    \"a\"");
            send(WM_LBUTTONDBLCLK, text.place_of(1, 4), 1);
            assert_eq!(text.selected(), "\"name\"");
            send(WM_LBUTTONUP, text.place_of(1, 4), 0);
            unsafe { SendMessageW(text.window, WM_PAINT, None, None) };
            let menu = |answer: usize| {
                ANSWER.set(answer);
                unsafe { SendMessageW(text.window, WM_CONTEXTMENU, None, Some(LPARAM(spot((300, 300))))) };
                MENUS.with_borrow(|menus| menus.last().unwrap().iter().map(|item| (item.text.clone(), item.enabled)).collect::<Vec<_>>())
            };
            assert_eq!(menu(2), [("Copy\tCtrl+C".to_string(), true), ("Select all\tCtrl+A".to_string(), true)]);
            assert!(text.selected().starts_with("{") && text.selected().ends_with("}"));
            send(WM_LBUTTONDOWN, text.place_of(1, 4), 1);
            send(WM_LBUTTONUP, text.place_of(1, 4), 0);
            assert!(!menu(0)[0].1, "there is nothing to copy without a selection");
        }
        test.key(VK_B);
        assert!(test.viewer().text.is_some());
        let load = test.viewer().load;
        folder.write("package.json", r#"{"parent": "block/cube_all", "textures": {"all": "block/stone"}}"#);
        test.reloaded(load);
        assert!(test.viewer().text.is_none(), "a model replaces the text view");
        let early = folder.write("early.json", r#"{"name": "thing"}"#);
        let (parent, window) = host(Source::File(early));
        assert!(unsafe { cell_of(window) }.unwrap().borrow().text.is_some(), "the text view is up before anything is painted");
        unsafe { DestroyWindow(parent) }.unwrap();
        let embedded = Test::embedded(Source::Bytes(Arc::new(br#"{"name": "thing"}"#.to_vec())));
        assert!(embedded.viewer().text.is_some() && embedded.viewer().failure.is_none());
        embedded.settle();
    }

    #[test]
    fn a_broken_file_opens_once_it_is_fixed_on_disk() {
        let folder = Folder::new("window-fixed");
        let path = folder.write("model.glb", "broken for now");
        let test = Test::open_file(&path);
        assert!(test.viewer().failure.is_some());
        assert!(test.viewer().watch.as_ref().is_some_and(|watch| watch.files == [path.clone()]));
        let load = test.viewer().load;
        std::fs::write(&path, bytes("still.glb")).unwrap();
        test.reloaded(load);
        test.assert_shown();
    }

    #[test]
    fn reload_keeps_the_view() {
        let test = Test::open("still.glb");
        test.touch();
        let before = test.camera();
        let load = test.viewer().load;
        test.key(VK_F5);
        assert!(test.viewer().loading);
        test.reloaded(load);
        test.assert_shown();
        assert_same(test.camera(), before);
        assert!(!test.viewer().untouched);
    }

    #[test]
    fn changes_on_disk_reload_and_keep_the_view() {
        let folder = Folder::new("window-disk");
        let path = folder.write("model.glb", bytes("still.glb"));
        let test = Test::open_file(&path);
        test.assert_shown();
        test.touch();
        let before = test.camera();
        let triangles = |test: &Test| test.viewer().shown.as_ref().map(|shown| shown.scene.triangles);
        let still = triangles(&test);
        let load = test.viewer().load;
        folder.write("other.glb", bytes("pillar.glb"));
        std::thread::sleep(Duration::from_millis(600));
        test.pump();
        assert_eq!(test.viewer().load, load, "a change to another file reloaded the model");
        std::fs::write(&path, bytes("pillar.glb")).unwrap();
        test.reloaded(load);
        test.assert_shown();
        assert_ne!(triangles(&test), still);
        assert_same(test.camera(), before);
        let load = test.viewer().load;
        let saved = folder.write("model.glb.new", bytes("still.glb"));
        std::fs::rename(saved, &path).unwrap();
        test.reloaded(load);
        test.assert_shown();
        assert_eq!(triangles(&test), still);
        assert_same(test.camera(), before);
        let load = test.viewer().load;
        std::fs::remove_file(&path).unwrap();
        test.reloaded(load);
        assert!(test.viewer().failure.is_some() && test.viewer().shown.is_none());
        let load = test.viewer().load;
        std::fs::write(&path, bytes("still.glb")).unwrap();
        test.reloaded(load);
        test.assert_shown();
    }

    #[test]
    fn a_save_that_breaks_the_file_for_a_moment_keeps_the_view() {
        let folder = Folder::new("window-broken-save");
        let path = folder.write("model.glb", bytes("still.glb"));
        let test = Test::open_file(&path);
        test.assert_shown();
        test.touch();
        let stance = test.stance();
        let load = test.viewer().load;
        std::fs::write(&path, "half written").unwrap();
        test.reloaded(load);
        assert!(test.viewer().failure.is_some());
        let load = test.viewer().load;
        std::fs::write(&path, bytes("still.glb")).unwrap();
        test.reloaded(load);
        test.assert_shown();
        test.assert_stance(&stance);
        assert!(!test.viewer().untouched);
    }

    #[test]
    fn a_dropped_file_opens() {
        let test = Test::new(None);
        let path = model("still.glb");
        test.send(WM_DROPFILES, drop_files(&[&path]).0 as usize, 0);
        test.loaded();
        test.assert_shown();
        assert_eq!(test.title(), "still.glb");
        let next = model("pillar.glb");
        test.send(WM_DROPFILES, drop_files(&[&next, &path]).0 as usize, 0);
        test.loaded();
        test.assert_shown();
        assert_eq!(test.title(), "pillar.glb");
    }

    #[test]
    fn resizing_reframes_the_view_until_it_is_moved() {
        let test = Test::open("still.glb");
        test.settle();
        let home = test.camera();
        unsafe { SetWindowPos(test.window, None, 0, 0, 180, 400, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) }.unwrap();
        test.pump();
        let tall = test.camera();
        assert_same(tall, test.home());
        assert_same(tall, home);
        assert_eq!(test.viewer().sample, 0);
        test.settle();
        test.touch();
        let touched = test.camera();
        unsafe { SetWindowPos(test.window, None, 0, 0, 500, 220, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) }.unwrap();
        test.pump();
        assert_same(test.camera(), touched);
        test.settle();
    }

    #[test]
    fn a_dpi_change_takes_the_suggested_size() {
        let test = Test::open("still.glb");
        test.settle();
        let suggested = RECT { left: 10, top: 20, right: 10 + 420, bottom: 20 + 300 };
        test.send(WM_DPICHANGED, 144 | 144 << 16, &suggested as *const RECT as isize);
        assert_eq!(test.rect(), suggested);
        assert_same(test.camera(), test.home());
        test.settle();
    }

    #[test]
    fn a_device_that_cannot_start_is_explained() {
        isolate();
        outside::reset();
        let window = Viewer::create(None, WS_OVERLAPPEDWINDOW, (0, 0, 320, 240), None).unwrap();
        let test = Test { window, parent: None, quit: Cell::new(false) };
        assert_eq!(unsafe { SendMessageW(window, WM_ERASEBKGND, None, None) }, LRESULT(1));
        unsafe { SendMessageW(window, WM_PAINT, None, None) };
        test.viewer().sender.send(Parcel(Arrival::Device(Err(anyhow!("no adapter here"))))).unwrap();
        unsafe { SendMessageW(window, ARRIVED, None, None) };
        let failure = test.viewer().failure.clone().expect("a failed device should say so");
        assert!(failure.starts_with("Direct3D could not start.") && failure.contains("no adapter here"), "{failure}");
        unsafe { SendMessageW(window, WM_PAINT, None, None) };
        test.loaded();
        assert_eq!(test.viewer().failure.as_ref(), Some(&failure));
    }

    fn texture(folder: &Folder, frames: u32) -> PathBuf {
        let bgra: Vec<u8> = (0..frames).flat_map(|frame| [frame as u8 * 40, 90, 200, 255].repeat(4)).collect();
        folder.write("lava.png", focusviewer::image::encode_png(&bgra, 2, frames * 2, false).unwrap())
    }

    #[test]
    fn an_image_fills_the_preview_and_leaves_out_model_commands() {
        let folder = Folder::new("window-image");
        let test = Test::embedded(Source::File(texture(&folder, 2)));
        {
            let viewer = test.viewer();
            let painted = viewer.painted.as_ref().expect("the image is not shown");
            assert!(viewer.failure.is_none() && viewer.shown.is_none() && !painted.playing);
        }
        test.settle();
        assert!(!test.paint());
        let items = test.right_click((50, 50), 0);
        assert_eq!(labels(&items), ["Light background", "Details", "-", "Copy image"]);
        for key in [VK_W, VK_G, VK_F, VK_M, VK_R, VK_N, VK_SPACE] {
            test.key(key);
        }
        test.settle();
        assert!(test.viewer().painted.is_some());
        test.key(VK_I);
        assert!(test.notes().iter().any(|note| note.text == "2 x 4 pixels\nStill"));
        test.ctrl_key(VK_C);
        assert_eq!(COPIED.take(), [client_size(test.window)]);
    }

    #[test]
    fn an_animated_image_plays_by_default_and_can_pause() {
        let folder = Folder::new("window-animated");
        let path = texture(&folder, 3);
        folder.write("lava.png.mcmeta", r#"{ "animation": { "frametime": 4 } }"#);
        let test = Test::embedded(Source::File(path));
        assert!(test.viewer().offers(Command::Play) && test.viewer().checked(Command::Play));
        let shot = |test: &Test| test.viewer().painted.as_ref().unwrap().picture.shot();
        let mut seen = Vec::new();
        let started = Instant::now();
        while seen.len() < 3 {
            assert!(started.elapsed() < Duration::from_secs(30), "only {seen:?} were shown");
            assert!(test.paint(), "an animated image stopped drawing");
            let row = shot(&test).from[1];
            if !seen.contains(&row) {
                seen.push(row);
            }
        }
        seen.sort();
        assert_eq!(seen, [0, 2, 4]);
        test.key(VK_SPACE);
        test.settle();
        assert!(!test.viewer().checked(Command::Play));
        let paused = shot(&test);
        std::thread::sleep(Duration::from_millis(250));
        test.paint();
        assert_eq!(shot(&test), paused);
        test.key(VK_SPACE);
        assert!(test.paint() && test.viewer().checked(Command::Play));
    }

    #[test]
    fn an_image_reloads_when_it_or_its_animation_changes() {
        let folder = Folder::new("window-image-disk");
        let path = texture(&folder, 2);
        let test = Test::embedded(Source::File(path.clone()));
        let size = |test: &Test| test.viewer().painted.as_ref().map(|painted| (painted.picture.width, painted.picture.height));
        assert_eq!(size(&test), Some((2, 4)));
        let load = test.viewer().load;
        folder.write("lava.png.mcmeta", r#"{ "animation": {} }"#);
        test.reloaded(load);
        assert_eq!(size(&test), Some((2, 2)));
        let load = test.viewer().load;
        std::fs::write(&path, "broken for now").unwrap();
        test.reloaded(load);
        assert!(test.viewer().painted.is_none());
        assert!(test.viewer().failure.as_ref().is_some_and(|failure| format!("{failure:?}").contains("This image could not be opened.")), "{:?}", test.viewer().failure);
        let load = test.viewer().load;
        texture(&folder, 3);
        test.reloaded(load);
        assert_eq!(size(&test), Some((2, 2)));
        assert!(test.viewer().failure.is_none());
    }

    #[test]
    fn images_sit_on_the_explorer_background() {
        let folder = Folder::new("window-backdrop");
        let test = Test::embedded(Source::File(texture(&folder, 2)));
        let corner = |test: &Test| {
            test.settle();
            let viewer = test.viewer();
            let pixels = viewer.screen.as_ref().unwrap().renderer.capture(Some(&viewer.background())).unwrap();
            u32::from_le_bytes([pixels[2], pixels[1], pixels[0], 0])
        };
        test.cell().borrow_mut().dark = true;
        assert_eq!(corner(&test), 0x191919);
        Viewer::set_backdrop(test.window, COLORREF(0x2c2420)).unwrap();
        test.pump();
        assert_eq!(corner(&test), 0x2c2420);
        test.key(VK_B);
        assert_eq!(corner(&test), 0xffffff, "a dark Explorer colour is not a light background");
        Viewer::set_backdrop(test.window, COLORREF(0xf3f0ee)).unwrap();
        test.pump();
        assert_eq!(corner(&test), 0xf3f0ee);
    }

    #[test]
    fn models_keep_their_own_background() {
        let test = Test::embedded(Source::Bytes(Arc::new(bytes("still.glb"))));
        Viewer::set_backdrop(test.window, COLORREF(0x2c2420)).unwrap();
        test.pump();
        test.cell().borrow_mut().dark = true;
        assert!(test.viewer().background() == DARK);
    }

    #[test]
    fn images_are_framed_in_the_middle_as_large_as_they_fit() {
        assert_eq!(framed((300, 200), (16, 16), 10.0), [60.0, 10.0, 180.0, 180.0]);
        assert_eq!(framed((300, 200), (4000, 1000), 10.0), [10.0, 65.0, 280.0, 70.0]);
        assert_eq!(framed((300, 200), (10, 1000), 10.0), [149.0, 10.0, 2.0, 180.0]);
        let [_, _, width, height] = framed((8, 8), (100000, 1), 12.0);
        assert_eq!((width, height), (1.0, 1.0));
    }

    #[test]
    fn problems_with_a_model_are_listed_under_it() {
        let test = Test::open("missing_texture.gltf");
        let listed = |test: &Test| test.notes().into_iter().find(|note| note.place == Place::BottomLeft).map(|note| note.text);
        let first = listed(&test).expect("a missing texture should be listed");
        assert_eq!(first.lines().count(), test.viewer().shown.as_ref().unwrap().scene.problems.len());
        test.key(VK_SPACE);
        test.settle();
        let count = {
            let mut viewer = test.cell().borrow_mut();
            let problems = &mut viewer.shown.as_mut().unwrap().scene.problems;
            problems.extend((0..6).map(|at| format!("problem {at}")));
            problems.len()
        };
        let lines: Vec<String> = listed(&test).unwrap().lines().map(String::from).collect();
        assert_eq!(lines.len(), MAX_PROBLEMS + 1);
        assert_eq!(lines[MAX_PROBLEMS], format!("and {} more", count - MAX_PROBLEMS));
        test.cell().borrow_mut().redraw();
        test.settle();
    }

    #[test]
    fn a_timer_left_by_a_hidden_frame_asks_for_another() {
        let test = Test::open("still.glb");
        test.settle();
        unsafe { SetTimer(Some(test.window), 1, 10_000, None) };
        test.send(WM_TIMER, 1, 0);
        assert!(unsafe { KillTimer(Some(test.window), 1) }.is_err());
    }
}
