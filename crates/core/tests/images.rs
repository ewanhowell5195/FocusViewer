mod common;

use focusviewer::disk::Input;
use focusviewer::image::{Budget, Coverage, Feed, Pixels, Source, decode, decode_from, decode_within, encode_png, fit, produce};

fn pixel(pixels: &Pixels, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * pixels.width + x) * 4) as usize;
    pixels.rgba[at..at + 4].try_into().unwrap()
}

fn error(bytes: &[u8]) -> String {
    match std::panic::catch_unwind(|| decode(bytes)) {
        Ok(Ok(pixels)) => panic!("decoded a {} x {} image that should have failed", pixels.width, pixels.height),
        Ok(Err(error)) => format!("{error:#}"),
        Err(_) => panic!("decoding panicked"),
    }
}

struct Dds {
    width: u32,
    height: u32,
    four: [u8; 4],
    flags: u32,
    bits: u32,
    masks: [u32; 4],
    dx10: Option<u32>,
}

impl Dds {
    fn compressed(width: u32, height: u32, four: &[u8; 4]) -> Self {
        Self { width, height, four: *four, flags: 4, bits: 0, masks: [0; 4], dx10: None }
    }

    fn masked(width: u32, height: u32, bits: u32, masks: [u32; 4]) -> Self {
        Self { width, height, four: [0; 4], flags: if masks[3] != 0 { 0x41 } else { 0x40 }, bits, masks, dx10: None }
    }

    fn modern(width: u32, height: u32, code: u32) -> Self {
        Self { dx10: Some(code), ..Self::compressed(width, height, b"DX10") }
    }

    fn file(&self, body: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; 128];
        let mut put = |at: usize, value: u32| out[at..at + 4].copy_from_slice(&value.to_le_bytes());
        put(0, u32::from_le_bytes(*b"DDS "));
        put(4, 124);
        put(8, 0x1007);
        put(12, self.height);
        put(16, self.width);
        put(76, 32);
        put(80, self.flags);
        put(84, u32::from_le_bytes(self.four));
        put(88, self.bits);
        for (i, mask) in self.masks.iter().enumerate() {
            put(92 + i * 4, *mask);
        }
        put(108, 0x1000);
        if let Some(code) = self.dx10 {
            let mut header = [0u8; 20];
            header[..4].copy_from_slice(&code.to_le_bytes());
            header[4..8].copy_from_slice(&3u32.to_le_bytes());
            header[12..16].copy_from_slice(&1u32.to_le_bytes());
            out.extend(header);
        }
        out.extend(body);
        out
    }
}

fn bc1(first: u16, second: u16, indices: u32) -> [u8; 8] {
    let mut block = [0u8; 8];
    block[..2].copy_from_slice(&first.to_le_bytes());
    block[2..4].copy_from_slice(&second.to_le_bytes());
    block[4..].copy_from_slice(&indices.to_le_bytes());
    block
}

fn single(first: u8, second: u8, indices: u64) -> [u8; 8] {
    let mut block = [0u8; 8];
    block[0] = first;
    block[1] = second;
    block[2..].copy_from_slice(&indices.to_le_bytes()[..6]);
    block
}

const RED: u16 = 0xf800;
const BLUE: u16 = 0x001f;

#[test]
fn dds_bc1_reads_both_colour_modes() {
    let picture = decode(&Dds::compressed(4, 4, b"DXT1").file(&bc1(RED, BLUE, 0b0100))).unwrap();
    assert_eq!((picture.width, picture.height), (4, 4));
    assert_eq!(pixel(&picture, 0, 0), [255, 0, 0, 255]);
    assert_eq!(pixel(&picture, 1, 0), [0, 0, 255, 255]);
    assert_eq!(pixel(&picture, 3, 3), [255, 0, 0, 255]);
    let punched = decode(&Dds::compressed(4, 4, b"DXT1").file(&bc1(0, 0xffff, 0b11))).unwrap();
    assert_eq!(pixel(&punched, 0, 0)[3], 0);
    assert_eq!(pixel(&punched, 1, 0), [0, 0, 0, 255]);
}

#[test]
fn dds_blocks_clip_at_sizes_that_are_not_multiples_of_four() {
    let blocks = [bc1(RED, RED, 0), bc1(BLUE, BLUE, 0)].concat();
    let picture = decode(&Dds::compressed(5, 3, b"DXT1").file(&blocks)).unwrap();
    assert_eq!((picture.width, picture.height, picture.rgba.len()), (5, 3, 5 * 3 * 4));
    assert_eq!(pixel(&picture, 3, 2), [255, 0, 0, 255]);
    assert_eq!(pixel(&picture, 4, 0), [0, 0, 255, 255]);
    assert_eq!(pixel(&picture, 4, 2), [0, 0, 255, 255]);
}

