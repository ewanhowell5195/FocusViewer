mod common;

use common::*;
use std::ffi::c_void;
use viewer::handlers::{APP_THUMBNAIL, FILE_PREVIEW, FILE_THUMBNAIL, IMAGE_THUMBNAIL, MENU, STREAM_PREVIEW, STREAM_THUMBNAIL, TEXTURE_THUMBNAIL, class_id, handler_of};
use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_NOINTERFACE, E_POINTER, S_OK};
use windows::Win32::System::Com::IClassFactory;
use windows::Win32::System::Ole::{IObjectWithSite, IOleWindow};
use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithFile, IInitializeWithStream};
use windows::Win32::UI::Shell::{IPreviewHandler, IThumbnailProvider};
use windows::core::{GUID, IUnknown, Interface};

const HANDLERS: [u64; 7] = [STREAM_THUMBNAIL, FILE_THUMBNAIL, STREAM_PREVIEW, FILE_PREVIEW, IMAGE_THUMBNAIL, TEXTURE_THUMBNAIL, APP_THUMBNAIL];

fn ask(class: &GUID, iid: &GUID) -> (windows::core::HRESULT, *mut c_void) {
    let mut object = 0x1234 as *mut c_void;
    let result = unsafe { get_class()(class, iid, &mut object) };
    if !object.is_null() && result.is_ok() {
        unsafe { drop(IUnknown::from_raw(object)) };
    }
    (result, object)
}

#[test]
fn unknown_classes_are_refused() {
    let classes = [
        GUID::zeroed(),
        GUID::from_u128(0x12345678_9abc_def0_1234_56789abcdef0),
        class_id(0, BUILD),
        class_id(STREAM_THUMBNAIL ^ 1, BUILD),
        class_id(handler_of(&MENU), BUILD),
        MENU,
        IClassFactory::IID,
        IThumbnailProvider::IID,
    ];
    for class in classes {
        let (result, object) = ask(&class, &IClassFactory::IID);
        assert_eq!(result, CLASS_E_CLASSNOTAVAILABLE, "{class:?}");
        assert!(object.is_null(), "{class:?}: the out pointer was not cleared");
    }
}

#[test]
fn known_classes_are_served_for_any_build() {
    for handler in HANDLERS {
        for build in [0, 1, 7, 0x1234_5678_9abc, u64::MAX] {
            let (result, object) = ask(&class_id(handler, build), &IClassFactory::IID);
            assert_eq!(result, S_OK, "handler {handler:x} build {build:x}");
            assert!(!object.is_null());
        }
        assert_eq!(ask(&class_id(handler, BUILD), &IUnknown::IID).0, S_OK);
        let (result, object) = ask(&class_id(handler, BUILD), &IThumbnailProvider::IID);
        assert_eq!(result, E_NOINTERFACE, "handler {handler:x} gave a factory as a thumbnail provider");
        assert!(object.is_null());
    }
}

#[test]
fn null_arguments_are_refused() {
    let class = class_id(STREAM_THUMBNAIL, BUILD);
    let mut object = std::ptr::null_mut();
    unsafe {
        assert_eq!(get_class()(std::ptr::null(), &IClassFactory::IID, &mut object), E_POINTER);
        assert_eq!(get_class()(&class, std::ptr::null(), &mut object), E_POINTER);
        assert_eq!(get_class()(&class, &IClassFactory::IID, std::ptr::null_mut()), E_POINTER);
    }
    let factory = factory(FILE_THUMBNAIL).unwrap();
    let mut made = 0x1234 as *mut c_void;
    unsafe {
        assert_eq!((factory.vtable().CreateInstance)(factory.as_raw(), std::ptr::null_mut(), std::ptr::null(), &mut made), E_POINTER);
        assert_eq!((factory.vtable().CreateInstance)(factory.as_raw(), std::ptr::null_mut(), &IUnknown::IID, std::ptr::null_mut()), E_POINTER);
    }
}

#[test]
fn aggregation_is_refused() {
    for handler in HANDLERS {
        let factory = factory(handler).unwrap();
        let outer = create(STREAM_THUMBNAIL).unwrap();
        let mut made = 0x1234 as *mut c_void;
        let result = unsafe { (factory.vtable().CreateInstance)(factory.as_raw(), outer.as_raw(), &IUnknown::IID, &mut made) };
        assert_eq!(result, CLASS_E_NOAGGREGATION, "handler {handler:x}");
        assert!(made.is_null());
    }
}

fn has<T: Interface>(object: &IUnknown) -> bool {
    object.cast::<T>().is_ok()
}

#[test]
fn each_class_makes_the_right_object() {
    let cases: [(u64, [bool; 6]); 7] = [
        (STREAM_THUMBNAIL, [true, false, true, false, false, false]),
        (FILE_THUMBNAIL, [false, true, true, false, false, false]),
        (STREAM_PREVIEW, [true, false, false, true, true, true]),
        (FILE_PREVIEW, [false, true, false, true, true, true]),
        (IMAGE_THUMBNAIL, [true, false, true, false, false, false]),
        (TEXTURE_THUMBNAIL, [false, true, true, false, false, false]),
        (APP_THUMBNAIL, [false, true, true, false, false, false]),
    ];
    for (handler, expected) in cases {
        let object = create(handler).unwrap();
        let found = [has::<IInitializeWithStream>(&object), has::<IInitializeWithFile>(&object), has::<IThumbnailProvider>(&object), has::<IPreviewHandler>(&object), has::<IObjectWithSite>(&object), has::<IOleWindow>(&object)];
        assert_eq!(found, expected, "handler {handler:x}: stream, file, thumbnail, preview, site, window");
        let factory = factory(handler).unwrap();
        let mut made = 0x1234 as *mut c_void;
        let wrong = if expected[2] { IPreviewHandler::IID } else { IThumbnailProvider::IID };
        let result = unsafe { (factory.vtable().CreateInstance)(factory.as_raw(), std::ptr::null_mut(), &wrong, &mut made) };
        assert_eq!(result, E_NOINTERFACE, "handler {handler:x}");
        assert!(made.is_null());
    }
}

#[test]
fn a_factory_makes_many_objects() {
    let factory = factory(STREAM_PREVIEW).unwrap();
    let objects: Vec<IUnknown> = (0..20).map(|_| unsafe { factory.CreateInstance(None) }.unwrap()).collect();
    for pair in objects.windows(2) {
        assert_ne!(pair[0].as_raw(), pair[1].as_raw());
    }
}
