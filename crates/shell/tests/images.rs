mod common;

use common::*;
use focusviewer::image::{IMAGES, decode, encode_png, fit};
use std::time::Duration;
use std::path::PathBuf;
use viewer::handlers::{APP_THUMBNAIL, IMAGE_THUMBNAIL, TEXTURE_THUMBNAIL};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::PropertiesSystem::IInitializeWithStream;
use windows::Win32::UI::Shell::WTSAT_ARGB;
use windows::core::{GUID, IUnknown, Interface};

const LIMIT: Duration = Duration::from_secs(20);
const WINDOWS_IMAGES: GUID = GUID::from_u128(0xc7657c4a_9f68_40fa_a4df_96bc08eb3551);

const RED: [u8; 4] = [0, 0, 255, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const GLASS: [u8; 4] = [200, 100, 50, 128];
const CLEAR: [u8; 4] = [0, 0, 0, 0];

fn draw(bytes: Vec<u8>, size: u32) -> anyhow::Result<Picture> {
    within(LIMIT, "an image thumbnail", move || picture(&with_stream(IMAGE_THUMBNAIL, &memory_stream(&bytes))?, size))
}

fn draw_texture(path: PathBuf, size: u32) -> anyhow::Result<Picture> {
    within(LIMIT, "a texture thumbnail", move || picture(&with_file(TEXTURE_THUMBNAIL, &path)?, size))
}

fn texture(name: &str, bytes: &[u8], meta: Option<&str>) -> PathBuf {
    let path = scratch(name);
    std::fs::write(&path, bytes).unwrap();
    if let Some(meta) = meta {
        std::fs::write(scratch(&format!("{name}.mcmeta")), meta).unwrap();
    }
    path
}

fn png(width: u32, height: u32, color: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let bgra: Vec<u8> = (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).flat_map(|(x, y)| color(x, y)).collect();
    encode_png(&bgra, width, height, false).unwrap()
}

fn tga(width: u16, height: u16, color: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let mut bytes = vec![0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    bytes.extend(width.to_le_bytes());
    bytes.extend(height.to_le_bytes());
    bytes.extend([32, 0x28]);
    bytes.extend((0..height as u32).flat_map(|y| (0..width as u32).map(move |x| (x, y))).flat_map(|(x, y)| color(x, y)));
    bytes
}

fn quarters(x: u32, y: u32) -> [u8; 4] {
    match (x % 2, y % 2) {
        (0, 0) => RED,
        (1, 0) => GREEN,
        (0, _) => GLASS,
        _ => CLEAR,
    }
}

#[test]
fn small_images_fill_the_thumbnail_with_crisp_pixels() {
    for bytes in [png(4, 2, quarters), tga(4, 2, quarters)] {
        let shown = draw(bytes, 96).unwrap();
        assert_eq!((shown.width, shown.height, shown.alpha), (96, 48, WTSAT_ARGB));
        for y in 0..48 {
            for x in 0..96 {
                assert_eq!(shown.at(x, y), quarters(x / 24, y / 24), "{x},{y}");
            }
        }
    }
}

#[test]
fn every_image_format_is_scaled_up() {
    for name in ["checker.png", "c.gif", "c.bmp", "c.tga", "c.webp"] {
        assert!(IMAGES.iter().any(|extension| name.ends_with(extension)));
        let bytes = read_model(name);
        let mut expected = fit(&decode(&bytes).unwrap(), 256);
        expected.rgba.as_chunks_mut::<4>().0.iter_mut().for_each(|pixel| pixel.swap(0, 2));
        let shown = draw(bytes, 256).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!((shown.width, shown.height), (expected.width, expected.height), "{name}");
        assert_eq!(shown.width.max(shown.height), 256, "{name}");
        assert!(shown.pixels.iter().zip(&expected.rgba).all(|(shown, expected)| shown.abs_diff(*expected) <= 1), "{name}");
    }
}

#[test]
fn images_that_already_fill_the_thumbnail_are_left_to_windows() {
    for (width, height) in [(96, 40), (97, 97), (640, 360), (50, 300), (1001, 999)] {
        let bytes = png(width, height, |x, y| [(x * 7) as u8, (y * 5) as u8, (x ^ y) as u8, 255 - (x / 8) as u8]);
        let copy = bytes.clone();
        let theirs = within(LIMIT, "the thumbnail from Windows", move || {
            let provider: IUnknown = unsafe { CoCreateInstance(&WINDOWS_IMAGES, None, CLSCTX_INPROC_SERVER) }.unwrap();
            unsafe { provider.cast::<IInitializeWithStream>().unwrap().Initialize(&memory_stream(&copy), 0) }.unwrap();
            picture(&provider, 96).unwrap()
        });
        let ours = draw(bytes, 96).unwrap();
        assert_eq!((ours.width, ours.height, ours.alpha), (theirs.width, theirs.height, theirs.alpha), "{width} x {height}");
        assert!(ours.pixels == theirs.pixels, "{width} x {height} was redrawn");
    }
}

#[test]
fn large_targa_images_are_scaled_down() {
    let shown = draw(tga(400, 200, |x, _| if x < 200 { RED } else { GREEN }), 100).unwrap();
    assert_eq!((shown.width, shown.height), (100, 50));
    assert_eq!((shown.at(49, 25), shown.at(50, 25)), (RED, GREEN));
}

#[test]
fn image_sizes_are_kept_in_range() {
    let bytes = png(2, 2, quarters);
    for (asked, made) in [(0, 16), (16, 16), (33, 33), (100_000, 2560)] {
        let shown = draw(bytes.clone(), asked).unwrap();
        assert_eq!((shown.width, shown.height), (made, made), "asked for {asked}");
    }
}

#[test]
fn animated_textures_show_their_first_frame() {
    let strip = |width: u32, height: u32| png(width, height, move |_, y| if y < width { RED } else if y < width * 2 { GREEN } else { GLASS });
    for (name, width, height, meta, color) in [
        ("strip.png", 4, 16, r#"{ "animation": { "frametime": 2 } }"#, RED),
        ("ordered.png", 4, 16, r#"{ "animation": { "frames": [1, 0] } }"#, GREEN),
        ("large.png", 200, 600, r#"{ "animation": {} }"#, RED),
    ] {
        let shown = draw_texture(texture(name, &strip(width, height), Some(meta)), 96).unwrap();
        assert_eq!((shown.width, shown.height, shown.alpha), (96, 96, WTSAT_ARGB), "{name}");
        assert!(shown.pixels.as_chunks::<4>().0.iter().all(|pixel| *pixel == color), "{name}");
    }
}

#[test]
fn textures_that_are_not_strips_are_drawn_whole() {
    let strip = png(4, 16, |x, y| quarters(x, y / 3));
    let photo = png(200, 150, |x, y| [x as u8, y as u8, 90, 255]);
    for (name, bytes, meta) in [
        ("plain.png", &strip, None),
        ("clamped.png", &strip, Some(r#"{ "texture": { "clamp": true } }"#)),
        ("uneven.png", &strip, Some(r#"{ "animation": { "height": 5 } }"#)),
        ("garbled.png", &strip, Some("{")),
        ("photo.png", &photo, None),
    ] {
        let (shown, whole) = (draw_texture(texture(name, bytes, meta), 96).unwrap(), draw(bytes.clone(), 96).unwrap());
        assert_eq!((shown.width, shown.height, shown.alpha), (whole.width, whole.height, whole.alpha), "{name}");
        assert!(shown.pixels == whole.pixels, "{name}");
    }
}

#[test]
fn textures_that_cannot_be_read_fail() {
    assert!(draw_texture(scratch("no such texture.png"), 96).is_err());
    assert!(draw_texture(texture("broken.png", b"not an image", Some(r#"{ "animation": {} }"#)), 96).is_err());
}

#[test]
fn broken_images_fail() {
    let whole = png(8, 8, quarters);
    for (why, bytes) in [("empty", Vec::new()), ("text", b"this is not an image at all".to_vec()), ("a model", read_model("still.glb")), ("a png header", whole[..20].to_vec())] {
        assert!(draw(bytes, 96).is_err(), "{why}: a thumbnail came back");
    }
}

fn draw_for_app(path: PathBuf, size: u32) -> anyhow::Result<Picture> {
    within(LIMIT, "a thumbnail for an app", move || picture(&with_file(APP_THUMBNAIL, &path)?, size))
}

#[test]
fn types_that_are_not_ticked_are_drawn_by_windows() {
    let drawn = draw_for_app(texture("passed on.tif", &png(40, 20, quarters), None), 96).unwrap();
    assert_eq!((drawn.width, drawn.height), (40, 20), "FocusViewer drew a type that is not ticked");
    let font = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("Fonts").join("arial.ttf");
    let drawn = draw_for_app(font, 96).unwrap();
    assert!(drawn.width.max(drawn.height) > 16, "the font came out {} by {}", drawn.width, drawn.height);
}

#[test]
fn types_that_nothing_draws_fail() {
    assert!(draw_for_app(texture("nothing.focusviewer-unknown", b"nothing", None), 96).is_err());
}