#[test]
fn dds_bc2_and_bc3_carry_alpha() {
    let mut explicit = [0xffu8; 8];
    explicit[0] = 0xf0;
    let picture = decode(&Dds::compressed(4, 4, b"DXT3").file(&[explicit, bc1(RED, BLUE, 0)].concat())).unwrap();
    assert_eq!(pixel(&picture, 0, 0), [255, 0, 0, 0]);
    assert_eq!(pixel(&picture, 1, 0), [255, 0, 0, 255]);
    let picture = decode(&Dds::compressed(4, 4, b"DXT5").file(&[single(255, 0, 0b001), bc1(BLUE, RED, 0)].concat())).unwrap();
    assert_eq!(pixel(&picture, 0, 0), [0, 0, 255, 0]);
    assert_eq!(pixel(&picture, 1, 0), [0, 0, 255, 255]);
    for code in [76, 77, 78] {
        let modern = decode(&Dds::modern(4, 4, code).file(&[single(255, 0, 0b001), bc1(BLUE, RED, 0)].concat())).unwrap();
        assert_eq!(modern.rgba, picture.rgba, "DXGI format {code}");
    }
}

#[test]
fn dds_bc4_is_grey_and_bc5_rebuilds_the_normal() {
    for four in [b"ATI1", b"BC4U"] {
        let picture = decode(&Dds::compressed(4, 4, four).file(&single(200, 200, 0))).unwrap();
        assert_eq!(pixel(&picture, 2, 2), [200, 200, 200, 255]);
    }
    let flat = [single(128, 128, 0), single(128, 128, 0)].concat();
    let picture = decode(&Dds::compressed(4, 4, b"ATI2").file(&flat)).unwrap();
    let [x, y, z, a] = pixel(&picture, 1, 1);
    assert_eq!([x, y, a], [128, 128, 255]);
    assert!(z >= 254, "a flat normal should point straight out, got {z}");
    let tilted = [single(255, 255, 0), single(128, 128, 0)].concat();
    assert_eq!(pixel(&decode(&Dds::compressed(4, 4, b"BC5U").file(&tilted)).unwrap(), 0, 0), [255, 128, 127, 255]);
    assert_eq!(decode(&Dds::modern(4, 4, 83).file(&tilted)).unwrap().rgba, decode(&Dds::compressed(4, 4, b"ATI2").file(&tilted)).unwrap().rgba);
}

#[test]
fn dds_uncompressed_masks_are_unpacked() {
    let argb = Dds::masked(2, 1, 32, [0xff_0000, 0xff00, 0xff, 0xff00_0000]);
    let picture = decode(&argb.file(&[10, 20, 30, 40, 1, 2, 3, 4])).unwrap();
    assert_eq!(pixel(&picture, 0, 0), [30, 20, 10, 40]);
    assert_eq!(pixel(&picture, 1, 0), [3, 2, 1, 4]);
    let rgb = Dds::masked(1, 1, 24, [0xff_0000, 0xff00, 0xff, 0]);
    assert_eq!(decode(&rgb.file(&[10, 20, 30])).unwrap().rgba, [30, 20, 10, 255]);
    let wide = Dds::masked(2, 1, 16, [0xf800, 0x07e0, 0x001f, 0]);
    assert_eq!(decode(&wide.file(&[0x00, 0xf8, 0xe0, 0x07])).unwrap().rgba, [255, 0, 0, 255, 0, 255, 0, 255]);
    let grey = Dds::masked(2, 1, 8, [0xff, 0, 0, 0]);
    assert_eq!(decode(&grey.file(&[7, 250])).unwrap().rgba, [7, 7, 7, 255, 250, 250, 250, 255]);
    let unflagged = Dds { flags: 0x40, ..Dds::masked(1, 1, 32, [0xff_0000, 0xff00, 0xff, 0xff00_0000]) };
    assert_eq!(decode(&unflagged.file(&[10, 20, 30, 40])).unwrap().rgba, [30, 20, 10, 255]);
}

