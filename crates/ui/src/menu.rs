use crate::bindings::*;
use crate::island::{dispatch, next, with_island};
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_collections::IVector;
use windows_core::{EventRevoker, Interface, Result};

// WinUI only uses its compact mouse spacing once XAML itself has seen the mouse, which the island has not.
const ITEM_PADDING: Thickness = Thickness { left: 11.0, top: 4.0, right: 11.0, bottom: 5.0 };
const SEPARATOR_PADDING: Thickness = Thickness { left: -4.0, top: 1.0, right: -4.0, bottom: 1.0 };

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mark {
    Plain,
    Check(bool),
    Radio(bool),
}

#[derive(Clone, PartialEq, Debug)]
pub enum Entry {
    Command { id: usize, label: String, shortcut: String, mark: Mark, enabled: bool },
    Submenu { toggle: Option<usize>, label: String, shortcut: String, entries: Vec<Entry> },
    Separator,
}

#[derive(Default)]
struct Picking {
    chosen: Arc<AtomicUsize>,
    dismiss: Arc<AtomicBool>,
    toggles: Vec<(MenuFlyoutSubItem, usize)>,
    revokers: Vec<EventRevoker>,
    group: usize,
}

impl Picking {
    // A submenu item handles its own pointer events, so the click is caught on its template root, which sees it first.
    fn hook_toggles(&mut self) -> Result<()> {
        for (sub, id) in std::mem::take(&mut self.toggles) {
            let Ok(root) = VisualTreeHelper::GetChild(&sub, 0) else {
                self.toggles.push((sub, id));
                continue;
            };
            let (chosen, dismiss) = (self.chosen.clone(), self.dismiss.clone());
            self.revokers.push(root.cast::<UIElement>()?.PointerReleased(move |_, _| {
                chosen.store(id, Ordering::SeqCst);
                dismiss.store(true, Ordering::SeqCst);
            })?);
        }
        Ok(())
    }

    fn fill(&mut self, items: &IVector<MenuFlyoutItemBase>, entries: &[Entry]) -> Result<()> {
        self.group += 1;
        let group = format!("menu-{}", self.group);
        for entry in entries {
            let item: MenuFlyoutItemBase = match entry {
                Entry::Separator => MenuFlyoutSeparator::new()?.cast()?,
                Entry::Command { id, label, shortcut, mark, enabled } => {
                    let item: MenuFlyoutItem = match mark {
                        Mark::Plain => MenuFlyoutItem::new()?,
                        Mark::Check(on) => {
                            let toggle = ToggleMenuFlyoutItem::new()?;
                            toggle.SetIsChecked(*on)?;
                            toggle.cast()?
                        }
                        Mark::Radio(on) => {
                            let radio = RadioMenuFlyoutItem::new()?;
                            radio.SetGroupName(&group)?;
                            radio.SetIsChecked(*on)?;
                            radio.cast()?
                        }
                    };
                    item.SetText(label)?;
                    item.cast::<Control>()?.SetIsEnabled(*enabled)?;
                    if !shortcut.is_empty() {
                        item.SetKeyboardAcceleratorTextOverride(shortcut)?;
                    }
                    let (chosen, id) = (self.chosen.clone(), *id);
                    self.revokers.push(item.Click(move |_, _| chosen.store(id, Ordering::SeqCst))?);
                    item.cast()?
                }
                Entry::Submenu { toggle, label, entries, .. } => {
                    let sub = MenuFlyoutSubItem::new()?;
                    sub.SetText(label)?;
                    self.fill(&sub.Items()?, entries)?;
                    if let Some(id) = *toggle {
                        self.toggles.push((sub.clone(), id));
                    }
                    sub.cast()?
                }
            };
            let padding = if matches!(entry, Entry::Separator) { SEPARATOR_PADDING } else { ITEM_PADDING };
            item.cast::<Control>()?.SetPadding(padding)?;
            items.Append(&item)?;
        }
        Ok(())
    }
}

thread_local! {
    static OPEN: Cell<bool> = const { Cell::new(false) };
}

pub fn show(owner: *mut c_void, at: (i32, i32), entries: &[Entry], dark: bool) -> Result<usize> {
    if OPEN.replace(true) {
        return Ok(0);
    }
    let focus = unsafe { GetFocus() };
    let shown = show_once(HWND(owner), at, entries, dark);
    if !focus.is_invalid() {
        let _ = unsafe { SetFocus(Some(focus)) };
    }
    OPEN.set(false);
    shown
}

fn ours(window: HWND, owner: HWND) -> bool {
    window == owner || unsafe { IsChild(owner, window) }.as_bool()
}

fn elsewhere() -> bool {
    let mut process = 0;
    let window = unsafe { GetForegroundWindow() };
    unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
    !window.is_invalid() && process != unsafe { GetCurrentProcessId() }
}

fn wait_until_loaded(root: &FrameworkElement) -> Result<bool> {
    let mut message = MSG::default();
    while !root.IsLoaded()? {
        unsafe {
            if PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                if message.message == WM_QUIT {
                    PostQuitMessage(message.wParam.0 as i32);
                    return Ok(false);
                }
                dispatch(&message);
            } else {
                MsgWaitForMultipleObjects(None, false, 5, QS_ALLINPUT);
            }
        }
    }
    Ok(true)
}

fn show_once(owner: HWND, at: (i32, i32), entries: &[Entry], dark: bool) -> Result<usize> {
    let (bridge, root) = with_island(owner, |island| Ok((island.source.SiteBridge()?.cast::<DesktopSiteBridge>()?, island.root.cast::<FrameworkElement>()?)))?;
    bridge.MoveAndResize(RectInt32 { x: at.0, y: at.1, width: 1, height: 1 })?;
    bridge.Show()?;
    root.SetRequestedTheme(if dark { ElementTheme::Dark } else { ElementTheme::Light })?;
    if !wait_until_loaded(&root)? {
        return Ok(0);
    }
    let flyout = MenuFlyout::new()?;
    let mut picking = Picking::default();
    picking.fill(&flyout.Items()?, entries)?;
    let base: FlyoutBase = flyout.cast()?;
    base.SetShouldConstrainToRootBounds(false)?;
    let closed = Arc::new(AtomicBool::new(false));
    let done = closed.clone();
    picking.revokers.push(base.Closed(move |_, _| done.store(true, Ordering::SeqCst))?);
    flyout.ShowAt(&root, Point { x: 0.0, y: 0.0 })?;
    let mut message = MSG::default();
    while !closed.load(Ordering::SeqCst) && next(&mut message) {
        let pressed = matches!(message.message, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN | WM_NCMBUTTONDOWN | WM_NCXBUTTONDOWN);
        if pressed && ours(unsafe { WindowFromPoint(message.pt) }, owner) {
            base.Hide()?;
            continue;
        }
        dispatch(&message);
        picking.hook_toggles()?;
        if picking.dismiss.swap(false, Ordering::SeqCst) || elsewhere() {
            base.Hide()?;
        }
    }
    bridge.Hide()?;
    Ok(picking.chosen.load(Ordering::SeqCst))
}
