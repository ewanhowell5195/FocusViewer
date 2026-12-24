mod render_kit;

use focusviewer::image::{Pixels, encode_png};
use focusviewer::picture::{Picture, Shot, meta_path};
use focusviewer::render::{Background, Canvas};
use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, Frame, RgbaImage};
use png::{BlendOp, DisposeOp};
use render_kit::{DARK, renderer};
use std::path::{Path, PathBuf};

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const CLEAR: [u8; 4] = [0; 4];

const WEBP: [u8; 188] = [
    82, 73, 70, 70, 180, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 88, 10, 0, 0, 0, 18, 0, 0, 0, 3, 0, 0, 1, 0, 0, 65, 78, 73, 77, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 65, 78, 77, 70, 40, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 1, 0, 0, 50, 0, 0, 2, 86, 80, 56, 76, 15, 0, 0, 0, 47, 3, 64, 0, 0, 7, 16, 253, 143, 254, 7, 34, 162, 255, 1, 0, 65, 78, 77, 70, 40, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 3, 0, 0, 1, 0, 0, 200, 0, 0, 0, 86, 80, 56, 76, 15, 0, 0, 0, 47, 3, 64, 0, 0, 7, 208, 255, 136, 254, 7, 34, 162, 255, 1, 0, 65, 78, 77, 70, 40, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 1, 0, 0, 5, 0, 0, 2, 86, 80, 56, 76, 15, 0, 0, 0, 47, 3, 64, 0, 16, 7, 16, 209, 255, 2, 6, 34, 162, 255, 1, 0,
];

const SOLID_WEBP: [u8; 224] = [
    82, 73, 70, 70, 216, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 88, 10, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 1, 0, 0, 65, 78, 73, 77, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 65, 78, 77, 70, 82, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 1, 0, 0, 50, 0, 0, 2, 86, 80, 56, 32, 58, 0, 0, 0, 176, 1, 0, 157, 1, 42, 4, 0, 2, 0, 0, 192, 18, 37, 160, 0, 3, 95, 20, 22, 151, 0, 0, 254, 253, 81, 16, 159,
    255, 247, 121, 191, 255, 185, 243, 255, 251, 159, 63, 226, 247, 255, 255, 173, 28, 255, 255, 87, 69, 255, 253, 93, 23, 254, 178, 176, 0, 0, 65, 78, 77, 70, 82, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 1, 0, 0, 200, 0, 0, 0, 86, 80, 56, 32, 58, 0, 0, 0, 148, 1, 0, 157, 1, 42, 4, 0, 2, 0, 0, 0, 18, 37, 160, 0, 3, 58, 14, 210, 0, 0, 254, 231, 49, 117, 227, 255, 255, 185, 124, 255,
    254, 229, 243, 255, 251, 151, 207, 253, 212, 87, 255, 255, 148, 33, 255, 254, 80, 135, 255, 249, 66, 31, 252, 172, 64, 0,
];

struct Part {
    area: [u32; 4],
    color: [u8; 4],
    delay: (u16, u16),
    dispose: DisposeOp,
    blend: BlendOp,
}

fn part(area: [u32; 4], color: [u8; 4]) -> Part {
    Part { area, color, delay: (1, 10), dispose: DisposeOp::None, blend: BlendOp::Source }
}

fn apng(size: (u32, u32), cover: Option<[u8; 4]>, parts: &[Part]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, size.0, size.1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_animated(parts.len() as u32, 0).unwrap();
    encoder.set_sep_def_img(cover.is_some()).unwrap();
    let mut writer = encoder.write_header().unwrap();
    if let Some(color) = cover {
        writer.write_image_data(&color.repeat((size.0 * size.1) as usize)).unwrap();
    }
    for part in parts {
        let [x, y, width, height] = part.area;
        writer.reset_frame_position().unwrap();
        writer.set_frame_dimension(width, height).unwrap();
        writer.set_frame_position(x, y).unwrap();
        writer.set_frame_delay(part.delay.0, part.delay.1).unwrap();
        writer.set_dispose_op(part.dispose).unwrap();
        writer.set_blend_op(part.blend).unwrap();
        writer.write_image_data(&part.color.repeat((width * height) as usize)).unwrap();
    }
    writer.finish().unwrap();
    bytes
}