#[test]
fn dds_dx10_plain_formats() {
    assert_eq!(decode(&Dds::modern(1, 1, 28).file(&[1, 2, 3, 4])).unwrap().rgba, [1, 2, 3, 4]);
    assert_eq!(decode(&Dds::modern(1, 1, 29).file(&[1, 2, 3, 4])).unwrap().rgba, [1, 2, 3, 4]);
    assert_eq!(decode(&Dds::modern(1, 1, 87).file(&[1, 2, 3, 4])).unwrap().rgba, [3, 2, 1, 4]);
    assert_eq!(decode(&Dds::modern(1, 1, 88).file(&[1, 2, 3, 4])).unwrap().rgba, [3, 2, 1, 255]);
    assert_eq!(decode(&Dds::modern(4, 4, 71).file(&bc1(RED, BLUE, 0))).unwrap().rgba, decode(&Dds::compressed(4, 4, b"DXT1").file(&bc1(RED, BLUE, 0))).unwrap().rgba);
}

#[test]
fn dds_problems_are_errors() {
    assert!(error(&Dds::compressed(8, 8, b"DXT1").file(&bc1(RED, RED, 0))).contains("cut short"));
    assert!(error(&Dds::masked(2, 2, 32, [0xff, 0xff00, 0xff_0000, 0]).file(&[0; 8])).contains("cut short"));
    assert!(error(&Dds::compressed(4, 4, b"ZZZZ").file(&[0; 16])).contains("not supported"));
    assert!(error(&Dds::modern(4, 4, 2).file(&[0; 64])).contains("not supported"));
    assert!(error(&Dds::masked(1, 1, 12, [0xf00, 0xf0, 0xf, 0]).file(&[0; 4])).contains("not supported"));
    assert!(error(&Dds::compressed(0, 4, b"DXT1").file(&[0; 8])).contains("too large"));
    assert!(error(&Dds::compressed(20000, 4, b"DXT1").file(&[0; 8])).contains("too large"));
    assert!(error(b"DDS \x7c\0\0\0").contains("cut short"));
}

const CREAM: [u8; 4] = [230, 230, 217, 255];
const NAVY: [u8; 4] = [26, 64, 179, 255];
const SCARLET: [u8; 4] = [255, 26, 26, 255];

fn fixture(name: &str) -> Pixels {
    decode(&std::fs::read(common::models().join(name)).unwrap()).unwrap_or_else(|error| panic!("{name}: {error:#}"))
}

fn corners(picture: &Pixels) -> [[u8; 4]; 3] {
    [pixel(picture, 0, 0), pixel(picture, picture.width - 1, 0), pixel(picture, 0, picture.height - 1)]
}

fn roughly(found: [[u8; 4]; 3], expected: [[u8; 4]; 3], within: u8) -> bool {
    found.iter().flatten().zip(expected.iter().flatten()).all(|(a, b)| a.abs_diff(*b) <= within)
}

#[test]
fn lossless_fixtures_decode_exactly() {
    for name in ["checker.png", "c.bmp", "c.dds", "c.gif", "c.tga", "c.tiff", "c.webp"] {
        let picture = fixture(name);
        assert_eq!((picture.width, picture.height), (64, 64), "{name}");
        assert_eq!(corners(&picture), [CREAM, NAVY, SCARLET], "{name}");
        let mut seen: Vec<&[u8]> = picture.rgba.chunks(4).collect();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 3, "{name}");
    }
}

#[test]
fn lossy_fixtures_decode_closely() {
    let jpeg = fixture("c.jpg");
    assert_eq!((jpeg.width, jpeg.height), (64, 64));
    assert!(roughly(corners(&jpeg), [CREAM, NAVY, SCARLET], 24), "{:?}", corners(&jpeg));
    for name in ["bc1.dds", "bc3.dds"] {
        let picture = fixture(name);
        assert_eq!((picture.width, picture.height), (64, 64), "{name}");
        assert!(roughly(corners(&picture), [CREAM, NAVY, SCARLET], 6), "{name}: {:?}", corners(&picture));
    }
    let normals = fixture("bc5.dds");
    assert_eq!(corners(&normals).map(|[r, g, _, a]| [r, g, a]), [[230, 230, 255], [26, 64, 255], [255, 26, 255]]);
}

fn psd(channels: u16, mode: u16, width: u32, height: u32, packed: u16, data: &[u8]) -> Vec<u8> {
    let mut out = b"8BPS".to_vec();
    out.extend(1u16.to_be_bytes());
    out.extend([0; 6]);
    out.extend(channels.to_be_bytes());
    out.extend(height.to_be_bytes());
    out.extend(width.to_be_bytes());
    out.extend(8u16.to_be_bytes());
    out.extend(mode.to_be_bytes());
    out.extend([0; 12]);
    out.extend(packed.to_be_bytes());
    out.extend(data);
    out
}

