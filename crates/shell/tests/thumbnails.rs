mod common;

use common::*;
use focusviewer::scene::Scene;
use std::path::PathBuf;
use std::time::Duration;
use viewer::handlers::{FILE_THUMBNAIL, STREAM_THUMBNAIL};
use windows::Win32::Foundation::{E_POINTER, E_UNEXPECTED};
use windows::Win32::Graphics::Gdi::HBITMAP;
use windows::Win32::UI::Shell::PropertiesSystem::IInitializeWithStream;
use windows::Win32::UI::Shell::{IThumbnailProvider, WTS_ALPHATYPE};
use windows::core::Interface;

const ONE: Duration = Duration::from_secs(20);
const FAIL: Duration = Duration::from_secs(10);

fn draw(handler: u64, path: PathBuf, size: u32) -> anyhow::Result<Thumb> {
    let name = path.display().to_string();
    within(ONE * 2, &name.clone(), move || {
        let object = initialized(handler, &path)?;
        timed(ONE, &name, || thumbnail(&object, size))
    })
}

fn must_fail(handler: u64, path: PathBuf, why: &str) {
    let name = format!("{why} ({})", path.display());
    let result = within(FAIL * 2, &name.clone(), move || {
        let object = initialized(handler, &path);
        timed(FAIL, &name, || object.and_then(|object| thumbnail(&object, 96)))
    });
    match result {
        Ok(thumb) => panic!("{why}: a {}px thumbnail came back", thumb.size),
        Err(error) => {
            if let Some(error) = error.downcast_ref::<windows::core::Error>() {
                assert!(error.code().is_err(), "{why}: the failure code {:?} is not a failure", error.code());
            }
        }
    }
}

#[test]
fn stream_route_draws_every_standalone_fixture() {
    for name in FIXTURES.into_iter().filter(|name| !linked(name)) {
        let thumb = draw(STREAM_THUMBNAIL, model(name), 128).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(thumb.size, 128, "{name}");
        check_drawn(&thumb, name);
    }
}

#[test]
fn file_route_draws_every_fixture() {
    program_path();
    for name in FIXTURES {
        let thumb = draw(FILE_THUMBNAIL, model(name), 128).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(thumb.size, 128, "{name}");
        check_drawn(&thumb, name);
    }
}

#[test]
fn thumbnail_size_follows_the_request() {
    for (asked, made) in [(16, 16), (33, 33), (96, 96), (256, 256), (512, 512), (0, 16), (1, 16), (15, 16)] {
        let thumb = draw(STREAM_THUMBNAIL, model("still.glb"), asked).unwrap();
        assert_eq!(thumb.size, made, "asked for {asked}");
        assert_eq!(thumb.pixels.len(), (made * made * 4) as usize);
        if made >= 32 {
            check_drawn(&thumb, &format!("still.glb at {asked}"));
        }
    }
}

#[test]
fn file_route_size_follows_the_request() {
    program_path();
    for (asked, made) in [(24, 24), (200, 200), (0, 16)] {
        let thumb = draw(FILE_THUMBNAIL, model("tex.obj"), asked).unwrap();
        assert_eq!(thumb.size, made, "asked for {asked}");
    }
}

#[test]
fn huge_requests_are_capped() {
    let thumb = draw(STREAM_THUMBNAIL, model("cube.off"), 100_000).unwrap();
    assert_eq!(thumb.size, 2560);
    check_drawn(&thumb, "cube.off at 100000");
}

#[test]
fn linked_files_only_resolve_through_the_file_route() {
    program_path();
    let mut checked = 0;
    for name in FIXTURES {
        let files = Scene::open(&model(name)).unwrap_or_else(|error| panic!("{name}: {error:#}")).files.len();
        if files > 1 {
            assert!(linked(name), "{name} reads {files} files but its thumbnails come from a stream");
        }
        if !linked(name) || files == 1 {
            continue;
        }
        let by_file = draw(FILE_THUMBNAIL, model(name), 96).unwrap_or_else(|error| panic!("{name} by file: {error}"));
        check_drawn(&by_file, name);
        if let Ok(alone) = draw(STREAM_THUMBNAIL, model(name), 96) {
            assert_ne!(alone.pixels, by_file.pixels, "{name} looks the same without the files next to it");
        }
        checked += 1;
    }
    assert!(checked >= 6, "only {checked} fixtures read other files");
}

#[test]
fn moved_linked_files_lose_their_parts() {
    program_path();
    let copy = scratch("moved.gltf");
    std::fs::copy(model("missing_texture.gltf"), &copy).unwrap();
    must_fail(FILE_THUMBNAIL, copy, "a gltf moved away from its buffer");
}

