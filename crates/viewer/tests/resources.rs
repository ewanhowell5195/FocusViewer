use viewer::system::wide;
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{FindResourceW, LOAD_LIBRARY_AS_DATAFILE, LOAD_LIBRARY_AS_IMAGE_RESOURCE, LoadLibraryExW, LoadResource, LockResource, SizeofResource};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconFromResourceEx, DestroyIcon, LR_DEFAULTCOLOR, RT_GROUP_ICON, RT_ICON, RT_MANIFEST};
use windows::core::PCWSTR;

const SIZES: [u32; 6] = [16, 24, 32, 48, 64, 256];

struct Program(HMODULE);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = unsafe { FreeLibrary(self.0) };
    }
}

fn program() -> Program {
    let path = wide(env!("CARGO_BIN_EXE_focusviewer"));
    Program(unsafe { LoadLibraryExW(PCWSTR(path.as_ptr()), None, LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE) }.unwrap())
}

impl Program {
    fn resource(&self, kind: PCWSTR, id: u16) -> Option<Vec<u8>> {
        let found = unsafe { FindResourceW(Some(self.0), PCWSTR(id as usize as *const u16), kind) };
        if found.0.is_null() {
            return None;
        }
        let size = unsafe { SizeofResource(Some(self.0), found) };
        let data = unsafe { LoadResource(Some(self.0), found) }.ok()?;
        let start = unsafe { LockResource(data) } as *const u8;
        Some(unsafe { std::slice::from_raw_parts(start, size as usize) }.to_vec())
    }
}

fn word(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn number(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

#[test]
fn the_icon_group_lists_every_size() {
    let program = program();
    let group = program.resource(RT_GROUP_ICON, 1).expect("the program has no icon group");
    assert_eq!([word(&group, 0), word(&group, 2), word(&group, 4)], [0, 1, SIZES.len() as u16]);
    assert_eq!(group.len(), 6 + 14 * SIZES.len());
    for (index, size) in SIZES.into_iter().enumerate() {
        let entry = &group[6 + index * 14..6 + (index + 1) * 14];
        let id = word(entry, 12);
        assert_eq!(id, index as u16 + 1);
        assert_eq!([entry[0], entry[1]], [size as u8, size as u8]);
        assert_eq!([word(entry, 4), word(entry, 6)], [1, 32]);
        let image = program.resource(RT_ICON, id).expect("an icon in the group is missing");
        assert_eq!(number(entry, 8) as usize, image.len());
    }
    assert!(program.resource(RT_ICON, SIZES.len() as u16 + 1).is_none());
}

#[test]
fn every_icon_loads_and_shows_a_cube_on_a_clear_background() {
    let program = program();
    for (index, size) in SIZES.into_iter().enumerate() {
        let image = program.resource(RT_ICON, index as u16 + 1).unwrap();
        let icon = unsafe { CreateIconFromResourceEx(&image, true, 0x0003_0000, size as i32, size as i32, LR_DEFAULTCOLOR) }.unwrap_or_else(|error| panic!("the {size} icon does not load: {error}"));
        unsafe { DestroyIcon(icon) }.unwrap();
        if size == 256 {
            assert_eq!(&image[..8], b"\x89PNG\r\n\x1a\n");
            continue;
        }
        assert_eq!([number(&image, 0), number(&image, 4), number(&image, 8)], [40, size, size * 2]);
        assert_eq!([word(&image, 12), word(&image, 14)], [1, 32]);
        let mask = size.div_ceil(32) * 4 * size;
        assert_eq!(image.len() as u32, 40 + size * size * 4 + mask);
        let alpha = |x: u32, y: u32| image[40 + (((size - 1 - y) * size + x) * 4 + 3) as usize];
        assert_eq!(alpha(0, 0), 0, "{size}");
        assert_eq!(alpha(size - 1, size - 1), 0, "{size}");
        assert_eq!(alpha(size / 2, size / 2), 255, "{size}");
    }
}

#[test]
fn the_manifest_asks_for_modern_controls_and_dpi_awareness() {
    let program = program();
    let manifest = String::from_utf8(program.resource(RT_MANIFEST, 1).expect("the program has no manifest")).unwrap();
    assert!(manifest.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>"));
    for expected in [
        "name=\"Microsoft.Windows.Common-Controls\" version=\"6.0.0.0\"",
        "publicKeyToken=\"6595b64144ccf1df\"",
        "<supportedOS Id=\"{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}\"/>",
        ">PerMonitorV2</dpiAwareness>",
        ">true</longPathAware>",
    ] {
        assert!(manifest.contains(expected), "{expected}");
    }
    assert_eq!(manifest.matches("<assembly ").count(), 1);
    assert!(manifest.trim_end().ends_with("</assembly>"));
}