#[test]
fn psd_raw_and_packed_planes() {
    let raw = psd(4, 3, 2, 1, 0, &[10, 11, 20, 21, 30, 31, 40, 41]);
    assert_eq!(decode(&raw).unwrap().rgba, [10, 20, 30, 40, 11, 21, 31, 41]);
    let grey = psd(1, 1, 2, 1, 0, &[5, 6]);
    assert_eq!(decode(&grey).unwrap().rgba, [5, 5, 5, 255, 6, 6, 6, 255]);
    let mut counts = Vec::new();
    let mut body = Vec::new();
    for row in [vec![0xfe, 9], vec![0x02, 1, 2, 3], vec![0xfe, 7]] {
        counts.extend((row.len() as u16).to_be_bytes());
        body.extend(row);
    }
    let picture = decode(&psd(3, 3, 3, 1, 1, &[counts, body].concat())).unwrap();
    assert_eq!(picture.rgba, [9, 1, 7, 255, 9, 2, 7, 255, 9, 3, 7, 255]);
}

#[test]
fn psd_problems_are_errors() {
    assert!(error(&psd(3, 4, 1, 1, 0, &[0; 3])).contains("not supported"));
    assert!(error(&psd(3, 3, 1, 1, 2, &[0; 3])).contains("not supported"));
    assert!(error(&psd(3, 3, 4, 4, 0, &[0; 3])).contains("cut short"));
    assert!(error(b"8BPS\0\x01").contains("cut short"));
}

fn encode(width: u32, height: u32, color: png::ColorType, depth: png::BitDepth, data: &[u8], palette: Option<(&[u8], &[u8])>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(color);
    encoder.set_depth(depth);
    if let Some((colors, clear)) = palette {
        encoder.set_palette(colors.to_vec());
        encoder.set_trns(clear.to_vec());
    }
    encoder.write_header().unwrap().write_image_data(data).unwrap();
    out
}

#[test]
fn png_colour_types_expand_to_rgba() {
    use png::{BitDepth, ColorType};
    assert_eq!(decode(&encode(2, 1, ColorType::Grayscale, BitDepth::Eight, &[3, 200], None)).unwrap().rgba, [3, 3, 3, 255, 200, 200, 200, 255]);
    assert_eq!(decode(&encode(1, 1, ColorType::GrayscaleAlpha, BitDepth::Eight, &[9, 99], None)).unwrap().rgba, [9, 9, 9, 99]);
    assert_eq!(decode(&encode(1, 1, ColorType::Rgb, BitDepth::Eight, &[1, 2, 3], None)).unwrap().rgba, [1, 2, 3, 255]);
    assert_eq!(decode(&encode(1, 1, ColorType::Rgba, BitDepth::Eight, &[1, 2, 3, 4], None)).unwrap().rgba, [1, 2, 3, 4]);
    assert_eq!(decode(&encode(1, 1, ColorType::Rgba, BitDepth::Sixteen, &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0], None)).unwrap().rgba, [0x12, 0x56, 0x9a, 0xde]);
    let indexed = encode(2, 1, ColorType::Indexed, BitDepth::Eight, &[1, 0], Some((&[10, 20, 30, 40, 50, 60], &[0, 255])));
    assert_eq!(decode(&indexed).unwrap().rgba, [40, 50, 60, 255, 10, 20, 30, 0]);
    let checker = decode(&std::fs::read(common::models().join("checker.png")).unwrap()).unwrap();
    assert_eq!(checker.rgba.len(), (checker.width * checker.height * 4) as usize);
}

