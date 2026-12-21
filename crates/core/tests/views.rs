mod common;

use common::{Folder, near, near3};
use focusviewer::camera::{Camera, FOV};
use glam::{Vec2, Vec3, Vec4Swizzles};

const SIZE: Vec2 = Vec2::new(800.0, 600.0);

fn screen(camera: &Camera, point: Vec3) -> Vec3 {
    let view = camera.view(SIZE.x / SIZE.y, Vec3::ZERO, 2.0);
    let clip = view.projection * view.matrix * point.extend(1.0);
    let ndc = clip.xyz() / clip.w;
    Vec3::new((ndc.x + 1.0) / 2.0 * SIZE.x, (1.0 - ndc.y) / 2.0 * SIZE.y, ndc.z)
}

fn ndc(camera: &Camera, point: Vec3, aspect: f32) -> Vec3 {
    let view = camera.view(aspect, Vec3::ZERO, 2.0);
    let clip = view.projection * view.matrix * point.extend(1.0);
    clip.xyz() / clip.w
}

fn corners() -> Vec<Vec3> {
    (0..8).map(|index| Vec3::new(if index & 1 == 0 { -1.0 } else { 1.0 }, if index & 2 == 0 { -0.5 } else { 0.5 }, if index & 4 == 0 { -2.0 } else { 2.0 })).collect()
}

#[test]
fn the_start_view_looks_down_at_the_target_from_the_front_right() {
    let camera = Camera::start(Vec3::new(1.0, 2.0, 3.0));
    let offset = camera.eye() - camera.target;
    assert!(near(offset.length(), 1.0));
    assert!(offset.x > 0.0 && offset.y > 0.0 && offset.z > 0.0);
    assert!(near(offset.y.asin().to_degrees(), 16.0) && near(offset.x.atan2(offset.z).to_degrees(), 32.0));
    let view = camera.view(1.0, camera.target, 1.0);
    assert!(near3(view.eye, camera.eye()));
    assert!(near3(view.matrix.transform_point3(camera.target), [0.0, 0.0, -1.0]));
}

#[test]
fn depth_is_reversed() {
    let mut camera = Camera::start(Vec3::ZERO);
    camera.frame_round(Vec3::ZERO, 2.0);
    let toward = (camera.eye() - camera.target).normalize();
    let (close, far) = (ndc(&camera, toward * 1.5, 1.0), ndc(&camera, -toward * 1.5, 1.0));
    assert!(close.z > far.z, "nearer points get larger depth values");
    assert!((0.0..=1.0).contains(&close.z) && (0.0..=1.0).contains(&far.z));
}

#[test]
fn framing_fits_every_point_with_a_margin() {
    for aspect in [0.5, 1.0, 2.0] {
        let mut camera = Camera::start(Vec3::splat(9.0));
        camera.frame(&corners(), Vec3::ZERO, aspect);
        assert!(near3(camera.target, Vec3::ZERO));
        let most = corners().iter().map(|point| ndc(&camera, *point, aspect)).map(|point| point.x.abs().max(point.y.abs())).fold(0.0, f32::max);
        assert!(most <= 1.0 && most > 0.9, "aspect {aspect}: {most}");
        let mut tight = Camera::start(Vec3::ZERO);
        tight.frame_tight(&corners(), aspect);
        let projected: Vec<Vec3> = corners().iter().map(|point| ndc(&tight, *point, aspect)).collect();
        let (wide, tall) = projected.iter().fold((0.0f32, 0.0f32), |(wide, tall), point| (wide.max(point.x.abs()), tall.max(point.y.abs())));
        assert!(wide <= 1.0 + 1e-3 && tall <= 1.0 + 1e-3, "aspect {aspect}: {wide} {tall}");
        assert!((wide - 1.0 / 1.06).abs() < 1e-2 || (tall - 1.0 / 1.06).abs() < 1e-2, "tight framing touches the margin: {wide} {tall}");
        let axis = if wide > tall { 0 } else { 1 };
        let (low, high) = projected.iter().fold((f32::MAX, f32::MIN), |(low, high), point| (low.min(point[axis]), high.max(point[axis])));
        assert!((low + high).abs() < 1e-3, "tight framing is centred along its binding axis: {low} {high}");
    }
    let mut round = Camera::start(Vec3::ZERO);
    round.frame_round(Vec3::new(0.0, 1.0, 0.0), 3.0);
    assert!(near(round.distance, 3.0 / (FOV.to_radians() / 2.0).sin()));
}

