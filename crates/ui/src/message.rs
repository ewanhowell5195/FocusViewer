use crate::bindings::*;
use crate::island::{dispatch, next, start};
use crate::setup::{add, button, columns, dress, edges, element, footer, handle, hide, label, place, resize, resource, reveal, rows};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetActiveWindow, SetActiveWindow};
use windows::Win32::UI::WindowsAndMessaging::{GWLP_HWNDPARENT, GetWindowRect, IsIconic, MSG, SetWindowLongPtrW};
use windows_core::{EventRevoker, Interface, Result};

const WIDEST: f32 = 480.0;
const NARROWEST: f32 = 360.0;
const LIST_WIDTH: f32 = 560.0;
const LIST_TALLEST: f32 = 640.0;

pub struct Message {
    pub heading: String,
    pub text: String,
    pub primary: Option<String>,
    pub close: String,
    pub other: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Pressed {
    Primary,
    Close,
    Other,
}

// Windows gives the focus to another app unless the owner takes it back before the message goes.
pub(crate) struct Popup {
    window: Window,
    app_window: AppWindow,
    owner: Option<HWND>,
    root: Grid,
    body: StackPanel,
    heading: TextBlock,
    text: TextBlock,
    scroll: ScrollViewer,
    footer: Border,
    primary: Button,
    close: Button,
    other: Button,
    _handlers: [EventRevoker; 5],
}

impl Drop for Popup {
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
    Ok(show(owner, icon, || Ok((message(), None)))? == Pressed::Primary)
}

pub(crate) fn show(owner: Option<*mut c_void>, icon: Option<u16>, make: impl FnOnce() -> Result<(Message, Option<StackPanel>)>) -> Result<Pressed> {
    start()?;
    let (pressed, loaded) = (Arc::new(OnceLock::new()), Arc::new(AtomicBool::new(false)));
    let (press, load) = (pressed.clone(), loaded.clone());
    let on_press = move |button| {
        let _ = press.set(button);
    };
    let popup = Popup::open(owner.map(HWND), icon, move || load.store(true, Ordering::SeqCst), on_press)?;
    let mut queued = MSG::default();
    while !loaded.load(Ordering::SeqCst) {
        if !next(&mut queued) {
            return Ok(Pressed::Close);
        }
        dispatch(&queued);
    }
    let (message, list) = make()?;
    popup.fill(&message, list.as_ref())?;
    while pressed.get().is_none() && next(&mut queued) {
        dispatch(&queued);
    }
    Ok(pressed.get().copied().unwrap_or(Pressed::Close))
}

impl Popup {
    pub fn open(owner: Option<HWND>, icon: Option<u16>, loaded: impl Fn() + Send + Sync + 'static, pressed: impl Fn(Pressed) + Send + Sync + 'static) -> Result<Self> {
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

        let bar = Grid::new()?;
        bar.SetColumnSpacing(8.0)?;
        columns(&bar, 4, Some(0))?;
        let primary = button("primary", "", None)?;
        element(&primary)?.SetStyle(&resource::<Style>("AccentButtonStyle")?)?;
        place(&bar, &primary, 0, 1)?;
        let close = button("close", "", Some(VirtualKey::Escape))?;
        place(&bar, &close, 0, 2)?;
        let other = button("other", "", None)?;
        place(&bar, &other, 0, 3)?;
        let footer = footer(&bar)?;

        let root = Grid::new()?;
        rows(&root, 3, Some(1))?;
        place(&root, &scroll, 1, 0)?;
        place(&root, &footer, 2, 0)?;
        window.SetContent(&root)?;
        hide(&window, true)?;

        let pressed = Arc::new(pressed);
        let (on_primary, on_close, on_other) = (pressed.clone(), pressed.clone(), pressed.clone());
        let handlers = [
            primary.cast::<ButtonBase>()?.Click(move |_, _| on_primary(Pressed::Primary))?,
            close.cast::<ButtonBase>()?.Click(move |_, _| on_close(Pressed::Close))?,
            other.cast::<ButtonBase>()?.Click(move |_, _| on_other(Pressed::Other))?,
            element(&root)?.Loaded(move |_, _| loaded())?,
            app_window.Closing(move |_, args| {
                if let Ok(args) = args.ok() {
                    let _ = args.SetCancel(true);
                }
                pressed(Pressed::Close);
            })?,
        ];

        let popup = Self { window, app_window, owner, root, body, heading, text, scroll, footer, primary, close, other, _handlers: handlers };
        if let Some(owner) = owner {
            unsafe { SetWindowLongPtrW(handle(&popup.window)?, GWLP_HWNDPARENT, owner.0 as isize) };
        }
        popup.window.Activate()?;
        Ok(popup)
    }

    pub fn fill(&self, message: &Message, list: Option<&StackPanel>) -> Result<()> {
        let Self { window, app_window, root, body, heading, text, scroll, footer, primary, close, other, .. } = self;
        match list {
            Some(list) => {
                place(root, body, 0, 0)?;
                scroll.cast::<ContentControl>()?.SetContent(list)?;
            }
            None => scroll.cast::<ContentControl>()?.SetContent(body)?,
        }
        heading.SetText(&message.heading)?;
        text.SetText(&message.text)?;
        close.cast::<ContentControl>()?.SetContent(&PropertyValue::CreateString(&message.close)?)?;
        for (button, label) in [(primary, &message.primary), (other, &message.other)] {
            match label {
                Some(label) => button.cast::<ContentControl>()?.SetContent(&PropertyValue::CreateString(label)?)?,
                None => button.cast::<UIElement>()?.SetVisibility(Visibility::Collapsed)?,
            }
        }
        let (narrowest, widest, tallest) = if list.is_some() { (LIST_WIDTH, LIST_WIDTH, LIST_TALLEST) } else { (NARROWEST, WIDEST, f32::INFINITY) };
        let mut wanted = Size { width: narrowest, height: 0.0 };
        for part in [Some(body.cast::<UIElement>()?), list.map(|list| list.cast()).transpose()?, Some(footer.cast()?)].into_iter().flatten() {
            part.Measure(Size { width: widest, height: f32::INFINITY })?;
            let size = part.DesiredSize()?;
            wanted.width = wanted.width.max(size.width);
            wanted.height += size.height;
        }
        wanted.height = wanted.height.min(tallest);
        let area = DisplayArea::GetFromWindowId(app_window.Id()?, DisplayAreaFallback::Nearest)?.WorkArea()?;
        let scale = root.cast::<UIElement>()?.XamlRoot()?.RasterizationScale()?;
        let frame = resize(app_window, wanted, scale, area)?;
        let mut over = RECT { left: area.x, top: area.y, right: area.x + area.width, bottom: area.y + area.height };
        if let Some(owner) = self.owner.filter(|owner| !unsafe { IsIconic(*owner) }.as_bool()) {
            unsafe { GetWindowRect(owner, &mut over)? };
        }
        app_window.Move(PointInt32 { x: (over.left + over.right - frame.width) / 2, y: (over.top + over.bottom - frame.height) / 2 })?;
        if let Some(owner) = self.owner {
            let _ = unsafe { EnableWindow(owner, false) };
        }
        reveal(window, if message.primary.is_some() { primary } else { close }, || Ok(()))
    }
}