#[test]
fn images_shrink_the_same_while_they_are_read() {
    use png::{BitDepth, ColorType};
    let noise = |count: usize| (0..count).map(|at| (at * at * 31 + at * 7) as u8).collect::<Vec<u8>>();
    let mut files: Vec<(String, Vec<u8>)> = [(ColorType::Grayscale, 1), (ColorType::GrayscaleAlpha, 2), (ColorType::Rgb, 3), (ColorType::Rgba, 4)].into_iter().map(|(kind, channels)| (format!("{kind:?}"), encode(37, 23, kind, BitDepth::Eight, &noise(37 * 23 * channels), None))).collect();
    files.extend(["checker.png", "c.jpg", "c.webp", "c.bmp"].map(|name| (name.to_string(), std::fs::read(common::models().join(name)).unwrap())));
    for (name, bytes) in &files {
        let whole = decode(bytes).unwrap();
        for limit in [1, 2, 5, 8] {
            let (small, coverage) = decode_within(bytes, Some(limit), &Budget::default().share()).unwrap();
            let expected = whole.shrunk(limit);
            let expected = expected.as_ref().unwrap_or(&whole);
            assert_eq!((small.width, small.height), (expected.width, expected.height), "{name} to {limit}");
            assert_eq!(small.rgba, expected.rgba, "{name} to {limit}");
            assert_eq!(coverage.unwrap_or_else(|| small.coverage()), whole.coverage(), "{name} to {limit}");
            let within = Input::Memory([&[7; 9][..], bytes, &[7; 5]].concat());
            assert_eq!(decode_from(within.window(9, bytes.len()).unwrap(), Some(limit), &Budget::default().share()).unwrap().0.rgba, expected.rgba, "{name} to {limit}");
        }
    }
    let square = Pixels { width: 4, height: 2, rgba: [[0; 4], [200, 100, 50, 200], [8; 4], [8; 4], [40; 4], [40; 4], [16; 4], [16; 4]].concat() };
    assert_eq!(square.shrunk(2).unwrap().rgba, [[70, 45, 32, 70], [12; 4]].concat());
}

#[test]
fn coverage_tells_holes_from_soft_edges() {
    let coverage = |alphas: &[u8]| Pixels { width: alphas.len() as u32, height: 1, rgba: alphas.iter().flat_map(|alpha| [0, 0, 0, *alpha]).collect() }.coverage();
    assert_eq!(coverage(&[255; 32]), Coverage::Full);
    assert_eq!(coverage(&[[255; 16], [0; 16]].concat()), Coverage::Cutout);
    assert_eq!(coverage(&[&[255u8; 24][..], &[0; 7], &[128]].concat()), Coverage::SoftCutout);
    assert_eq!(coverage(&[&[255u8; 24][..], &[128; 8]].concat()), Coverage::Partial);
}

#[test]
fn png_problems_are_errors() {
    let whole = encode(2, 2, png::ColorType::Rgb, png::BitDepth::Eight, &[0; 12], None);
    let _ = error(&whole[..whole.len() / 2]);
    let _ = error(&whole[..12]);
    let mut huge = whole.clone();
    huge[16..20].copy_from_slice(&20000u32.to_be_bytes());
    assert!(error(&huge).contains("too large"));
}

#[test]
fn unknown_and_broken_images_are_errors() {
    assert!(error(&[]).contains("not known"));
    assert!(error(b"hello there, this is plainly not a picture of anything").contains("not known"));
    let _ = error(&[0xff, 0xd8, 0xff, 0xe0, 0, 0x10]);
    let _ = error(b"RIFF\0\0\0\0WEBPVP8 ");
    let _ = error(b"BM\0\0\0\0");
    let _ = error(b"GIF89a\x01");
    let _ = error(b"II*\0\x08\0\0\0");
    let _ = error(b"MM\0*\0\0\0\x08");
    let _ = error(b"\xabKTX 20\xbb\r\n\x1a\n");
    let _ = error(b"sB\0\0");
}

#[test]
fn encoded_png_round_trips() {
    let bgra = [10, 20, 30, 255, 40, 50, 60, 128, 0, 0, 0, 0];
    let plain = decode(&encode_png(&bgra, 3, 1, false).unwrap()).unwrap();
    assert_eq!(plain.rgba, [30, 20, 10, 255, 60, 50, 40, 128, 0, 0, 0, 0]);
    let straight = decode(&encode_png(&bgra, 3, 1, true).unwrap()).unwrap();
    assert_eq!(straight.rgba, [30, 20, 10, 255, 120, 100, 80, 128, 0, 0, 0, 0]);
}

