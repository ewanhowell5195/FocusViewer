#![allow(clippy::unusual_byte_groupings)]

use windows::core::GUID;

pub const LIBRARY: &str = "focusviewer_shell.dll";
pub const PROGRAM: &str = "focusviewer.exe";
pub const MENU_LIBRARY: &str = "focusviewer_menu.dll";
pub const PREVIEW_VERB: &str = "Preview with FocusViewer";
pub const MENU: GUID = GUID::from_u128(0x5a3c0e5b_2b9f_4e61_9c1d_3f7a8b2e4d10);

pub const STREAM_THUMBNAIL: u64 = 0x2fda6bf6_8a6f_41c2;
pub const FILE_THUMBNAIL: u64 = 0xb3219ec7_18f3_4a71;
pub const STREAM_PREVIEW: u64 = 0xdd3bec26_f34b_4f69;
pub const FILE_PREVIEW: u64 = 0x3b9cfffb_1dde_48ed;
pub const IMAGE_THUMBNAIL: u64 = 0x7e14d0a9_52c6_4b3f;
pub const TEXTURE_THUMBNAIL: u64 = 0xc58a3e17_90bd_4d26;
pub const APP_THUMBNAIL: u64 = 0x41d7b2c8_6e05_4f93;

// Windows keeps using a library it has loaded for a class, so every build needs classes of its own.
pub fn class_id(handler: u64, build: u64) -> GUID {
    GUID::from_u128((handler as u128) << 64 | build as u128)
}

pub fn handler_of(class: &GUID) -> u64 {
    (class.to_u128() >> 64) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    const HANDLERS: [u64; 7] = [STREAM_THUMBNAIL, FILE_THUMBNAIL, STREAM_PREVIEW, FILE_PREVIEW, IMAGE_THUMBNAIL, TEXTURE_THUMBNAIL, APP_THUMBNAIL];

    #[test]
    fn handler_kinds_are_distinct() {
        for (index, handler) in HANDLERS.iter().enumerate() {
            assert!(HANDLERS[index + 1..].iter().all(|other| other != handler), "{handler:x} is used twice");
            assert_ne!(*handler, handler_of(&MENU));
        }
    }

    #[test]
    fn class_ids_round_trip() {
        for handler in HANDLERS {
            for build in [0, 1, 7, 1 << 40, u64::MAX] {
                let class = class_id(handler, build);
                assert_eq!(handler_of(&class), handler);
                assert_eq!(class.to_u128() as u64, build);
            }
        }
    }

    #[test]
    fn builds_get_their_own_classes() {
        for handler in HANDLERS {
            assert_ne!(class_id(handler, 1), class_id(handler, 2));
        }
        assert_ne!(class_id(STREAM_THUMBNAIL, 5), class_id(FILE_THUMBNAIL, 5));
    }

    #[test]
    fn class_id_layout_is_stable() {
        assert_eq!(class_id(STREAM_THUMBNAIL, 0x0102_0304_0506_0708), GUID::from_u128(0x2fda6bf6_8a6f_41c2_0102_030405060708));
        assert_eq!(format!("{:?}", class_id(FILE_PREVIEW, 0)), "3B9CFFFB-1DDE-48ED-0000-000000000000");
    }
}