fn gif(frames: &[([u8; 4], u32)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = GifEncoder::new(&mut bytes);
    encoder.set_repeat(Repeat::Infinite).unwrap();
    for (color, delay) in frames {
        encoder.encode_frame(Frame::from_parts(RgbaImage::from_pixel(3, 2, (*color).into()), 0, 0, Delay::from_numer_denom_ms(*delay, 1))).unwrap();
    }
    drop(encoder);
    bytes
}

fn strip(colors: &[[u8; 4]]) -> Vec<u8> {
    let bgra: Vec<u8> = colors.iter().flat_map(|[r, g, b, a]| [*b, *g, *r, *a].repeat(4)).collect();
    encode_png(&bgra, 2, colors.len() as u32 * 2, false).unwrap()
}

fn colors(pixels: &Pixels) -> Vec<[u8; 4]> {
    pixels.rgba.as_chunks::<4>().0.to_vec()
}

fn fresh(picture: &mut Picture) -> Vec<[u8; 4]> {
    colors(&picture.fresh.take().expect("there is no new frame"))
}

fn first(picture: &mut Picture) -> [u8; 4] {
    let shown = fresh(picture);
    assert!(shown.iter().all(|color| *color == shown[0]), "{shown:?}");
    shown[0]
}

fn waits(picture: &mut Picture, seconds: f32) {
    picture.advance(seconds - 0.005);
    assert!(picture.fresh.is_none(), "the next frame came before {seconds} s");
    picture.advance(0.0055);
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("focusviewer-pictures-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn animated_pngs_play_in_order_and_loop() {
    let whole = [0, 0, 3, 2];
    let bytes = apng((3, 2), None, &[part(whole, RED), Part { delay: (1, 4), ..part(whole, GREEN) }, Part { delay: (30, 0), ..part(whole, BLUE) }]);
    let mut picture = Picture::parse(bytes, None).unwrap();
    assert!(picture.animated());
    assert_eq!((picture.width, picture.height), (3, 2));
    for _ in 0..2 {
        assert_eq!(first(&mut picture), RED);
        waits(&mut picture, 0.1);
        assert_eq!(first(&mut picture), GREEN);
        waits(&mut picture, 0.25);
        assert_eq!(first(&mut picture), BLUE);
        waits(&mut picture, 0.3);
    }
    assert_eq!(picture.problem, None);
}

#[test]
fn a_cover_image_outside_the_animation_is_skipped() {
    let bytes = apng((2, 2), Some(BLUE), &[part([0, 0, 2, 2], RED), part([0, 0, 2, 2], GREEN)]);
    let mut picture = Picture::parse(bytes, None).unwrap();
    for color in [RED, GREEN, RED, GREEN] {
        assert_eq!(first(&mut picture), color);
        picture.advance(0.101);
    }
}

#[test]
fn partial_png_frames_are_placed_blended_and_cleared() {
    let half = [255, 0, 0, 128];
    let bytes = apng((2, 1), None, &[
        part([0, 0, 2, 1], GREEN),
        Part { dispose: DisposeOp::Previous, ..part([1, 0, 1, 1], BLUE) },
        Part { blend: BlendOp::Over, ..part([1, 0, 1, 1], half) },
        Part { dispose: DisposeOp::Background, ..part([0, 0, 1, 1], half) },
        Part { blend: BlendOp::Over, ..part([1, 0, 1, 1], CLEAR) },
    ]);
    let mut picture = Picture::parse(bytes, None).unwrap();
    let mixed = [128, 127, 0, 255];
    for expected in [[GREEN, GREEN], [GREEN, BLUE], [GREEN, mixed], [half, mixed], [CLEAR, mixed], [GREEN, GREEN]] {
        assert_eq!(fresh(&mut picture), expected);
        picture.advance(0.101);
    }
}

#[test]
fn sixteen_bit_animated_pngs_play() {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Sixteen);
    encoder.set_animated(2, 0).unwrap();
    encoder.set_frame_delay(1, 10).unwrap();
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[255, 255, 0, 0, 0, 0, 255, 255]).unwrap();
    writer.write_image_data(&[0, 0, 255, 255, 0, 0, 255, 255]).unwrap();
    writer.finish().unwrap();
    let mut picture = Picture::parse(bytes, None).unwrap();
    assert_eq!(first(&mut picture), RED);
    picture.advance(0.101);
    assert_eq!(first(&mut picture), GREEN);
}

#[test]
fn animated_gifs_play_and_frames_without_a_delay_take_a_tenth_of_a_second() {
    let mut picture = Picture::parse(gif(&[(RED, 50), (GREEN, 0)]), None).unwrap();
    assert!(picture.animated());
    for _ in 0..2 {
        assert_eq!(first(&mut picture), RED);
        waits(&mut picture, 0.05);
        assert_eq!(first(&mut picture), GREEN);
        waits(&mut picture, 0.1);
    }
}

#[test]
fn animated_webps_play_and_keep_their_transparency() {
    let mut picture = Picture::parse(WEBP.to_vec(), None).unwrap();
    assert!(picture.animated());
    assert_eq!((picture.width, picture.height), (4, 2));
    for _ in 0..2 {
        assert_eq!(first(&mut picture), RED);
        waits(&mut picture, 0.05);
        assert_eq!(first(&mut picture), GREEN);
        waits(&mut picture, 0.2);
        assert_eq!(first(&mut picture), [0, 0, 255, 128]);
        waits(&mut picture, 0.1);
    }
    assert_eq!(picture.problem, None);
}

