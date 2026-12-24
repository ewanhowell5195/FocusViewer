mod common;

use common::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use viewer::handlers::{FILE_PREVIEW, STREAM_PREVIEW};
use windows::Win32::Foundation::{COLORREF, E_FAIL, E_NOTIMPL, E_POINTER, E_UNEXPECTED, HWND, LPARAM, POINT, RECT, S_FALSE, S_OK, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetPixel, ReleaseDC, ScreenToClient, SelectObject};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::Ole::{IObjectWithSite, IOleWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_F5;
use windows::Win32::UI::Shell::PropertiesSystem::IInitializeWithStream;
use windows::Win32::UI::Shell::{IPreviewHandler, IPreviewHandlerFrame, IPreviewHandlerFrame_Impl, IPreviewHandlerVisuals, PREVIEWHANDLERFRAMEINFO};
use windows::Win32::UI::WindowsAndMessaging::{DestroyWindow, GetClientRect, GetParent, GetWindowRect, MSG, PW_RENDERFULLCONTENT, SMTO_ABORTIFHUNG, SW_SHOWNOACTIVATE, SendMessageTimeoutW, ShowWindow, WM_KEYDOWN, WM_NULL};
use windows::core::{IUnknown, Interface, implement};

const QUICK: Duration = Duration::from_secs(1);
const START: Duration = Duration::from_secs(10);
const SETTLE: Duration = Duration::from_secs(5);
const WHOLE: Duration = Duration::from_secs(120);

fn area(left: i32, top: i32, width: i32, height: i32) -> RECT {
    RECT { left, top, right: left + width, bottom: top + height }
}

fn handler(kind: u64, path: &Path) -> IPreviewHandler {
    initialized(kind, path).unwrap_or_else(|error| panic!("{}: {error:#}", path.display())).cast().unwrap()
}

fn answers(window: HWND) -> bool {
    let mut result = 0;
    unsafe { SendMessageTimeoutW(window, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 2000, Some(&mut result)) }.0 != 0
}

fn size_of_window(window: HWND) -> (i32, i32) {
    let mut client = RECT::default();
    unsafe { GetClientRect(window, &mut client) }.unwrap();
    (client.right - client.left, client.bottom - client.top)
}

fn corner(window: HWND) -> COLORREF {
    unsafe {
        let (width, height) = size_of_window(window);
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let before = SelectObject(memory, bitmap.into());
        let _ = PrintWindow(window, memory, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT));
        let color = GetPixel(memory, 2, 2);
        SelectObject(memory, before);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        color
    }
}

fn place_in(window: HWND, host: HWND) -> (i32, i32) {
    let mut outer = RECT::default();
    unsafe { GetWindowRect(window, &mut outer) }.unwrap();
    let mut corner = POINT { x: outer.left, y: outer.top };
    let _ = unsafe { ScreenToClient(host, &mut corner) };
    (corner.x, corner.y)
}

fn only_view(host: HWND) -> HWND {
    let found = views(host);
    assert_eq!(found.len(), 1, "there should be one preview window, found {}", found.len());
    found[0]
}

fn settle_on_one_view(host: HWND) -> HWND {
    pump_until(SETTLE, "the old preview windows closing", || views(host).len() == 1);
    only_view(host)
}