#[test]
fn produced_sources() {
    let red = common::png(2, 2, &[255, 0, 0, 255].repeat(4));
    let half = common::png(1, 1, &[0, 0, 0, 100]);
    let sources = vec![
        Source::Bytes(red.clone()),
        Source::Bytes(half),
        Source::Missing("gone.png".into()),
        Source::Mix([Feed::From { image: 0, channel: 0, invert: true }, Feed::Value(7), Feed::From { image: 0, channel: 0, invert: false }, Feed::Opacity(1)]),
        Source::Mix([Feed::Opacity(0), Feed::Value(1), Feed::Value(2), Feed::Value(3)]),
        Source::Bump(0),
        Source::Bytes(common::png(3, 1, &[100, 100, 100, 255, 200, 200, 200, 255, 150, 150, 150, 255])),
        Source::Bump(6),
        Source::Mix([Feed::From { image: 2, channel: 0, invert: false }, Feed::Value(0), Feed::Value(0), Feed::Value(0)]),
    ];
    assert_eq!(produce(&sources, 0).unwrap().rgba, decode(&red).unwrap().rgba);
    assert!(format!("{:#}", produce(&sources, 2).err().unwrap()).contains("gone.png"));
    let mixed = produce(&sources, 3).unwrap();
    assert_eq!((mixed.width, mixed.height), (2, 2));
    assert_eq!(pixel(&mixed, 1, 1), [0, 7, 255, 100]);
    assert_eq!(pixel(&produce(&sources, 4).unwrap(), 0, 0), [255, 1, 2, 3]);
    assert_eq!(produce(&sources, 5).unwrap().rgba, decode(&red).unwrap().rgba);
    let bumped = produce(&sources, 7).unwrap();
    assert_eq!(bumped.width, 3);
    assert!(bumped.rgba.chunks(4).all(|pixel| pixel[2] > 127 && pixel[3] == 255));
    assert_ne!(pixel(&bumped, 0, 0), pixel(&bumped, 2, 0));
    assert!(produce(&sources, 8).is_err());
    let folder = common::Folder::new("produced");
    let path = folder.write("red.png", &red);
    assert_eq!(produce(&[Source::File(path)], 0).unwrap().rgba, decode(&red).unwrap().rgba);
    let broken = folder.write("broken.png", b"\x89PNG nope");
    assert!(format!("{:#}", produce(&[Source::File(broken)], 0).err().unwrap()).contains("broken.png"));
}

fn picture(width: u32, height: u32, colors: &[[u8; 4]]) -> Pixels {
    Pixels { width, height, rgba: colors.concat() }
}

#[test]
fn whole_steps_up_repeat_every_pixel() {
    let colors = [[1, 2, 3, 255], [250, 128, 7, 255], [9, 99, 199, 3], [77, 66, 55, 128], [0, 0, 0, 0], [255, 255, 255, 254]];
    let shown = fit(&picture(3, 2, &colors), 48);
    assert_eq!((shown.width, shown.height), (48, 32));
    for y in 0..32 {
        for x in 0..48 {
            assert_eq!(pixel(&shown, x, y), colors[(y / 16 * 3 + x / 16) as usize], "{x},{y}");
        }
    }
}

#[test]
fn uneven_steps_up_blend_only_the_pixels_on_an_edge() {
    let shown = fit(&picture(2, 1, &[[0, 0, 0, 255], [200, 100, 50, 255]]), 5);
    assert_eq!((shown.width, shown.height), (5, 3));
    for y in 0..3 {
        let row: Vec<u8> = (0..5).map(|x| pixel(&shown, x, y)[0]).collect();
        assert_eq!(row, [0, 0, 100, 200, 200]);
    }
}

#[test]
fn clear_pixels_do_not_tint_their_neighbours() {
    let shown = fit(&picture(2, 1, &[[0, 255, 0, 0], [200, 100, 50, 255]]), 1);
    assert_eq!(pixel(&shown, 0, 0), [200, 100, 50, 128]);
}

#[test]
fn scaling_down_averages_and_thin_images_keep_a_pixel() {
    let shown = fit(&picture(2, 2, &[[0, 0, 0, 255], [100, 0, 0, 255], [100, 0, 0, 255], [200, 0, 0, 255]]), 1);
    assert_eq!(pixel(&shown, 0, 0), [100, 0, 0, 255]);
    let thin = fit(&picture(1, 1000, &[[5, 6, 7, 255]; 1000]), 96);
    assert_eq!((thin.width, thin.height), (1, 96));
    assert_eq!(pixel(&thin, 0, 95), [5, 6, 7, 255]);
}

#[test]
fn cropping_keeps_only_the_given_area() {
    let whole = Pixels { width: 4, height: 3, rgba: (0..12).flat_map(|at| [at, 0, 0, 255]).collect() };
    let part = whole.crop([1, 1, 2, 2]);
    assert_eq!((part.width, part.height), (2, 2));
    assert_eq!(part.rgba, [5, 6, 9, 10].iter().flat_map(|at| [*at, 0, 0, 255]).collect::<Vec<u8>>());
}