#[test]
fn animated_webps_without_transparency_play() {
    let mut picture = Picture::parse(SOLID_WEBP.to_vec(), None).unwrap();
    for _ in 0..2 {
        for (strongest, delay) in [(0, 0.05), (1, 0.2)] {
            for color in fresh(&mut picture) {
                assert_eq!(color[3], 255);
                assert!((0..3).all(|channel| (color[channel] > 180) == (channel == strongest)), "{color:?}");
            }
            waits(&mut picture, delay);
        }
    }
}

#[test]
fn animations_with_one_frame_are_still() {
    for bytes in [apng((2, 2), None, &[part([0, 0, 2, 2], RED)]), gif(&[(RED, 50)]), strip(&[RED])] {
        let mut picture = Picture::parse(bytes, None).unwrap();
        assert!(!picture.animated());
        assert_eq!(first(&mut picture), RED);
        picture.advance(10.0);
        assert!(picture.fresh.is_none());
    }
}

#[test]
fn a_damaged_animation_stops_where_it_breaks_and_says_so() {
    let whole = [0, 0, 40, 40];
    let bytes = apng((40, 40), None, &[part(whole, RED), part(whole, GREEN), part(whole, BLUE)]);
    let at = bytes.windows(4).rposition(|name| name == b"fdAT").unwrap();
    let mut picture = Picture::parse(bytes[..at + 12].to_vec(), None).unwrap();
    assert_eq!(first(&mut picture), RED);
    picture.advance(0.101);
    assert_eq!(first(&mut picture), GREEN);
    picture.advance(0.101);
    assert!(picture.fresh.is_none() && !picture.animated());
    assert!(picture.problem.as_ref().is_some_and(|problem| problem.starts_with("The rest of the animation could not be read: ")), "{:?}", picture.problem);
}

#[test]
fn a_damaged_image_is_an_error() {
    assert!(Picture::parse(b"not an image".to_vec(), None).is_err());
    assert!(Picture::parse(WEBP[..70].to_vec(), None).is_err());
}

#[test]
fn minecraft_textures_play_their_frames() {
    let meta = br#"{ "animation": { "frametime": 2, "frames": [2, { "index": 0, "time": 6 }] } }"#;
    let mut picture = Picture::parse(strip(&[RED, GREEN, BLUE]), Some(meta)).unwrap();
    assert!(picture.animated());
    assert_eq!((picture.width, picture.height), (2, 2));
    assert_eq!(fresh(&mut picture).len(), 12);
    let (red, blue) = ([0, 0, 2, 2], [0, 4, 2, 2]);
    for _ in 0..2 {
        assert_eq!(picture.shot(), Shot { from: blue, to: red, blend: 0.0 });
        picture.advance(0.101);
        assert_eq!(picture.shot(), Shot { from: red, to: blue, blend: 0.0 });
        picture.advance(0.299);
    }
    assert!(picture.fresh.is_none());
}

#[test]
fn interpolated_minecraft_textures_blend_each_tick() {
    let meta = br#"{ "animation": { "frametime": 4, "interpolate": true } }"#;
    let mut picture = Picture::parse(strip(&[RED, GREEN]), Some(meta)).unwrap();
    let mut blends = Vec::new();
    picture.advance(0.001);
    for _ in 0..8 {
        let shot = picture.shot();
        blends.push((shot.from[1], shot.to[1], shot.blend));
        picture.advance(0.05);
    }
    assert_eq!(blends, [(0, 2, 0.0), (0, 2, 0.25), (0, 2, 0.5), (0, 2, 0.75), (2, 0, 0.0), (2, 0, 0.25), (2, 0, 0.5), (2, 0, 0.75)]);
}

#[test]
fn a_texture_that_does_not_split_into_frames_is_shown_whole() {
    for meta in [&br#"{ "animation": { "height": 3 } }"#[..], b"{ \"texture\": {} }", b"not json"] {
        let mut picture = Picture::parse(strip(&[RED, GREEN]), Some(meta)).unwrap();
        assert!(!picture.animated());
        assert_eq!((picture.width, picture.height), (2, 4));
        assert_eq!(picture.shot(), Shot { from: [0, 0, 2, 4], to: [0, 0, 2, 4], blend: 0.0 });
        assert_eq!(fresh(&mut picture).len(), 8);
    }
}

