#![allow(non_snake_case, linker_messages)]

use focusviewer::formats::is_model;
use std::ffi::c_void;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use viewer::handlers::{MENU, PREVIEW_VERB, PROGRAM};
use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_NOTIMPL, E_POINTER, HMODULE, S_FALSE, S_OK};
use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx, IClassFactory, IClassFactory_Impl};
use windows::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW};
use windows::Win32::UI::Shell::{ECF_DEFAULT, ECS_ENABLED, ECS_HIDDEN, IEnumExplorerCommand, IExplorerCommand, IExplorerCommand_Impl, IShellItemArray, SHStrDupW, SIGDN_FILESYSPATH};
use windows::core::{BOOL, GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, Ref, implement};

static IN_USE: AtomicUsize = AtomicUsize::new(0);

struct Using;

impl Using {
    fn new() -> Self {
        IN_USE.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for Using {
    fn drop(&mut self) {
        IN_USE.fetch_sub(1, Ordering::SeqCst);
    }
}

fn duplicate(text: &str) -> windows::core::Result<PWSTR> {
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe { SHStrDupW(PCWSTR(wide.as_ptr())) }
}

fn program() -> windows::core::Result<PathBuf> {
    let mut module = HMODULE::default();
    unsafe { GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, PCWSTR(program as *const () as *const u16), &mut module)? };
    let mut name = vec![0u16; 32768];
    let length = unsafe { GetModuleFileNameW(Some(module), &mut name) } as usize;
    let library = PathBuf::from(std::ffi::OsString::from_wide(&name[..length]));
    Ok(library.with_file_name(PROGRAM))
}

fn paths(items: Ref<IShellItemArray>) -> windows::core::Result<Vec<PathBuf>> {
    let Some(items) = items.as_ref() else { return Ok(Vec::new()) };
    let mut found = Vec::new();
    for index in 0..unsafe { items.GetCount()? } {
        let item = unsafe { items.GetItemAt(index)? };
        let name = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH)? };
        found.push(PathBuf::from(unsafe { name.to_string()? }));
        unsafe { CoTaskMemFree(Some(name.0 as *const c_void)) };
    }
    Ok(found)
}

#[implement(IExplorerCommand)]
struct Preview {
    _using: Using,
}

impl IExplorerCommand_Impl for Preview_Impl {
    fn GetTitle(&self, _: Ref<IShellItemArray>) -> windows::core::Result<PWSTR> {
        duplicate(PREVIEW_VERB)
    }

    fn GetIcon(&self, _: Ref<IShellItemArray>) -> windows::core::Result<PWSTR> {
        duplicate(&format!("{},0", program()?.display()))
    }

    fn GetToolTip(&self, _: Ref<IShellItemArray>) -> windows::core::Result<PWSTR> {
        Err(E_NOTIMPL.into())
    }

    fn GetCanonicalName(&self) -> windows::core::Result<GUID> {
        Ok(MENU)
    }

    fn GetState(&self, items: Ref<IShellItemArray>, _: BOOL) -> windows::core::Result<u32> {
        let found = paths(items)?;
        let shown = !found.is_empty() && found.iter().all(|path| is_model(path));
        Ok(if shown { ECS_ENABLED.0 as u32 } else { ECS_HIDDEN.0 as u32 })
    }

    fn Invoke(&self, items: Ref<IShellItemArray>, _: Ref<IBindCtx>) -> windows::core::Result<()> {
        let program = program()?;
        for path in paths(items)?.into_iter().filter(|path| is_model(path)) {
            std::process::Command::new(&program).arg(path).spawn().map_err(|error| windows::core::Error::from_hresult(error.raw_os_error().map_or(E_FAIL, |code| HRESULT::from_win32(code as u32))))?;
        }
        Ok(())
    }

    fn GetFlags(&self) -> windows::core::Result<u32> {
        Ok(ECF_DEFAULT.0 as u32)
    }

    fn EnumSubCommands(&self) -> windows::core::Result<IEnumExplorerCommand> {
        Err(E_NOTIMPL.into())
    }
}

#[implement(IClassFactory)]
struct Factory {
    _using: Using,
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, iid: *const GUID, object: *mut *mut c_void) -> windows::core::Result<()> {
        if object.is_null() || iid.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *object = std::ptr::null_mut() };
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let made: IExplorerCommand = Preview { _using: Using::new() }.into();
        unsafe { made.query(iid, object).ok() }
    }

    fn LockServer(&self, lock: BOOL) -> windows::core::Result<()> {
        if lock.as_bool() {
            IN_USE.fetch_add(1, Ordering::SeqCst);
        } else {
            IN_USE.fetch_sub(1, Ordering::SeqCst);
        }
        Ok(())
    }
}

#[unsafe(no_mangle)]
unsafe extern "system" fn DllGetClassObject(class: *const GUID, iid: *const GUID, object: *mut *mut c_void) -> HRESULT {
    if class.is_null() || iid.is_null() || object.is_null() {
        return E_POINTER;
    }
    unsafe {
        *object = std::ptr::null_mut();
        if *class != MENU {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory: IClassFactory = Factory { _using: Using::new() }.into();
        factory.query(iid, object)
    }
}

#[unsafe(no_mangle)]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    if IN_USE.load(Ordering::SeqCst) == 0 { S_OK } else { S_FALSE }
}
