mod common;

use common::*;
use std::ffi::c_void;
use std::time::Duration;
use viewer::handlers::{FILE_PREVIEW, FILE_THUMBNAIL, IMAGE_THUMBNAIL, LIBRARY, STREAM_PREVIEW, STREAM_THUMBNAIL, TEXTURE_THUMBNAIL, class_id};
use viewer::system::wide;
use windows::Win32::Foundation::{CLASS_E_NOAGGREGATION, FreeLibrary, RECT, S_FALSE, S_OK};
use windows::Win32::System::Com::IClassFactory;
use windows::Win32::System::Ole::IOleWindow;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{IPreviewHandler, IThumbnailProvider};
use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
use windows::core::{GUID, IUnknown, Interface, PCWSTR};

fn state() -> windows::core::HRESULT {
    unsafe { can_unload()() }
}

#[test]
fn unloading_follows_every_reference() {
    within(Duration::from_secs(120), "the reference counting checks", || {
        assert_eq!(state(), S_OK, "the library is busy before anything was made");

        let factory = factory(FILE_THUMBNAIL).unwrap();
        assert_eq!(state(), S_FALSE, "a live factory");
        let copy = factory.clone();
        drop(factory);
        assert_eq!(state(), S_FALSE, "a copied factory");
        drop(copy);
        assert_eq!(state(), S_OK, "after the factory went");

        let factory = self::factory(STREAM_THUMBNAIL).unwrap();
        unsafe { factory.LockServer(true) }.unwrap();
        drop(factory);
        assert_eq!(state(), S_FALSE, "a locked server");
        let factory = self::factory(STREAM_THUMBNAIL).unwrap();
        unsafe {
            factory.LockServer(true).unwrap();
            factory.LockServer(false).unwrap();
        }
        drop(factory);
        assert_eq!(state(), S_FALSE, "one lock left");
        let factory = self::factory(STREAM_THUMBNAIL).unwrap();
        unsafe { factory.LockServer(false) }.unwrap();
        drop(factory);
        assert_eq!(state(), S_OK, "every lock released");

        for handler in [STREAM_THUMBNAIL, FILE_THUMBNAIL, STREAM_PREVIEW, FILE_PREVIEW, IMAGE_THUMBNAIL, TEXTURE_THUMBNAIL] {
            let object = create(handler).unwrap();
            assert_eq!(state(), S_FALSE, "handler {handler:x} object alive");
            let other: IUnknown = object.cast::<IOleWindow>().map(|window| window.into()).or_else(|_| object.cast::<IThumbnailProvider>().map(|provider| provider.into())).unwrap();
            drop(object);
            assert_eq!(state(), S_FALSE, "handler {handler:x} held through another interface");
            drop(other);
            assert_eq!(state(), S_OK, "handler {handler:x} released");
        }

        let unknown = GUID::from_u128(0xdeadbeef_0000_0000_0000_000000000000);
        let mut raw = std::ptr::null_mut();
        assert!(unsafe { get_class()(&unknown, &IClassFactory::IID, &mut raw) }.is_err());
        let mut raw = std::ptr::null_mut();
        assert!(unsafe { get_class()(&class_id(FILE_PREVIEW, 1), &IThumbnailProvider::IID, &mut raw) }.is_err());
        assert_eq!(state(), S_OK, "a refused class leaked a reference");

        let factory = self::factory(FILE_PREVIEW).unwrap();
        let outer = create(FILE_THUMBNAIL).unwrap();
        let mut made: *mut c_void = std::ptr::null_mut();
        assert_eq!(unsafe { (factory.vtable().CreateInstance)(factory.as_raw(), outer.as_raw(), &IUnknown::IID, &mut made) }, CLASS_E_NOAGGREGATION);
        let mut made: *mut c_void = std::ptr::null_mut();
        assert!(unsafe { (factory.vtable().CreateInstance)(factory.as_raw(), std::ptr::null_mut(), &IThumbnailProvider::IID, &mut made) }.is_err());
        drop((factory, outer));
        assert_eq!(state(), S_OK, "a refused object leaked a reference");

        let used = with_stream(STREAM_THUMBNAIL, &stream_of(&model("cube.off")).unwrap()).unwrap();
        thumbnail(&used, 32).unwrap();
        assert_eq!(state(), S_FALSE);
        drop(used);
        assert_eq!(state(), S_OK, "a used stream thumbnail");

        for name in ["checker.png", "c.tga"] {
            let used = with_stream(IMAGE_THUMBNAIL, &stream_of(&model(name)).unwrap()).unwrap();
            picture(&used, 256).unwrap();
            assert_eq!(state(), S_FALSE);
            drop(used);
            assert_eq!(state(), S_OK, "a used image thumbnail");
        }

        let failed = with_stream(STREAM_THUMBNAIL, &memory_stream(b"nothing")).unwrap();
        assert!(thumbnail(&failed, 32).is_err());
        drop(failed);
        assert_eq!(state(), S_OK, "a failed stream thumbnail");

        let host = host_window(300, 300);
        for handler in [STREAM_PREVIEW, FILE_PREVIEW] {
            let preview: IPreviewHandler = initialized(handler, &model("pillar.glb")).unwrap().cast().unwrap();
            unsafe {
                preview.SetWindow(host, &RECT { left: 0, top: 0, right: 200, bottom: 200 }).unwrap();
                preview.DoPreview().unwrap();
            }
            pump(Duration::from_millis(300));
            unsafe { preview.Unload() }.unwrap();
            assert_eq!(state(), S_FALSE, "an unloaded preview still referenced");
            drop(preview);
            pump_until(Duration::from_secs(5), "the preview closing", || views(host).is_empty());
            assert_eq!(state(), S_OK, "handler {handler:x} preview released");

            let abandoned: IPreviewHandler = initialized(handler, &model("pillar.glb")).unwrap().cast().unwrap();
            unsafe {
                abandoned.SetWindow(host, &RECT { left: 0, top: 0, right: 200, bottom: 200 }).unwrap();
                abandoned.DoPreview().unwrap();
            }
            drop(abandoned);
            pump_until(Duration::from_secs(5), "a released preview closing", || views(host).is_empty());
            assert_eq!(state(), S_OK, "handler {handler:x} preview released without Unload");
        }
        unsafe { DestroyWindow(host).unwrap() };

        let name = wide(LIBRARY);
        let loaded = unsafe { GetModuleHandleW(PCWSTR(name.as_ptr())) }.expect("the library is not loaded");
        assert_eq!(loaded, library());
        for _ in 0..3 {
            let _ = unsafe { FreeLibrary(loaded) };
        }
        assert!(unsafe { GetModuleHandleW(PCWSTR(name.as_ptr())) }.is_ok(), "the library was unloaded after rendering started");
        assert_eq!(state(), S_OK);
    });
}