#[test]
fn box_framing_keeps_the_box_inside_from_every_angle() {
    for size in [Vec3::splat(2.0), Vec3::new(0.6, 2.0, 0.5)] {
        let corners: Vec<Vec3> = (0..8).map(|index| Vec3::new(if index & 1 == 0 { -0.5 } else { 0.5 }, if index & 2 == 0 { -0.5 } else { 0.5 }, if index & 4 == 0 { -0.5 } else { 0.5 }) * size).collect();
        for fov in [30.0, 150.0] {
            let mut start = Camera { fov, ..Camera::start(Vec3::ZERO) };
            start.frame_box(Vec3::ZERO, size);
            assert!(near3(start.target, Vec3::ZERO));
            for (yaw, pitch) in [(0.0, 0.0), (45.0, 35.26), (120.0, 40.0), (200.0, -60.0), (300.0, 89.0)] {
                let camera = Camera { yaw: f32::to_radians(yaw), pitch: f32::to_radians(pitch), ..start };
                for aspect in [0.5, 1.0, 2.0] {
                    let most = corners.iter().map(|point| ndc(&camera, *point, aspect)).map(|point| point.x.abs().max(point.y.abs())).fold(0.0, f32::max);
                    assert!(most <= 1.0, "{size} {fov} {yaw} {pitch} {aspect}: {most}");
                }
            }
        }
    }
    let mut tall = Camera::start(Vec3::ZERO);
    tall.frame_box(Vec3::ZERO, Vec3::new(0.6, 2.0, 0.5));
    let mut cube = Camera::start(Vec3::ZERO);
    cube.frame_box(Vec3::ZERO, Vec3::splat(2.0));
    assert!(tall.distance < cube.distance * 0.7, "a thin model stands closer than a cube of its height");
}

#[test]
fn changing_the_field_of_view_keeps_the_model_framed_the_same_way() {
    let mut camera = Camera::start(Vec3::ZERO);
    camera.frame_round(Vec3::ZERO, 1.0);
    for fov in [15.0, 60.0, 90.0, 150.0, 0.0, 30.0] {
        camera.set_fov(fov, 1.0);
        let mut framed = Camera { fov, ..Camera::start(Vec3::ZERO) };
        framed.frame_round(Vec3::ZERO, 1.0);
        assert!(near(camera.distance, framed.distance), "{fov}");
    }
    let mut close = Camera::start(Vec3::ZERO);
    close.frame_round(Vec3::ZERO, 1.0);
    close.distance = 1.2;
    close.set_fov(150.0, 1.0);
    assert!(close.distance > 1.0, "a wide view never moves into the model");
    let mut wide = Camera::start(Vec3::ZERO);
    wide.set_fov(90.0, 1.0);
    wide.frame_round(Vec3::ZERO, 1.0);
    let mut narrow = wide;
    narrow.set_fov(15.0, 1.0);
    assert!(narrow.distance > wide.distance * 5.0, "a narrow view stands further back");
}

#[test]
fn orthographic_views_keep_far_things_the_same_size() {
    let mut camera = Camera::start(Vec3::ZERO);
    camera.set_fov(0.0, 1.0);
    assert!(camera.orthographic());
    camera.frame_round(Vec3::ZERO, 2.0);
    let toward = (camera.eye() - camera.target).normalize();
    let side = view_right(&camera);
    let (close, far) = (ndc(&camera, toward * 1.5 + side, 1.0), ndc(&camera, -toward * 1.5 + side, 1.0));
    assert!(near(close.x, far.x), "{close:?} {far:?}");
    assert!(close.z > far.z && (0.0..=1.0).contains(&close.z) && (0.0..=1.0).contains(&far.z));
    camera.distance = 0.1;
    let behind = ndc(&camera, toward * 1.5, 1.0);
    assert!((0.0..=1.0).contains(&behind.z), "zoomed in, parts behind the eye still show: {behind:?}");
    let mut framed = camera;
    framed.frame(&corners(), Vec3::ZERO, 1.0);
    let most = corners().iter().map(|point| ndc(&framed, *point, 1.0)).map(|point| point.x.abs().max(point.y.abs())).fold(0.0, f32::max);
    assert!(most <= 1.0 && most > 0.9, "{most}");
}

fn view_right(camera: &Camera) -> Vec3 {
    camera.view(1.0, Vec3::ZERO, 1.0).matrix.inverse().transform_vector3(Vec3::X)
}

#[test]
fn orbiting_swings_the_camera_against_the_drag() {
    let camera = Camera::start(Vec3::ZERO);
    let view = camera.view(1.0, Vec3::ZERO, 1.0);
    let right = view.matrix.inverse().transform_vector3(Vec3::X);
    let mut turned = camera;
    turned.orbit(Vec2::new(50.0, 0.0), 600.0);
    assert!((turned.eye() - camera.eye()).dot(right) < 0.0, "dragging right swings the camera left so the object turns right");
    assert!(near(turned.yaw, camera.yaw - 50.0 * std::f32::consts::TAU / 600.0));
    let mut lowered = camera;
    lowered.orbit(Vec2::new(0.0, 20.0), 600.0);
    assert!(lowered.eye().y > camera.eye().y, "dragging down lifts the camera so the object moves down");
    let mut over = camera;
    over.orbit(Vec2::new(0.0, 10000.0), 600.0);
    assert!(over.pitch < std::f32::consts::FRAC_PI_2 && over.pitch > 1.5);
    let mut around = camera;
    around.orbit(Vec2::new(-600.0 * 3.0, 0.0), 600.0);
    assert!((0.0..std::f32::consts::TAU).contains(&around.yaw));
}

