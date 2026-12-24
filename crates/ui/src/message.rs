use crate::bindings::*;
use crate::island::{dispatch, next, start};
use crate::setup::{add, button, columns, dress, edges, element, footer, handle, hide, label, place, resize, resource, reveal, rows};
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetActiveWindow, SetActiveWindow};
use windows::Win32::UI::WindowsAndMessaging::{GWLP_HWNDPARENT, GetWindowRect, IsIconic, MSG, SetWindowLongPtrW};
use windows_core::{Interface, Result};

const WIDEST: f32 = 480.0;
const NARROWEST: f32 = 360.0;

pub struct Message {
    pub heading: String,
    pub text: String,
    pub primary: Option<String>,
    pub close: String,
}

// Windows gives the focus to another app unless the owner takes it back before the message goes.
struct Open {
    window: Window,
    owner: Option<HWND>,
}

impl Drop for Open {
    fn drop(&mut self) {
        if let Some(owner) = self.owner {
            unsafe {
                let _ = EnableWindow(owner, true);
                if !GetActiveWindow().is_invalid() {
                    let _ = SetActiveWindow(owner);
                }
            }
        }
        let _ = self.window.Close();
    }
}

pub fn ask(owner: Option<*mut c_void>, icon: Option<u16>, message: impl FnOnce() -> Message) -> Result<bool> {
    let owner = owner.map(HWND);
    start()?;
    let window = Window::new()?;
    let app_window = dress(&window, "FocusViewer", icon)?;
    if let Ok(presenter) = app_window.Presenter()?.cast::<OverlappedPresenter>() {
        presenter.SetIsMinimizable(false)?;
    }

    let heading = label("", Some("SubtitleTextBlockStyle"))?;
    heading.SetTextWrapping(TextWrapping::Wrap)?;
    let text = label("", None)?;
    text.SetTextWrapping(TextWrapping::Wrap)?;
    text.SetIsTextSelectionEnabled(true)?;
    let body = StackPanel::new()?;
    body.SetSpacing(12.0)?;
    body.SetPadding(edges(24.0, 16.0, 24.0, 24.0))?;
    add(&body, &heading)?;
    add(&body, &text)?;
    let scroll = ScrollViewer::new()?;
    scroll.cast::<ContentControl>()?.SetContent(&body)?;

    let bar = Grid::new()?;
    bar.SetColumnSpacing(8.0)?;
    columns(&bar, 3, Some(0))?;
    let primary = button("primary", "", None)?;
    element(&primary)?.SetStyle(&resource::<Style>("AccentButtonStyle")?)?;
    place(&bar, &primary, 0, 1)?;
    let close = button("close", "", Some(VirtualKey::Escape))?;
    place(&bar, &close, 0, 2)?;
    let footer = footer(&bar)?;

    let root = Grid::new()?;
    rows(&root, 2, Some(0))?;
    place(&root, &scroll, 0, 0)?;
    place(&root, &footer, 1, 0)?;
    window.SetContent(&root)?;
    hide(&window, true)?;

    let (accepted, finished, loaded) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (accept, updated, dismissed, closing, ready) = (accepted.clone(), finished.clone(), finished.clone(), finished.clone(), loaded.clone());
    let _handlers = [
        primary.cast::<ButtonBase>()?.Click(move |_, _| {
            accept.store(true, Ordering::SeqCst);
            updated.store(true, Ordering::SeqCst);
        })?,
        close.cast::<ButtonBase>()?.Click(move |_, _| dismissed.store(true, Ordering::SeqCst))?,
        element(&root)?.Loaded(move |_, _| ready.store(true, Ordering::SeqCst))?,
        app_window.Closing(move |_, args| {
            if let Ok(args) = args.ok() {
                let _ = args.SetCancel(true);
            }
            closing.store(true, Ordering::SeqCst);
        })?,
    ];

    let _open = Open { owner, window: window.clone() };
    if let Some(owner) = owner {
        unsafe { SetWindowLongPtrW(handle(&window)?, GWLP_HWNDPARENT, owner.0 as isize) };
    }
    window.Activate()?;
    let mut queued = MSG::default();
    while !loaded.load(Ordering::SeqCst) {
        if !next(&mut queued) {
            return Ok(false);
        }
        dispatch(&queued);
    }

    let message = message();
    heading.SetText(&message.heading)?;
    text.SetText(&message.text)?;
    close.cast::<ContentControl>()?.SetContent(&PropertyValue::CreateString(&message.close)?)?;
    match &message.primary {
        Some(label) => primary.cast::<ContentControl>()?.SetContent(&PropertyValue::CreateString(label)?)?,
        None => primary.cast::<UIElement>()?.SetVisibility(Visibility::Collapsed)?,
    }
    let mut wanted = Size { width: NARROWEST, height: 0.0 };
    for part in [body.cast::<UIElement>()?, footer.cast::<UIElement>()?] {
        part.Measure(Size { width: WIDEST, height: f32::INFINITY })?;
        let size = part.DesiredSize()?;
        wanted.width = wanted.width.max(size.width);
        wanted.height += size.height;
    }
    let area = DisplayArea::GetFromWindowId(app_window.Id()?, DisplayAreaFallback::Nearest)?.WorkArea()?;
    let scale = root.cast::<UIElement>()?.XamlRoot()?.RasterizationScale()?;
    let frame = resize(&app_window, wanted, scale, area)?;
    let mut over = RECT { left: area.x, top: area.y, right: area.x + area.width, bottom: area.y + area.height };
    if let Some(owner) = owner.filter(|owner| !unsafe { IsIconic(*owner) }.as_bool()) {
        unsafe { GetWindowRect(owner, &mut over)? };
    }
    app_window.Move(PointInt32 { x: (over.left + over.right - frame.width) / 2, y: (over.top + over.bottom - frame.height) / 2 })?;
    if let Some(owner) = owner {
        let _ = unsafe { EnableWindow(owner, false) };
    }
    reveal(&window, if message.primary.is_some() { &primary } else { &close }, || Ok(()))?;
    while !finished.load(Ordering::SeqCst) && next(&mut queued) {
        dispatch(&queued);
    }
    Ok(accepted.load(Ordering::SeqCst))
}
