#![allow(non_snake_case, linker_messages)]

mod preview;
mod thumbnail;

use anyhow::{Context, Result, ensure};
use preview::{FilePreview, StreamPreview};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use thumbnail::{FileThumbnail, StreamThumbnail};
use viewer::handlers::{APP_THUMBNAIL, FILE_PREVIEW, FILE_THUMBNAIL, IMAGE_THUMBNAIL, STREAM_PREVIEW, STREAM_THUMBNAIL, TEXTURE_THUMBNAIL, handler_of};
use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_POINTER, HMODULE, S_FALSE, S_OK};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl, IStream, STATFLAG_NONAME, STATSTG};
use windows::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN, GetModuleHandleExW};
use windows::core::{BOOL, GUID, HRESULT, IUnknown, Interface, PCWSTR, Ref, implement};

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

fn failed(error: anyhow::Error) -> windows::core::Error {
    windows::core::Error::new(E_FAIL, format!("{error:#}"))
}

fn read_all(stream: &IStream) -> Result<Vec<u8>> {
    let mut about = STATSTG::default();
    unsafe { stream.Stat(&mut about, STATFLAG_NONAME)? };
    let size = usize::try_from(about.cbSize)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).context("the file is too large to read")?;
    bytes.resize(size, 0);
    let mut at = 0;
    while at < size {
        let mut read = 0;
        let want = (size - at).min(1 << 26) as u32;
        unsafe { stream.Read(bytes[at..].as_mut_ptr() as *mut c_void, want, Some(&mut read)).ok()? };
        ensure!(read > 0, "the file ended early");
        at += read as usize;
    }
    Ok(bytes)
}

fn this_library(flags: u32) -> windows::core::Result<HMODULE> {
    let mut module = HMODULE::default();
    unsafe { GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | flags, PCWSTR(this_library as *const () as *const u16), &mut module)? };
    Ok(module)
}

// Rendering starts worker threads that never exit, so the library can't be unloaded after it.
fn pin() -> windows::core::Result<()> {
    this_library(GET_MODULE_HANDLE_EX_FLAG_PIN)?;
    Ok(())
}

#[implement(IClassFactory)]
struct Factory {
    handler: u64,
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
        let made: IUnknown = match self.handler {
            FILE_THUMBNAIL => FileThumbnail::models().into(),
            STREAM_THUMBNAIL => {
                pin()?;
                StreamThumbnail::models().into()
            }
            IMAGE_THUMBNAIL => StreamThumbnail::images().into(),
            TEXTURE_THUMBNAIL => FileThumbnail::textures().into(),
            APP_THUMBNAIL => FileThumbnail::for_app().into(),
            STREAM_PREVIEW => {
                pin()?;
                StreamPreview::new().into()
            }
            FILE_PREVIEW => {
                pin()?;
                FilePreview::new().into()
            }
            _ => return Err(CLASS_E_CLASSNOTAVAILABLE.into()),
        };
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
        let handler = handler_of(&*class);
        if ![STREAM_THUMBNAIL, FILE_THUMBNAIL, STREAM_PREVIEW, FILE_PREVIEW, IMAGE_THUMBNAIL, TEXTURE_THUMBNAIL, APP_THUMBNAIL].contains(&handler) {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory: IClassFactory = Factory { handler, _using: Using::new() }.into();
        factory.query(iid, object)
    }
}

#[unsafe(no_mangle)]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    if IN_USE.load(Ordering::SeqCst) == 0 { S_OK } else { S_FALSE }
}