fn broken() -> Vec<(&'static str, &'static str, Vec<u8>)> {
    let glb = read_model("still.glb");
    let mut lying = glb[..20].to_vec();
    lying[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    lying.extend_from_slice(&[0; 64]);
    vec![
        ("empty", "glb", Vec::new()),
        ("one byte", "glb", vec![0]),
        ("noise", "glb", (0..4096u32).map(|n| (n.wrapping_mul(2654435761) >> 13) as u8).collect()),
        ("glb header only", "glb", glb[..12].to_vec()),
        ("half a glb", "glb", glb[..glb.len() / 2].to_vec()),
        ("glb with a lying chunk size", "glb", lying),
        ("an image", "glb", read_model("checker.png")),
        ("a jpeg", "fbx", read_model("c.jpg")),
        ("empty json", "json", b"{}".to_vec()),
        ("plain text", "obj", b"hello there\n".to_vec()),
        ("not a zip", "usdz", b"PK\x03\x04 this is not really a zip".to_vec()),
        ("empty gltf", "gltf", br#"{"asset":{"version":"2.0"}}"#.to_vec()),
        ("deep json", "json", (0..100_000).map(|_| b'[').collect()),
    ]
}

#[test]
fn broken_streams_fail_quickly() {
    for (why, _, bytes) in broken() {
        let result = within(FAIL * 2, why, move || {
            let object = with_stream(STREAM_THUMBNAIL, &memory_stream(&bytes)).unwrap();
            timed(FAIL, why, || thumbnail(&object, 96).map(|thumb| thumb.size))
        });
        assert!(result.is_err(), "{why}: a thumbnail came back");
    }
}

#[test]
fn broken_files_fail_quickly() {
    program_path();
    for (index, (why, extension, bytes)) in broken().into_iter().enumerate() {
        let path = scratch(&format!("broken{index}.{extension}"));
        std::fs::write(&path, bytes).unwrap();
        must_fail(FILE_THUMBNAIL, path, why);
    }
}

#[test]
fn missing_paths_fail_quickly() {
    program_path();
    must_fail(FILE_THUMBNAIL, scratch("nothing here.glb"), "a missing file");
    must_fail(FILE_THUMBNAIL, models(), "a folder");
    must_fail(FILE_THUMBNAIL, model("side.bin"), "a buffer file");
    must_fail(FILE_THUMBNAIL, model("checker.png"), "an image");
}

#[test]
fn truncated_fixtures_never_hang() {
    for fixture in &FIXTURES {
        let bytes = read_model(fixture);
        for cut in [bytes.len() / 3, bytes.len() * 2 / 3, bytes.len() - 1] {
            let why = format!("{} cut to {cut} bytes", fixture);
            let part = bytes[..cut].to_vec();
            let result = within(FAIL * 2, &why.clone(), move || {
                let object = with_stream(STREAM_THUMBNAIL, &memory_stream(&part)).unwrap();
                timed(FAIL, &why, || thumbnail(&object, 64))
            });
            if let Ok(thumb) = result {
                assert_eq!(thumb.size, 64);
            }
        }
    }
}

#[test]
fn lying_headers_never_hang() {
    let mut stl = vec![b' '; 80];
    stl.extend_from_slice(&u32::MAX.to_le_bytes());
    stl.extend_from_slice(&[0; 50]);
    let mut glb = read_model("still.glb");
    glb[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    let mut ply = b"ply\nformat binary_little_endian 1.0\nelement vertex 4000000000\nproperty float x\nproperty float y\nproperty float z\nelement face 4000000000\nproperty list uchar int vertex_indices\nend_header\n".to_vec();
    ply.extend_from_slice(&[0; 64]);
    let off = b"OFF\n4000000000 4000000000 0\n0 0 0\n".to_vec();
    let mut vox = read_model("house.vox");
    vox[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    for (why, bytes) in [("stl", stl), ("glb", glb), ("ply", ply), ("off", off), ("vox", vox)] {
        let result = within(FAIL * 2, why, move || {
            let object = with_stream(STREAM_THUMBNAIL, &memory_stream(&bytes)).unwrap();
            timed(FAIL, why, || thumbnail(&object, 48))
        });
        if let Ok(thumb) = result {
            assert_eq!(thumb.size, 48, "{why}");
        }
    }
}

#[test]
fn stream_reads_in_small_pieces() {
    let bytes = read_model("still.glb");
    let thumb = within(ONE, "a stream read seven bytes at a time", move || {
        let stream = FakeStream { chunk: 7, ..FakeStream::new(bytes) }.into_stream();
        thumbnail(&with_stream(STREAM_THUMBNAIL, &stream).unwrap(), 64).unwrap()
    });
    check_drawn(&thumb, "still.glb in pieces");
}

#[test]
fn bad_streams_fail_quickly() {
    let bytes = read_model("still.glb");
    let cases: Vec<(&str, FakeStream)> = vec![
        ("a stream that ends early", FakeStream { claimed: bytes.len() as u64 * 2, ..FakeStream::new(bytes.clone()) }),
        ("a stream that cannot say its size", FakeStream { stat_fails: true, ..FakeStream::new(bytes.clone()) }),
        ("a stream that cannot be read", FakeStream { read_fails: true, ..FakeStream::new(bytes.clone()) }),
        ("a stream claiming a terabyte", FakeStream { claimed: 1 << 40, ..FakeStream::new(bytes.clone()) }),
        ("a stream claiming the largest size", FakeStream { claimed: u64::MAX, ..FakeStream::new(bytes.clone()) }),
    ];
    for (why, stream) in cases {
        struct Moved(FakeStream);
        unsafe impl Send for Moved {}
        let moved = Moved(stream);
        let result = within(FAIL * 2, why, move || {
            let moved = moved;
            let object = with_stream(STREAM_THUMBNAIL, &moved.0.into_stream()).unwrap();
            timed(FAIL, why, || thumbnail(&object, 64).map(|thumb| thumb.size))
        });
        assert!(result.is_err(), "{why}: a thumbnail came back");
    }
}

#[test]
fn stream_thumbnail_is_single_use() {
    within(ONE * 2, "using a stream thumbnail twice", || {
        let object = with_stream(STREAM_THUMBNAIL, &stream_of(&model("cube.off")).unwrap()).unwrap();
        thumbnail(&object, 48).unwrap();
        let again = thumbnail(&object, 48).err().expect("a second thumbnail came from a used stream");
        assert_eq!(again.downcast_ref::<windows::core::Error>().map(|error| error.code()), Some(E_UNEXPECTED));
    });
}

#[test]
fn file_thumbnail_can_be_asked_again() {
    program_path();
    within(ONE * 2, "using a file thumbnail twice", || {
        let object = with_file(FILE_THUMBNAIL, &model("tex.obj")).unwrap();
        assert_eq!(thumbnail(&object, 48).unwrap().size, 48);
        assert_eq!(thumbnail(&object, 80).unwrap().size, 80);
    });
}

#[test]
fn uninitialised_and_null_calls_are_refused() {
    within(FAIL, "refusing bad calls", || {
        for handler in [STREAM_THUMBNAIL, FILE_THUMBNAIL] {
            let provider: IThumbnailProvider = create(handler).unwrap().cast().unwrap();
            let (mut bitmap, mut alpha) = (HBITMAP::default(), WTS_ALPHATYPE::default());
            let early = unsafe { provider.GetThumbnail(64, &mut bitmap, &mut alpha) }.unwrap_err();
            assert_eq!(early.code(), E_UNEXPECTED, "handler {handler:x} before Initialize");
        }
        let stream = with_stream(STREAM_THUMBNAIL, &stream_of(&model("cube.off")).unwrap()).unwrap().cast::<IThumbnailProvider>().unwrap();
        let mut alpha = WTS_ALPHATYPE::default();
        assert_eq!(unsafe { stream.GetThumbnail(64, std::ptr::null_mut(), &mut alpha) }.unwrap_err().code(), E_POINTER);
        let mut bitmap = HBITMAP::default();
        assert_eq!(unsafe { stream.GetThumbnail(64, &mut bitmap, std::ptr::null_mut()) }.unwrap_err().code(), E_POINTER);
        assert_eq!(thumbnail(&stream.cast().unwrap(), 40).expect("refused calls used up the stream").size, 40);
        let file = with_file(FILE_THUMBNAIL, &model("cube.off")).unwrap().cast::<IThumbnailProvider>().unwrap();
        assert_eq!(unsafe { file.GetThumbnail(64, std::ptr::null_mut(), &mut alpha) }.unwrap_err().code(), E_POINTER);
        let raw = create(STREAM_THUMBNAIL).unwrap().cast::<IInitializeWithStream>().unwrap();
        let refused = unsafe { (raw.vtable().Initialize)(raw.as_raw(), std::ptr::null_mut(), 0) };
        assert!(refused.is_err(), "a null stream was taken");
    });
}

#[test]
fn many_thumbnails_at_once() {
    program_path();
    let workers: Vec<_> = (0..6)
        .map(|index| {
            std::thread::spawn(move || {
                let (handler, name) = if index % 2 == 0 { (STREAM_THUMBNAIL, "moving.glb") } else { (FILE_THUMBNAIL, "box.bbmodel") };
                let thumb = draw(handler, model(name), 64 + index * 8).unwrap_or_else(|error| panic!("{name}: {error}"));
                assert_eq!(thumb.size, 64 + index * 8);
                check_drawn(&thumb, name);
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
}