#[test]
fn panning_keeps_the_point_under_the_cursor() {
    let mut camera = Camera::start(Vec3::ZERO);
    camera.frame_round(Vec3::ZERO, 1.0);
    let before = screen(&camera, Vec3::ZERO);
    let drag = Vec2::new(40.0, 25.0);
    camera.pan(drag, SIZE);
    let after = screen(&camera, Vec3::ZERO);
    assert!((after.x - before.x - drag.x).abs() < 0.05 && (after.y - before.y - drag.y).abs() < 0.05, "{before:?} {after:?}");
}

#[test]
fn zooming_scales_and_clamps_the_distance() {
    let mut camera = Camera::start(Vec3::ZERO);
    camera.distance = 10.0;
    camera.zoom(1.0, 1.0);
    assert!(near(camera.distance, 9.5));
    camera.zoom(-2.0, 1.0);
    assert!(near(camera.distance, 9.5 / 0.95 / 0.95));
    camera.zoom(1000.0, 1.0);
    assert!(near(camera.distance, 1e-3));
    camera.zoom(-10000.0, 1.0);
    assert!(near(camera.distance, 60.0));
}

#[test]
fn nudging_shifts_the_whole_picture() {
    let camera = Camera::start(Vec3::ZERO);
    let view = camera.view(1.0, Vec3::ZERO, 1.0);
    let point = Vec3::new(0.1, 0.2, 0.0).extend(1.0);
    let plain = view.projection * view.matrix * point;
    let shifted = view.nudged(Vec2::new(0.25, -0.5)) * point;
    assert!(near(shifted.x / shifted.w - plain.x / plain.w, 0.25));
    assert!(near(shifted.y / shifted.w - plain.y / plain.w, -0.5));
    assert!(near(shifted.z, plain.z) && near(shifted.w, plain.w));
}

#[test]
fn disk_reads_are_remembered_per_thread() {
    let folder = Folder::new("disk");
    let path = folder.write("a.bin", [1u8, 2, 3]);
    let _ = focusviewer::disk::take();
    assert_eq!(focusviewer::disk::read(&path).unwrap(), [1, 2, 3]);
    assert!(focusviewer::disk::read(folder.path("missing.bin")).is_err());
    assert_eq!(focusviewer::disk::take(), std::slice::from_ref(&path));
    assert!(focusviewer::disk::take().is_empty());
    std::thread::spawn(move || {
        focusviewer::disk::read(&path).unwrap();
    })
    .join()
    .unwrap();
    assert!(focusviewer::disk::take().is_empty(), "other threads keep their own list");
}

#[test]
fn every_listed_format_is_a_model() {
    let formats = focusviewer::formats::FORMATS;
    assert_eq!(formats.len(), 20);
    for format in formats {
        assert!(focusviewer::formats::is_model(std::path::Path::new(&format!("a/b.{}", format.extension.to_ascii_uppercase()))), "{}", format.extension);
    }
    let missing = common::nowhere("not-a-file.obj");
    assert!(focusviewer::scene::Scene::open(&missing).is_err());
}

#[test]
fn the_main_mass_leaves_out_floor_planes_and_specks() {
    let cube = "v -1 -1 -1\nv 1 -1 -1\nv 1 1 -1\nv -1 1 -1\nv -1 -1 1\nv 1 -1 1\nv 1 1 1\nv -1 1 1\no cube\nf 1 4 3 2\nf 5 6 7 8\nf 1 2 6 5\nf 4 8 7 3\nf 1 5 8 4\nf 2 3 7 6\n";
    let floor = "v -5 -1 -5\nv 5 -1 -5\nv 5 -1 5\nv -5 -1 5\no floor\nf 9 12 11 10\n";
    let speck = "v 0 30 0\nv 0.01 30 0\nv 0 30.01 0\no speck\nf 13 14 15\n";
    let folder = Folder::new("mass");
    let scene = focusviewer::scene::Scene::open(&folder.write("standing.obj", format!("{cube}{floor}{speck}"))).unwrap();
    assert!(near3(scene.low, Vec3::new(-5.0, -1.0, -5.0)) && near3(scene.high, Vec3::new(5.0, 30.01, 5.0)));
    let (low, high) = scene.mass;
    assert!((low - Vec3::splat(-1.0)).abs().max_element() < 0.05 && (high - Vec3::ONE).abs().max_element() < 0.05, "{low:?} {high:?}");
    let alone = focusviewer::scene::Scene::open(&folder.write("floor.obj", floor.replace("f 9 12 11 10", "f 1 4 3 2"))).unwrap();
    assert!(near3(alone.mass.0, alone.low) && near3(alone.mass.1, alone.high), "a floor on its own is the model");
}
