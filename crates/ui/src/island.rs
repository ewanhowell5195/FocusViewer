use crate::bindings::*;
use std::cell::RefCell;
use std::ffi::c_void;
use windows::Win32::Foundation::{E_FAIL, HWND};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG, PostQuitMessage, TranslateMessage};
use windows_core::{BOOL, Error, HRESULT, HSTRING, Interface, PCSTR, Result, s};

type PreTranslate = unsafe extern "system" fn(*const MSG) -> BOOL;

struct Host {
    pre_translate: PreTranslate,
    _controller: Option<DispatcherQueueController>,
    _manager: WindowsXamlManager,
    _app: Application,
}

pub(crate) struct Island {
    pub owner: HWND,
    pub source: DesktopWindowXamlSource,
    pub root: Grid,
}

thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
    static ISLANDS: RefCell<Vec<Island>> = const { RefCell::new(Vec::new()) };
}

fn export(library: &str, name: PCSTR) -> Result<*const c_void> {
    let program = std::env::current_exe().map_err(|error| Error::new(E_FAIL, error.to_string()))?;
    let path = program.with_file_name(library);
    let module = unsafe { LoadLibraryW(&HSTRING::from(path.as_os_str()))? };
    let found = unsafe { GetProcAddress(module, name) }.ok_or_else(Error::from_thread)?;
    Ok(found as *const c_void)
}

fn started() -> bool {
    HOST.with_borrow(Option::is_some)
}

pub(crate) fn start() -> Result<()> {
    if started() {
        return Ok(());
    }
    crate::runtime::load()?;
    let controller = match DispatcherQueue::GetForCurrentThread() {
        Ok(_) => None,
        Err(_) => Some(DispatcherQueueController::CreateOnCurrentThread()?),
    };
    let app = crate::app::compose(|| {})?;
    let manager = WindowsXamlManager::InitializeForCurrentThread()?;
    app.SetResources(&XamlControlsResources::new()?)?;
    let pre_translate = unsafe { std::mem::transmute::<*const c_void, PreTranslate>(export("Microsoft.UI.Windowing.Core.dll", s!("ContentPreTranslateMessage"))?) };
    HOST.set(Some(Host { pre_translate, _controller: controller, _manager: manager, _app: app }));
    Ok(())
}

fn window_id(window: HWND) -> Result<WindowId> {
    let find: unsafe extern "system" fn(HWND, *mut WindowId) -> HRESULT = unsafe { std::mem::transmute(export("Microsoft.Internal.FrameworkUdk.dll", s!("Windowing_GetWindowIdFromWindow"))?) };
    let mut id = WindowId::default();
    unsafe { find(window, &mut id) }.ok()?;
    Ok(id)
}

pub(crate) fn with_island<T>(owner: HWND, work: impl FnOnce(&Island) -> Result<T>) -> Result<T> {
    start()?;
    let known = ISLANDS.with_borrow(|islands| islands.iter().any(|island| island.owner == owner));
    if !known {
        let source = DesktopWindowXamlSource::new()?;
        source.Initialize(window_id(owner)?)?;
        let root = Grid::new()?;
        source.SetContent(&root)?;
        ISLANDS.with_borrow_mut(|islands| islands.push(Island { owner, source, root }));
    }
    let island = ISLANDS.with_borrow(|islands| islands.iter().find(|island| island.owner == owner).map(|island| Island { owner, source: island.source.clone(), root: island.root.clone() }));
    work(&island.expect("the island was just made"))
}

pub fn forget(owner: *mut c_void) {
    let owner = HWND(owner);
    let gone: Vec<Island> = ISLANDS.with_borrow_mut(|islands| islands.extract_if(.., |island| island.owner == owner).collect());
    for island in gone {
        let _ = island.source.cast::<IClosable>().and_then(|closable| closable.Close());
    }
}

pub fn pre_translate(message: *const c_void) -> bool {
    let translate = HOST.with_borrow(|host| host.as_ref().map(|host| host.pre_translate));
    translate.is_some_and(|translate| unsafe { translate(message as *const MSG) }.as_bool())
}

pub(crate) fn dispatch(message: &MSG) {
    if !pre_translate(message as *const MSG as *const c_void) {
        unsafe {
            let _ = TranslateMessage(message);
            DispatchMessageW(message);
        }
    }
}

pub(crate) fn next(message: &mut MSG) -> bool {
    let got = unsafe { GetMessageW(message, None, 0, 0) };
    if got.0 == 0 {
        unsafe { PostQuitMessage(message.wParam.0 as i32) };
    }
    got.0 > 0
}
