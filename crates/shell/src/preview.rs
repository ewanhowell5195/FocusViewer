use crate::{Using, failed, read_all};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::os::windows::io::AsRawHandle;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use viewer::{Source, Viewer};
use windows::Win32::Foundation::{COLORREF, CloseHandle, E_FAIL, E_NOTIMPL, E_POINTER, E_UNEXPECTED, HANDLE, HWND, LPARAM, RECT, S_FALSE, WAIT_EVENT, WAIT_OBJECT_0, WPARAM};
use windows::Win32::Graphics::Gdi::LOGFONTW;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, IStream};
use windows::Win32::System::Ole::{IObjectWithSite, IObjectWithSite_Impl, IOleWindow, IOleWindow_Impl};
use windows::Win32::System::Threading::{CreateEventW, GetCurrentThreadId, INFINITE, SetEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithFile, IInitializeWithFile_Impl, IInitializeWithStream, IInitializeWithStream_Impl};
use windows::Win32::UI::Shell::{IPreviewHandler, IPreviewHandler_Impl, IPreviewHandlerFrame, IPreviewHandlerVisuals, IPreviewHandlerVisuals_Impl};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, DispatchMessageW, GUITHREADINFO, GetGUIThreadInfo, GetMessageW, MSG, MsgWaitForMultipleObjects, PM_NOREMOVE, PM_QS_SENDMESSAGE, PeekMessageW, PostThreadMessageW, QS_SENDMESSAGE, SW_HIDE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOZORDER, SetParent, SetWindowPos, ShowWindowAsync, TranslateMessage, WM_APP, WM_QUIT,
};
use windows::core::{BOOL, GUID, IUnknown, Interface, PCWSTR, Ref, Result, implement};

const FOCUS: u32 = WM_APP;
const ENDING_WAIT: u32 = 1000;

static ENDING: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

#[derive(Clone, Copy)]
struct Stage {
    window: HWND,
    thread: u32,
}

#[derive(Default)]
struct Pane {
    source: RefCell<Option<Source>>,
    site: RefCell<Option<IUnknown>>,
    parent: Cell<HWND>,
    area: Cell<RECT>,
    backdrop: Cell<Option<COLORREF>>,
    stage: Cell<Option<Stage>>,
    thread: RefCell<Option<JoinHandle<()>>>,
}

fn stage(parent: HWND, area: RECT, source: Source, backdrop: Option<COLORREF>) -> anyhow::Result<(Stage, JoinHandle<()>)> {
    let ready = unsafe { CreateEventW(None, true, false, None)? };
    let (sender, receiver) = channel();
    let (parent, signal) = (parent.0 as usize, ready.0 as usize);
    let thread = std::thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let made = Viewer::embed(HWND(parent as *mut c_void), area, source, backdrop);
        let window = made.as_ref().ok().copied();
        let _ = sender.send(made.map(|window| (window.0 as usize, unsafe { GetCurrentThreadId() })));
        let _ = unsafe { SetEvent(HANDLE(signal as *mut c_void)) };
        let Some(window) = window else { return };
        let mut message = MSG::default();
        while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
            if message.hwnd.is_invalid() && message.message == FOCUS {
                let _ = unsafe { SetFocus(Some(window)) };
                continue;
            }
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        let _ = unsafe { DestroyWindow(window) };
    });
    // The parent window can belong to this thread, which has to keep answering it while the viewer starts.
    answer_while_waiting(&[ready, HANDLE(thread.as_raw_handle())], INFINITE);
    let _ = unsafe { CloseHandle(ready) };
    let (window, id) = receiver.recv()??;
    Ok((Stage { window: HWND(window as *mut c_void), thread: id }, thread))
}

fn answer_while_waiting(waits: &[HANDLE], timeout: u32) {
    let message = WAIT_EVENT(WAIT_OBJECT_0.0 + waits.len() as u32);
    while unsafe { MsgWaitForMultipleObjects(Some(waits), false, timeout, QS_SENDMESSAGE) } == message {
        let mut message = MSG::default();
        let _ = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE) };
    }
}

fn wait_for_ended_previews() {
    let ending = std::mem::take(&mut *ENDING.lock().unwrap_or_else(PoisonError::into_inner));
    for thread in &ending {
        answer_while_waiting(&[HANDLE(thread.as_raw_handle())], ENDING_WAIT);
    }
    ENDING.lock().unwrap_or_else(PoisonError::into_inner).extend(ending.into_iter().filter(|thread| !thread.is_finished()));
}

#[implement(IInitializeWithStream, IPreviewHandler, IPreviewHandlerVisuals, IObjectWithSite, IOleWindow)]
pub struct StreamPreview {
    pane: Pane,
    _using: Using,
}

#[implement(IInitializeWithFile, IPreviewHandler, IPreviewHandlerVisuals, IObjectWithSite, IOleWindow)]
pub struct FilePreview {
    pane: Pane,
    _using: Using,
}

impl StreamPreview {
    pub fn new() -> Self {
        Self { pane: Pane::default(), _using: Using::new() }
    }
}

impl FilePreview {
    pub fn new() -> Self {
        Self { pane: Pane::default(), _using: Using::new() }
    }
}

impl Pane {
    fn place(&self, area: *const RECT) -> Result<()> {
        let area = *unsafe { area.as_ref() }.ok_or(E_POINTER)?;
        self.area.set(area);
        let Some(stage) = self.stage.get() else { return Ok(()) };
        unsafe { SetWindowPos(stage.window, None, area.left, area.top, area.right - area.left, area.bottom - area.top, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS) }
    }