#[test]
fn opening_a_texture_reads_the_animation_beside_it() {
    let folder = Folder::new("beside");
    let path = folder.write("lava.png", strip(&[RED, GREEN]));
    assert_eq!(meta_path(&path), folder.0.join("lava.png.mcmeta"));
    assert!(!Picture::open(&path).unwrap().animated());
    folder.write("lava.png.mcmeta", r#"{ "animation": {} }"#);
    assert!(Picture::open(&path).unwrap().animated());
    assert!(Picture::open(Path::new("missing.png")).is_err());
}

fn drawn(pixels: &Pixels, shot: &Shot, place: [f32; 4], size: (u32, u32)) -> render_kit::Shot {
    let mut renderer = renderer();
    let canvas = Canvas::new(&renderer.gpu, pixels).unwrap();
    renderer.draw_picture(&canvas, shot, place, size).unwrap();
    render_kit::Shot::new(size.0, size.1, renderer.capture(None).unwrap())
}

fn sheet(width: u32, colors: &[[u8; 4]]) -> Pixels {
    Pixels { width, height: colors.len() as u32 / width, rgba: colors.concat() }
}

#[test]
fn enlarged_pictures_have_crisp_pixels_and_stay_inside_their_place() {
    let half = [200, 100, 50, 128];
    let pixels = sheet(2, &[RED, GREEN, half, CLEAR]);
    let whole = [0, 0, 2, 2];
    let shown = drawn(&pixels, &Shot { from: whole, to: whole, blend: 0.0 }, [8.0, 4.0, 32.0, 32.0], (48, 40));
    for (x, y, found) in shown.points() {
        let inside = (8..40).contains(&x) && (4..36).contains(&y);
        let expected = if inside { [[RED, GREEN], [half, CLEAR]][(y as usize - 4) / 16][(x as usize - 8) / 16] } else { CLEAR };
        assert!((0..4).all(|channel| found[channel].abs_diff(expected[channel]) <= 1), "{x},{y} is {found:?} but should be {expected:?}");
    }
}

#[test]
fn shrunk_pictures_average_every_pixel() {
    let pixels = sheet(64, &(0..64 * 64).map(|at| if (at % 64 + at / 64) % 2 == 0 { [255; 4] } else { [0, 0, 0, 255] }).collect::<Vec<_>>());
    let whole = [0, 0, 64, 64];
    let shown = drawn(&pixels, &Shot { from: whole, to: whole, blend: 0.0 }, [0.0, 0.0, 8.0, 8.0], (8, 8));
    for (x, y, [r, g, b, a]) in shown.points() {
        assert!(a == 255 && r == g && g == b && r.abs_diff(188) <= 1, "{x},{y} is {r}");
    }
}

#[test]
fn frames_do_not_bleed_into_each_other_and_blend_when_asked() {
    let pixels = sheet(1, &[RED, GREEN]);
    let (red, green) = ([0, 0, 1, 1], [0, 1, 1, 1]);
    let place = [0.0, 0.0, 16.0, 16.0];
    let one = drawn(&pixels, &Shot { from: green, to: red, blend: 0.0 }, place, (16, 16));
    assert!(one.points().all(|(_, _, color)| color == GREEN));
    let both = drawn(&pixels, &Shot { from: red, to: green, blend: 0.25 }, place, (16, 16));
    assert!(both.points().all(|(_, _, [r, g, b, a])| r.abs_diff(191) <= 1 && g.abs_diff(64) <= 1 && b == 0 && a == 255), "{:?}", both.at(8, 8));
}

#[test]
fn a_flat_background_is_exactly_the_colour_asked_for() {
    let mut renderer = renderer();
    renderer.blank((64, 48)).unwrap();
    for color in [[25, 25, 25], [255, 255, 255], [32, 96, 201], [0, 0, 0]] {
        let shown = render_kit::Shot::new(64, 48, renderer.capture(Some(&Background::flat(color))).unwrap());
        assert!(shown.points().all(|(_, _, found)| found == [color[0], color[1], color[2], 255]), "{color:?} is {:?}", shown.at(3, 3));
    }
}

#[test]
fn a_replaced_frame_is_what_gets_drawn() {
    let mut renderer = renderer();
    let canvas = Canvas::new(&renderer.gpu, &sheet(1, &[RED])).unwrap();
    canvas.replace(&renderer.gpu, &sheet(1, &[CLEAR]));
    let whole = [0, 0, 1, 1];
    renderer.draw_picture(&canvas, &Shot { from: whole, to: whole, blend: 0.0 }, [0.0, 0.0, 8.0, 8.0], (8, 8)).unwrap();
    let through = renderer.capture(Some(&DARK)).unwrap();
    renderer.blank((8, 8)).unwrap();
    assert_eq!(through, renderer.capture(Some(&DARK)).unwrap(), "the background does not show through a clear picture");
}