fn watch_host(host: HWND) -> (Arc<AtomicBool>, Arc<AtomicU64>, std::thread::JoinHandle<()>) {
    let stop = Arc::new(AtomicBool::new(false));
    let worst = Arc::new(AtomicU64::new(0));
    let target = host.0 as isize;
    let thread = {
        let (stop, worst) = (stop.clone(), worst.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let start = Instant::now();
                let mut result = 0;
                let _ = unsafe { SendMessageTimeoutW(HWND(target as *mut _), WM_NULL, WPARAM(0), LPARAM(0), Default::default(), 5000, Some(&mut result)) };
                worst.fetch_max(start.elapsed().as_millis() as u64, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    };
    (stop, worst, thread)
}

fn stop_watching(stop: &AtomicBool, worst: &AtomicU64, watcher: std::thread::JoinHandle<()>) {
    stop.store(true, Ordering::Relaxed);
    while !watcher.is_finished() {
        pump(Duration::from_millis(1));
    }
    watcher.join().unwrap();
    assert!(worst.load(Ordering::Relaxed) < 1000, "the host window went {} ms without answering", worst.load(Ordering::Relaxed));
}

#[implement(IPreviewHandlerFrame)]
struct Frame {
    seen: Arc<AtomicUsize>,
}

impl IPreviewHandlerFrame_Impl for Frame_Impl {
    fn GetWindowContext(&self) -> windows::core::Result<PREVIEWHANDLERFRAMEINFO> {
        Err(E_NOTIMPL.into())
    }

    fn TranslateAccelerator(&self, message: *const MSG) -> windows::core::Result<()> {
        self.seen.fetch_add(1, Ordering::SeqCst);
        if unsafe { (*message).wParam.0 } == VK_F5.0 as usize { Ok(()) } else { Err(S_FALSE.into()) }
    }
}

fn accelerator(handler: &IPreviewHandler, key: u16, view: HWND) -> windows::core::HRESULT {
    let message = MSG { hwnd: view, message: WM_KEYDOWN, wParam: WPARAM(key as usize), ..Default::default() };
    unsafe { (handler.vtable().TranslateAccelerator)(handler.as_raw(), &message) }
}

fn lifecycle(kind: u64, path: PathBuf) {
    within(WHOLE, &format!("the preview lifecycle of {}", path.display()), move || {
        let host = host_window(800, 600);
        let preview = handler(kind, &path);
        let (stop, worst, watcher) = watch_host(host);

        timed(QUICK, "SetWindow", || unsafe { preview.SetWindow(host, &area(0, 0, 300, 200)) }).unwrap();
        assert!(views(host).is_empty(), "a window appeared before DoPreview");
        timed(START, "DoPreview", || unsafe { preview.DoPreview() }).unwrap();
        let view = only_view(host);
        assert_eq!(size_of_window(view), (300, 200));
        assert_eq!(unsafe { preview.cast::<IOleWindow>().unwrap().GetWindow() }.unwrap(), host);

        let end = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < end {
            pump(Duration::from_millis(50));
            assert!(answers(view), "the preview window stopped answering while it loaded");
        }

        timed(QUICK, "SetRect", || unsafe { preview.SetRect(&area(10, 20, 400, 300)) }).unwrap();
        pump_until(SETTLE, "the preview window resizing", || size_of_window(view) == (400, 300));
        assert_eq!(place_in(view, host), (10, 20));
        assert_eq!(only_view(host), view, "resizing replaced the window");

        let other = host_window(640, 480);
        timed(QUICK, "SetWindow to a new parent", || unsafe { preview.SetWindow(other, &area(5, 5, 200, 150)) }).unwrap();
        assert_eq!(unsafe { GetParent(view) }.unwrap(), other);
        pump_until(SETTLE, "the preview window moving", || size_of_window(view) == (200, 150));
        assert!(views(host).is_empty(), "the old parent still holds the preview");
        assert_eq!(unsafe { preview.cast::<IOleWindow>().unwrap().GetWindow() }.unwrap(), other);

        timed(QUICK, "SetFocus", || unsafe { preview.SetFocus() }).unwrap();
        pump_until(SETTLE, "the preview taking focus", || unsafe { preview.QueryFocus() }.ok() == Some(view));

        assert_eq!(timed(QUICK, "TranslateAccelerator without a site", || accelerator(&preview, VK_F5.0, view)), S_FALSE);
        let seen = Arc::new(AtomicUsize::new(0));
        let frame: IUnknown = Frame { seen: seen.clone() }.into();
        let site = preview.cast::<IObjectWithSite>().unwrap();
        unsafe { site.SetSite(&frame) }.unwrap();
        let back: IUnknown = unsafe { site.GetSite() }.unwrap();
        assert_eq!(back.as_raw(), frame.as_raw(), "GetSite gave back something else");
        assert_eq!(timed(QUICK, "TranslateAccelerator for F5", || accelerator(&preview, VK_F5.0, view)), S_OK);
        assert_eq!(timed(QUICK, "TranslateAccelerator for A", || accelerator(&preview, b'A' as u16, view)), S_FALSE);
        assert_eq!(seen.load(Ordering::SeqCst), 2, "the frame did not see both keys");
        unsafe { site.SetSite(None) }.unwrap();
        assert_eq!(unsafe { site.GetSite::<IUnknown>() }.unwrap_err().code(), E_FAIL);
        assert_eq!(accelerator(&preview, VK_F5.0, view), S_FALSE);
        assert_eq!(seen.load(Ordering::SeqCst), 2);

        timed(QUICK, "Unload", || unsafe { preview.Unload() }).unwrap();
        pump_until(SETTLE, "the preview window closing", || views(other).is_empty());
        assert_eq!(timed(QUICK, "DoPreview after Unload", || unsafe { preview.DoPreview() }).unwrap_err().code(), E_UNEXPECTED);
        timed(QUICK, "a second Unload", || unsafe { preview.Unload() }).unwrap();
        assert_eq!(unsafe { (preview.vtable().SetFocus)(preview.as_raw()) }, S_FALSE);

        stop_watching(&stop, &worst, watcher);
        drop(preview);
        unsafe {
            DestroyWindow(other).unwrap();
            DestroyWindow(host).unwrap();
        }
    });
}

#[test]
fn stream_preview_lifecycle() {
    lifecycle(STREAM_PREVIEW, model("still.glb"));
}

#[test]
fn file_preview_lifecycle() {
    lifecycle(FILE_PREVIEW, model("missing_texture.gltf"));
}

#[test]
fn file_preview_of_a_pack_model() {
    lifecycle(FILE_PREVIEW, model("pack/assets/minecraft/blockstates/lamp.json"));
}

#[test]
fn file_preview_of_an_animated_texture() {
    let path = scratch("preview lava.png");
    std::fs::write(&path, focusviewer::image::encode_png(&[[0, 0, 255, 255], [0, 255, 0, 255]].concat(), 1, 2, false).unwrap()).unwrap();
    std::fs::write(scratch("preview lava.png.mcmeta"), r#"{ "animation": { "interpolate": true, "frametime": 10 } }"#).unwrap();
    lifecycle(FILE_PREVIEW, path);
}

#[test]
fn an_image_preview_takes_the_colour_explorer_gives_it() {
    let path = scratch("preview backdrop.png");
    std::fs::write(&path, focusviewer::image::encode_png(&[0, 0, 255, 255], 1, 1, false).unwrap()).unwrap();
    within(WHOLE, "colouring an image preview", move || {
        let host = host_window(400, 300);
        let _ = unsafe { ShowWindow(host, SW_SHOWNOACTIVATE) };
        let preview = handler(FILE_PREVIEW, &path);
        let visuals: IPreviewHandlerVisuals = preview.cast().unwrap();
        unsafe { preview.SetWindow(host, &area(0, 0, 300, 200)) }.unwrap();
        unsafe { visuals.SetBackgroundColor(COLORREF(0xf4f2f0)) }.unwrap();
        unsafe { preview.DoPreview() }.unwrap();
        let view = only_view(host);
        let plain = [COLORREF(0x191919), COLORREF(0xf4f2f0)];
        pump_until(SETTLE, "the preview taking the colour", || plain.contains(&corner(view)));
        unsafe { visuals.SetBackgroundColor(COLORREF(0x242220)) }.unwrap();
        let plain = [COLORREF(0x242220), COLORREF(0xffffff)];
        pump_until(SETTLE, "the preview changing colour", || plain.contains(&corner(view)));
        unsafe { preview.Unload() }.unwrap();
        pump_until(SETTLE, "the preview closing", || views(host).is_empty());
        unsafe { DestroyWindow(host).unwrap() };
    });
}

fn repeated(kind: u64, path: PathBuf) {
    within(WHOLE, "repeated DoPreview", move || {
        let host = host_window(500, 400);
        let preview = handler(kind, &path);
        let (stop, worst, watcher) = watch_host(host);
        unsafe { preview.SetWindow(host, &area(0, 0, 320, 240)) }.unwrap();
        for round in 0..6 {
            timed(START, &format!("DoPreview round {round}"), || unsafe { preview.DoPreview() }).unwrap();
            pump(Duration::from_millis(round * 40));
        }
        let view = settle_on_one_view(host);
        assert!(answers(view));
        assert_eq!(size_of_window(view), (320, 240));
        timed(QUICK, "SetRect", || unsafe { preview.SetRect(&area(0, 0, 160, 120)) }).unwrap();
        pump_until(SETTLE, "the newest window resizing", || size_of_window(view) == (160, 120));
        timed(QUICK, "Unload", || unsafe { preview.Unload() }).unwrap();
        pump_until(SETTLE, "every preview window closing", || views(host).is_empty());
        stop_watching(&stop, &worst, watcher);
        unsafe { DestroyWindow(host).unwrap() };
    });
}

#[test]
fn repeated_stream_previews_leave_one_window() {
    repeated(STREAM_PREVIEW, model("moving.glb"));
}

#[test]
fn repeated_file_previews_leave_one_window() {
    repeated(FILE_PREVIEW, model("tex.obj"));
}

fn big_model() -> PathBuf {
    static MADE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    MADE.get_or_init(make_big_model).clone()
}

fn make_big_model() -> PathBuf {
    let path = scratch("big.stl");
    let triangles: u32 = 600_000;
    if std::fs::metadata(&path).map(|about| about.len()).ok() != Some(84 + triangles as u64 * 50) {
        let mut bytes = vec![0u8; 80];
        bytes.extend_from_slice(&triangles.to_le_bytes());
        for index in 0..triangles {
            let (x, y) = ((index % 1000) as f32, (index / 1000) as f32);
            bytes.extend_from_slice(&[0f32, 0.0, 1.0].map(f32::to_le_bytes).concat());
            for corner in [[x, y, 0.0], [x + 1.0, y, 0.0], [x, y + 1.0, (index % 7) as f32 * 0.1]] {
                bytes.extend_from_slice(&corner.map(f32::to_le_bytes).concat());
            }
            bytes.extend_from_slice(&[0, 0]);
        }
        let partial = path.with_extension("part");
        std::fs::write(&partial, bytes).unwrap();
        std::fs::rename(&partial, &path).unwrap();
    }
    path
}

fn unload_while_loading(kind: u64) {
    let path = big_model();
    within(WHOLE, "unloading during a slow load", move || {
        let host = host_window(500, 400);
        let (stop, worst, watcher) = watch_host(host);
        for _ in 0..3 {
            let preview = handler(kind, &path);
            unsafe { preview.SetWindow(host, &area(0, 0, 300, 300)) }.unwrap();
            timed(START, "DoPreview of a big model", || unsafe { preview.DoPreview() }).unwrap();
            assert_eq!(views(host).len(), 1);
            timed(Duration::from_millis(500), "Unload during the load", || unsafe { preview.Unload() }).unwrap();
            pump_until(SETTLE, "the preview window closing during its load", || views(host).is_empty());
        }
        let preview = handler(kind, &path);
        unsafe { preview.SetWindow(host, &area(0, 0, 300, 300)) }.unwrap();
        unsafe { preview.DoPreview() }.unwrap();
        timed(QUICK, "releasing a loading preview without Unload", || drop(preview));
        pump_until(SETTLE, "a released preview closing", || views(host).is_empty());
        pump(Duration::from_secs(4));
        let after = handler(kind, &model("cube.off"));
        unsafe { after.SetWindow(host, &area(0, 0, 200, 200)) }.unwrap();
        unsafe { after.DoPreview() }.unwrap();
        let view = only_view(host);
        pump(Duration::from_millis(500));
        assert!(answers(view), "a preview after the abandoned loads stopped answering");
        unsafe { after.Unload() }.unwrap();
        pump_until(SETTLE, "the last preview closing", || views(host).is_empty());
        stop_watching(&stop, &worst, watcher);
        unsafe { DestroyWindow(host).unwrap() };
    });
}

#[test]
fn file_preview_unloads_during_a_slow_load() {
    unload_while_loading(FILE_PREVIEW);
}

#[test]
fn stream_preview_unloads_during_a_slow_load() {
    unload_while_loading(STREAM_PREVIEW);
}

#[test]
fn broken_models_still_preview_and_unload() {
    let broken = scratch("preview broken.glb");
    std::fs::write(&broken, b"glTF\x02\x00\x00\x00 not really").unwrap();
    for kind in [STREAM_PREVIEW, FILE_PREVIEW] {
        let broken = broken.clone();
        within(WHOLE, "previewing a broken model", move || {
            let host = host_window(400, 300);
            let preview = handler(kind, &broken);
            unsafe { preview.SetWindow(host, &area(0, 0, 250, 250)) }.unwrap();
            timed(START, "DoPreview of a broken model", || unsafe { preview.DoPreview() }).unwrap();
            let view = only_view(host);
            pump(Duration::from_millis(800));
            assert!(answers(view), "the preview of a broken model stopped answering");
            timed(QUICK, "Unload", || unsafe { preview.Unload() }).unwrap();
            pump_until(SETTLE, "the broken preview closing", || views(host).is_empty());
            unsafe { DestroyWindow(host).unwrap() };
        });
    }
}

#[test]
fn bad_calls_are_refused_quickly() {
    within(WHOLE, "refusing bad preview calls", || {
        let host = host_window(300, 300);
        for kind in [STREAM_PREVIEW, FILE_PREVIEW] {
            let fresh: IPreviewHandler = create(kind).unwrap().cast().unwrap();
            unsafe { fresh.SetWindow(host, &area(0, 0, 100, 100)) }.unwrap();
            assert_eq!(timed(QUICK, "DoPreview before Initialize", || unsafe { fresh.DoPreview() }).unwrap_err().code(), E_UNEXPECTED);
            assert_eq!(unsafe { fresh.SetRect(std::ptr::null()) }.unwrap_err().code(), E_POINTER);
            assert_eq!(unsafe { fresh.SetWindow(host, std::ptr::null()) }.unwrap_err().code(), E_POINTER);
            assert_eq!(unsafe { (fresh.vtable().SetFocus)(fresh.as_raw()) }, S_FALSE);
            let _ = timed(QUICK, "QueryFocus before DoPreview", || unsafe { fresh.QueryFocus() });
            let site = fresh.cast::<IObjectWithSite>().unwrap();
            assert_eq!(unsafe { (site.vtable().GetSite)(site.as_raw(), &IUnknown::IID, std::ptr::null_mut()) }, E_POINTER);
            let window = fresh.cast::<IOleWindow>().unwrap();
            assert_eq!(unsafe { window.ContextSensitiveHelp(true) }.unwrap_err().code(), E_NOTIMPL);
            timed(QUICK, "Unload before DoPreview", || unsafe { fresh.Unload() }).unwrap();

            let orphan = handler(kind, &model("cube.off"));
            let failed = timed(START, "DoPreview without a window", || unsafe { orphan.DoPreview() });
            assert!(failed.is_err(), "a preview started without a parent window");
            assert!(views(host).is_empty());
        }
        let stream_preview = create(STREAM_PREVIEW).unwrap().cast::<IInitializeWithStream>().unwrap();
        let unreadable = FakeStream { read_fails: true, ..FakeStream::new(vec![1, 2, 3]) }.into_stream();
        assert!(unsafe { stream_preview.Initialize(&unreadable, 0) }.is_err(), "an unreadable stream was taken");
        let refused = unsafe { (stream_preview.vtable().Initialize)(stream_preview.as_raw(), std::ptr::null_mut(), 0) };
        assert!(refused.is_err(), "a null stream was taken");
        unsafe { DestroyWindow(host).unwrap() };
    });
}

#[test]
fn many_previews_side_by_side() {
    within(WHOLE, "several previews in one host", || {
        let host = host_window(900, 300);
        let names = ["still.glb", "moving.fbx", "house.vox", "box.bbmodel"];
        let previews: Vec<IPreviewHandler> = names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let preview = handler(if index % 2 == 0 { STREAM_PREVIEW } else { FILE_PREVIEW }, &model(name));
                unsafe {
                    preview.SetWindow(host, &area(index as i32 * 220, 0, 200, 200)).unwrap();
                    preview.DoPreview().unwrap();
                }
                preview
            })
            .collect();
        assert_eq!(views(host).len(), names.len());
        pump(Duration::from_millis(1500));
        for view in views(host) {
            assert!(answers(view));
        }
        for preview in &previews {
            timed(QUICK, "Unload", || unsafe { preview.Unload() }).unwrap();
        }
        pump_until(SETTLE, "every preview closing", || views(host).is_empty());
        drop(previews);
        unsafe { DestroyWindow(host).unwrap() };
    });
}