    fn set_window(&self, parent: HWND, area: *const RECT) -> Result<()> {
        self.parent.set(parent);
        if let Some(stage) = self.stage.get() {
            unsafe { SetParent(stage.window, Some(parent))? };
        }
        self.place(area)
    }

    fn set_backdrop(&self, color: COLORREF) -> Result<()> {
        self.backdrop.set(Some(color));
        self.stage.get().map_or(Ok(()), |stage| Viewer::set_backdrop(stage.window, color))
    }

    fn show(&self) -> Result<()> {
        self.close();
        let source = self.source.borrow().clone().ok_or(E_UNEXPECTED)?;
        wait_for_ended_previews();
        let (stage, thread) = stage(self.parent.get(), self.area.get(), source, self.backdrop.get()).map_err(failed)?;
        self.stage.set(Some(stage));
        self.thread.replace(Some(thread));
        Ok(())
    }

    fn close(&self) {
        if let Some(stage) = self.stage.take() {
            unsafe {
                let _ = ShowWindowAsync(stage.window, SW_HIDE);
                let _ = PostThreadMessageW(stage.thread, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(thread) = self.thread.take() {
            ENDING.lock().unwrap_or_else(PoisonError::into_inner).push(thread);
        }
    }

    fn unload(&self) {
        self.close();
        self.source.take();
    }

    fn focus(&self) -> Result<()> {
        let stage = self.stage.get().ok_or(S_FALSE)?;
        unsafe { PostThreadMessageW(stage.thread, FOCUS, WPARAM(0), LPARAM(0)) }
    }

    fn focused(&self) -> Result<HWND> {
        let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let focused = match self.stage.get() {
            Some(stage) if unsafe { GetGUIThreadInfo(stage.thread, &mut info) }.is_ok() => info.hwndFocus,
            _ => unsafe { GetFocus() },
        };
        if focused.is_invalid() { Err(E_FAIL.into()) } else { Ok(focused) }
    }

    fn pass_key(&self, message: *const MSG) -> Result<()> {
        let frame = self.site.borrow().as_ref().and_then(|site| site.cast::<IPreviewHandlerFrame>().ok()).ok_or(S_FALSE)?;
        let result = unsafe { (frame.vtable().TranslateAccelerator)(frame.as_raw(), message) };
        if result.0 == 0 { Ok(()) } else { Err(result.into()) }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.close();
    }
}

impl IInitializeWithStream_Impl for StreamPreview_Impl {
    fn Initialize(&self, stream: Ref<IStream>, _mode: u32) -> Result<()> {
        *self.pane.source.borrow_mut() = Some(Source::Bytes(Arc::new(read_all(stream.ok()?).map_err(failed)?)));
        Ok(())
    }
}

impl IInitializeWithFile_Impl for FilePreview_Impl {
    fn Initialize(&self, path: &PCWSTR, _mode: u32) -> Result<()> {
        *self.pane.source.borrow_mut() = Some(Source::File(unsafe { path.to_string() }?.into()));
        Ok(())
    }
}

macro_rules! preview {
    ($name:ident) => {
        impl IPreviewHandler_Impl for $name {
            fn SetWindow(&self, parent: HWND, area: *const RECT) -> Result<()> {
                self.pane.set_window(parent, area)
            }

            fn SetRect(&self, area: *const RECT) -> Result<()> {
                self.pane.place(area)
            }

            fn DoPreview(&self) -> Result<()> {
                self.pane.show()
            }

            fn Unload(&self) -> Result<()> {
                self.pane.unload();
                Ok(())
            }

            fn SetFocus(&self) -> Result<()> {
                self.pane.focus()
            }

            fn QueryFocus(&self) -> Result<HWND> {
                self.pane.focused()
            }

            fn TranslateAccelerator(&self, message: *const MSG) -> Result<()> {
                self.pane.pass_key(message)
            }
        }

        impl IPreviewHandlerVisuals_Impl for $name {
            fn SetBackgroundColor(&self, color: COLORREF) -> Result<()> {
                self.pane.set_backdrop(color)
            }

            fn SetFont(&self, _font: *const LOGFONTW) -> Result<()> {
                Ok(())
            }

            fn SetTextColor(&self, _color: COLORREF) -> Result<()> {
                Ok(())
            }
        }

        impl IObjectWithSite_Impl for $name {
            fn SetSite(&self, site: Ref<IUnknown>) -> Result<()> {
                *self.pane.site.borrow_mut() = site.cloned();
                Ok(())
            }

            fn GetSite(&self, iid: *const GUID, out: *mut *mut c_void) -> Result<()> {
                if iid.is_null() || out.is_null() {
                    return Err(E_POINTER.into());
                }
                unsafe {
                    *out = std::ptr::null_mut();
                    self.pane.site.borrow().as_ref().ok_or(E_FAIL)?.query(iid, out).ok()
                }
            }
        }

        impl IOleWindow_Impl for $name {
            fn GetWindow(&self) -> Result<HWND> {
                Ok(self.pane.parent.get())
            }

            fn ContextSensitiveHelp(&self, _enter: BOOL) -> Result<()> {
                Err(E_NOTIMPL.into())
            }
        }
    };
}

preview!(StreamPreview_Impl);
preview!(FilePreview_Impl);
