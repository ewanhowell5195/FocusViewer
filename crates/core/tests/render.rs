mod render_kit;

use focusviewer::camera::Camera;
use focusviewer::geometry::Span;
use focusviewer::render::{Model, Options, Quality, Wire, cells, thumbnail};
use focusviewer::scene::{Channels, Load, Scene};
use glam::Vec2;
use render_kit::*;
use serde_json::json;

const SIZE: (u32, u32) = (96, 72);

#[test]
fn renders_repeat_exactly() {
    let first = shoot("still.glb", &Options { floor: 0.9, ..PLAIN }, SIZE);
    let second = shoot("still.glb", &Options { floor: 0.9, ..PLAIN }, SIZE);
    assert!(first == second, "two renders differ by {}", first.difference(&second));
    let mut renderer = renderer();
    let mut scene = open("still.glb");
    let mut model = upload(&mut renderer, &mut scene);
    let view = view(&model, &scene, SIZE);
    let again = draw(&mut renderer, &mut model, &view, &Options { floor: 0.9, ..PLAIN }, 1, SIZE);
    let and_again = draw(&mut renderer, &mut model, &view, &Options { floor: 0.9, ..PLAIN }, 1, SIZE);
    assert!(again == first && and_again == first);
}

#[test]
fn nothing_can_be_shown_before_a_draw() {
    let renderer = renderer();
    assert!(renderer.capture(None).is_err());
    assert!(renderer.capture(Some(&DARK)).is_err());
}

#[test]
fn blank_clears_everything() {
    let mut renderer = renderer();
    let mut scene = open("pillar.glb");
    let mut model = upload(&mut renderer, &mut scene);
    let view = view(&model, &scene, SIZE);
    assert!(draw(&mut renderer, &mut model, &view, &PLAIN, 1, SIZE).covered() > 0);
    renderer.blank(SIZE).unwrap();
    let cleared = Shot::new(SIZE.0, SIZE.1, renderer.capture(None).unwrap());
    assert!(cleared.bgra.iter().all(|byte| *byte == 0));
}

#[test]
fn backgrounds_fill_the_frame_with_a_soft_vignette() {
    let mut renderer = renderer();
    let size = (80, 60);
    renderer.blank(size).unwrap();
    for (name, background) in [("dark", DARK), ("light", LIGHT)] {
        let shot = Shot::new(size.0, size.1, renderer.capture(Some(&background)).unwrap());
        shot.save(&format!("background_{name}"));
        assert!(shot.points().all(|(_, _, pixel)| pixel[3] == 255), "{name}: the background is not opaque");
        let middle = shot.at(size.0 / 2, (size.1 as f32 * 0.45) as u32);
        for channel in 0..3 {
            let expected = srgb(background.inner[channel]) * 255.0;
            assert!((middle[channel] as f32 - expected).abs() <= 2.0, "{name}: the middle is {middle:?}, expected {expected} in channel {channel}");
            let corner = shot.at(0, 0)[channel] as f32;
            assert!(corner < middle[channel] as f32 - 2.0 && corner > srgb(background.outer[channel]) * 255.0 - 2.0, "{name}: corner {corner}");
        }
        let left = shot.at(4, size.1 / 2);
        let right = shot.at(size.0 - 5, size.1 / 2);
        assert!((0..3).all(|c| left[c].abs_diff(right[c]) <= 2), "{name}: the vignette is lopsided");
    }
    let dark = Shot::new(size.0, size.1, renderer.capture(Some(&DARK)).unwrap());
    let light = Shot::new(size.0, size.1, renderer.capture(Some(&LIGHT)).unwrap());
    assert!(dark.points().zip(light.points()).all(|((_, _, d), (_, _, l))| (0..3).all(|c| l[c] > d[c] + 100)));
}

#[test]
fn opaque_models_look_the_same_on_either_background() {
    let mut renderer = renderer();
    let mut scene = open("pillar.glb");
    let mut model = upload(&mut renderer, &mut scene);
    let view = view(&model, &scene, SIZE);
    let raw = draw(&mut renderer, &mut model, &view, &PLAIN, 1, SIZE);
    let dark = Shot::new(SIZE.0, SIZE.1, renderer.capture(Some(&DARK)).unwrap());
    let light = Shot::new(SIZE.0, SIZE.1, renderer.capture(Some(&LIGHT)).unwrap());
    let mut solid = 0;
    for ((x, y, pixel), ((_, _, d), (_, _, l))) in raw.points().zip(dark.points().zip(light.points())) {
        match pixel[3] {
            255 => {
                solid += 1;
                assert!((0..3).all(|c| d[c].abs_diff(l[c]) <= 1 && d[c].abs_diff(pixel[c]) <= 1), "({x}, {y}): raw {pixel:?}, dark {d:?}, light {l:?}");
            }
            0 => assert!((0..3).all(|c| l[c] > d[c] + 100)),
            _ => {}
        }
    }
    assert!(solid > 200);
}

#[test]
fn hidden_materials_are_not_drawn() {
    let mut renderer = renderer();
    let mut scene = open("still.glb");
    assert_eq!(scene.names.len(), scene.materials.len());
    let used: std::collections::BTreeSet<usize> = scene.batches.iter().map(|batch| batch.material).collect();
    assert!(used.len() > 1);
    let mut model = upload(&mut renderer, &mut scene);
    let view = view(&model, &scene, SIZE);
    let mut shoot = |model: &mut Model, hidden: &[bool]| {
        model.hide(hidden);
        renderer.draw_shadows(model, usize::MAX).unwrap();
        draw(&mut renderer, model, &view, &PLAIN, 1, SIZE)
    };
    let shown = vec![false; scene.materials.len()];
    let whole = shoot(&mut model, &shown);
    let mut one = shown.clone();
    one[*used.first().unwrap()] = true;
    let less = shoot(&mut model, &one);
    assert!(less.covered() < whole.covered(), "hiding a material leaves less of the model");
    assert_eq!(shoot(&mut model, &vec![true; scene.materials.len()]).covered(), 0);
    assert!(shoot(&mut model, &shown) == whole, "showing them again draws the model as before");
}

#[test]
fn hidden_materials_leave_the_grid_and_the_rest_close_up() {
    let mut renderer = renderer();
    let mut scene = Scene::open_swatches(&models().join("still.glb")).unwrap();
    let count = scene.swatches.len();
    let mut model = upload(&mut renderer, &mut scene);
    assert!(model.layout(SIZE, 0.0) == cells(count, SIZE, 0.0).into_iter().map(Some).collect::<Vec<_>>());
    let mut hidden = vec![false; count];
    hidden[0] = true;
    model.hide(&hidden);
    let layout = model.layout(SIZE, 0.0);
    assert!(layout[0].is_none());
    assert!(layout[1..].iter().flatten().copied().collect::<Vec<_>>() == cells(count - 1, SIZE, 0.0));
    model.hide(&vec![true; count]);
    assert!(model.layout(SIZE, 0.0).iter().all(Option::is_none));
}

fn floor_shot(floor: f32, pitch: f32) -> (Shot, Shot) {
    let mut renderer = renderer();
    let mut scene = open("pillar.glb");
    let mut model = upload(&mut renderer, &mut scene);
    let aspect = SIZE.0 as f32 / SIZE.1 as f32;
    let view = camera(&model, &scene, 32.0, pitch, aspect).view(aspect, model.center, model.radius);
    let with = draw(&mut renderer, &mut model, &view, &Options { floor, ..PLAIN }, 1, SIZE);
    let without = draw(&mut renderer, &mut model, &view, &PLAIN, 1, SIZE);
    (with, without)
}

fn shadow(with: &Shot, without: &Shot) -> Vec<(u32, u32, [u8; 4])> {
    with.points().zip(without.points()).filter(|((_, _, w), (_, _, o))| o[3] == 0 && w[3] > 0).map(|(point, _)| point).collect()
}

#[test]
fn the_floor_shadow_sits_under_the_model() {
    let (with, without) = floor_shot(0.9, 16.0);
    with.save("floor_on");
    let shadow = shadow(&with, &without);
    assert!(shadow.len() > 60, "only {} shadow pixels", shadow.len());
    assert!(shadow.iter().all(|(_, _, pixel)| pixel[0].max(pixel[1]).max(pixel[2]) <= 1), "the floor is not a pure shadow");
    let (_, model_middle) = without.centroid(|pixel| pixel[3] > 0);
    let shadow_middle = shadow.iter().map(|(_, y, _)| *y as f32).sum::<f32>() / shadow.len() as f32;
    assert!(shadow_middle > model_middle, "the shadow is above the model's middle");
    let (_, _, _, bottom) = without.bounds(|pixel| pixel[3] > 0).unwrap();
    let darkest = shadow.iter().max_by_key(|(_, _, pixel)| pixel[3]).unwrap();
    assert!(darkest.1 + 6 >= bottom, "the darkest shadow is far from the model's base");
    let (faint, _) = floor_shot(0.3, 16.0);
    let strength = |shot: &Shot| shot.points().map(|(_, _, pixel)| pixel[3] as u32).sum::<u32>();
    assert!(strength(&faint) < strength(&with) && strength(&faint) > strength(&without));
}

#[test]
fn the_floor_is_hidden_when_off_or_seen_from_below() {
    let (off, without) = floor_shot(0.0, 16.0);
    assert!(off == without);
    let (below, without) = floor_shot(0.9, -20.0);
    assert!(below == without, "the floor shows from below");
}

#[test]
fn resizing_redraws_at_the_new_size() {
    let mut renderer = renderer();
    let mut scene = open("still.glb");
    let mut model = upload(&mut renderer, &mut scene);
    let mut shots = Vec::new();
    for size in [(64, 48), (40, 100), (128, 64), (64, 48)] {
        let view = view(&model, &scene, size);
        let shot = draw(&mut renderer, &mut model, &view, &PLAIN, 1, size);
        assert_eq!(shot.bgra.len(), (size.0 * size.1 * 4) as usize);
        assert!(shot.inside_edges(), "{size:?}: the model touches the edge");
        assert!(shot.reach() > 0.85, "{size:?}: the model only reaches {} of the way out", shot.reach());
        shots.push(shot);
    }
    assert!(shots[0] == shots[3]);
}

#[test]
fn more_samples_smooth_the_edges_and_settle() {
    let mut renderer = renderer();
    let mut scene = open("moving.glb");
    let mut model = upload(&mut renderer, &mut scene);
    let view = view(&model, &scene, SIZE);
    let mut shots = Vec::new();
    for sample in 0..32 {
        renderer.draw(&mut model, &view, &PLAIN, sample, SIZE).unwrap();
        if [0, 1, 7, 15, 31].contains(&sample) {
            shots.push(Shot::new(SIZE.0, SIZE.1, renderer.capture(None).unwrap()));
        }
    }
    let levels = |shot: &Shot| {
        let mut alphas: Vec<u8> = shot.points().map(|(_, _, pixel)| pixel[3]).collect();
        alphas.sort();
        alphas.dedup();
        alphas.len()
    };
    assert!(levels(&shots[0]) <= 5, "one sample has {} alpha levels", levels(&shots[0]));
    assert!(levels(&shots[3]) > 20, "sixteen samples have only {} alpha levels", levels(&shots[3]));
    assert!(shots[1] != shots[0]);
    let early = shots[1].difference(&shots[2]);
    let late = shots[3].difference(&shots[4]);
    assert!(late < early / 2.0, "the image keeps changing: {early} then {late}");
    let solid_before: Vec<(u32, u32)> = shots[0].points().filter(|(x, y, pixel)| pixel[3] == 255 && *x > 0 && *y > 0).map(|(x, y, _)| (x, y)).collect();
    let solid_after = solid_before.iter().filter(|(x, y)| shots[4].alpha(*x, *y) == 255).count();
    assert!(solid_after as f32 > solid_before.len() as f32 * 0.8, "the inside of the model went soft");
}

#[test]
fn camera_framing_fits_the_model_at_any_angle_and_shape() {
    let mut renderer = renderer();
    let mut scene = open("still.glb");
    let mut model = upload(&mut renderer, &mut scene);
    for (yaw, pitch) in [(32.0, 16.0), (0.0, 0.0), (90.0, 45.0), (200.0, -30.0), (10.0, 89.0)] {
        for size in [(96, 48), (48, 96), (64, 64)] {
            let aspect = size.0 as f32 / size.1 as f32;
            let view = camera(&model, &scene, yaw, pitch, aspect).view(aspect, model.center, model.radius);
            let shot = draw(&mut renderer, &mut model, &view, &PLAIN, 1, size);
            assert!(shot.inside_edges(), "{yaw} {pitch} {size:?}: the model touches the edge");
            assert!(shot.reach() > 0.85, "{yaw} {pitch} {size:?}: the model only reaches {} of the way out", shot.reach());
        }
    }
}

#[test]
fn tight_framing_fills_the_frame_and_round_framing_fits_the_sphere() {
    let mut renderer = renderer();
    let mut scene = open("still.glb");
    let mut model = upload(&mut renderer, &mut scene);
    let mut tight = Camera::start(model.center);
    tight.frame_tight(&scene.outline, 1.0);
    let seen = tight.view(1.0, model.center, model.radius);
    let shot = draw(&mut renderer, &mut model, &seen, &PLAIN, 1, (64, 64));
    let (left, top, right, bottom) = shot.bounds(|pixel| pixel[3] > 0).unwrap();
    let fill = ((right - left + 1).max(bottom - top + 1)) as f32 / 64.0;
    assert!(fill > 0.88, "tight framing fills {fill}");
    assert!(((left + right) as f32 / 2.0 - 31.5).abs() < 3.0 || ((top + bottom) as f32 / 2.0 - 31.5).abs() < 3.0);
    let mut round = Camera::start(model.center);
    round.frame_round(model.center, model.radius);
    let seen = round.view(1.0, model.center, model.radius);
    let shot = draw(&mut renderer, &mut model, &seen, &PLAIN, 1, (64, 64));
    let (left, top, right, bottom) = shot.bounds(|pixel| pixel[3] > 0).unwrap();
    assert!(left > 0 && top > 0 && right < 63 && bottom < 63);
    assert!(round.distance > tight.distance);
}

fn marked_scene() -> Scene {
    let mut gltf = Gltf::default();
    gltf.place(&Mesh::cube(1.0), color([0.6, 0.6, 0.6, 1.0]), [0.0; 3], [1.0; 3]);
    gltf.place(&Mesh::cube(0.25), unlit([1.0, 0.0, 0.0, 1.0]), [0.0, 0.0, 1.1], [1.0; 3]);
    gltf.scene()
}

fn red(pixel: [u8; 4]) -> bool {
    pixel[3] > 128 && pixel[0] > 150 && pixel[1] < 80
}

#[test]
fn dragging_moves_the_model_with_the_cursor() {
    let mut renderer = renderer();
    let mut scene = marked_scene();
    let mut model = upload(&mut renderer, &mut scene);
    let size = (96, 96);
    let mut start = Camera::start(model.center);
    start.yaw = 0.0;
    start.pitch = 0.0;
    start.frame(&scene.outline, model.center, 1.0);
    let at = |renderer: &mut focusviewer::render::Renderer, model: &mut Model, camera: &Camera| {
        let seen = camera.view(1.0, model.center, model.radius);
        draw(renderer, model, &seen, &PLAIN, 1, size)
    };
    let before = at(&mut renderer, &mut model, &start);
    let (x, y) = before.centroid(red);
    assert!((x - 47.5).abs() < 1.0 && (y - 47.5).abs() < 1.0, "the marker starts at ({x}, {y})");

    let mut panned = start;
    panned.pan(Vec2::new(10.0, 0.0), Vec2::new(96.0, 96.0));
    let (px, py) = at(&mut renderer, &mut model, &panned).centroid(red);
    assert!(px - x > 7.0 && (py - y).abs() < 1.0, "panning right moved the marker to ({px}, {py})");
    let mut panned = start;
    panned.pan(Vec2::new(0.0, 10.0), Vec2::new(96.0, 96.0));
    let (px, py) = at(&mut renderer, &mut model, &panned).centroid(red);
    assert!(py - y > 7.0 && (px - x).abs() < 1.0, "panning down moved the marker to ({px}, {py})");

    let mut turned = start;
    turned.orbit(Vec2::new(8.0, 0.0), 96.0);
    let (tx, ty) = at(&mut renderer, &mut model, &turned).centroid(red);
    assert!(tx > x + 3.0 && (ty - y).abs() < 1.5, "orbiting right moved the marker to ({tx}, {ty})");
    let mut turned = start;
    turned.orbit(Vec2::new(0.0, 8.0), 96.0);
    let (tx, ty) = at(&mut renderer, &mut model, &turned).centroid(red);
    assert!(ty > y + 3.0 && (tx - x).abs() < 1.5, "orbiting down moved the marker to ({tx}, {ty})");

    let mut closer = start;
    closer.zoom(4.0, model.radius);
    assert!(closer.distance < start.distance);
    let near = at(&mut renderer, &mut model, &closer);
    assert!(near.count(red) > before.count(red));
}

#[test]
fn quality_levels_follow_the_triangle_count() {
    assert_eq!(Quality::viewer(1000).directions, 64);
    assert_eq!(Quality::viewer(3_000_000).directions, 32);
    assert_eq!(Quality::viewer(10_000_000).directions, 16);
    assert_eq!(Quality::viewer(1000).texture_limit, focusviewer::image::MAX_SIZE);
    assert_eq!(Quality::thumbnail(1000, 256).directions, 32);
    assert_eq!(Quality::thumbnail(500_000, 256).directions, 16);
    assert_eq!(Quality::thumbnail(5_000_000, 256).directions, 8);
    assert_eq!(Quality::thumbnail(1000, 64).texture_limit, 1024);
    assert_eq!(Quality::thumbnail(1000, 1000).texture_limit, 4096);
    assert!(Quality::thumbnail(1000, 256).shadow_size <= Quality::viewer(1000).shadow_size);
}

#[test]
fn every_quality_level_renders() {
    let mut renderer = renderer();
    let mut shots = Vec::new();
    for quality in [Quality::viewer(10), Quality::thumbnail(10, 64), Quality::thumbnail(5_000_000, 64), Quality { directions: 1, shadow_size: 16, texture_limit: 1 }] {
        let mut scene = open("still.glb");
        let mut model = Model::upload(&renderer.gpu, &mut scene, &quality).unwrap();
        assert!(!model.shadows_ready());
        renderer.draw_shadows(&mut model, usize::MAX).unwrap();
        assert!(model.shadows_ready());
        let view = view(&model, &scene, SIZE);
        let shot = draw(&mut renderer, &mut model, &view, &PLAIN, 1, SIZE);
        assert!(shot.covered() > 500);
        shots.push(shot);
    }
    assert!(shots[0].difference(&shots[1]) < 4.0, "viewer and thumbnail quality look very different");
}

#[test]
fn shadows_drawn_in_steps_match_shadows_drawn_at_once() {
    let mut renderer = renderer();
    let mut scene = open("still.glb");
    let quality = quick();
    let mut stepped = Model::upload(&renderer.gpu, &mut scene, &quality).unwrap();
    let view = view(&stepped, &scene, SIZE);
    let unshaded = draw(&mut renderer, &mut stepped, &view, &PLAIN, 1, SIZE);
    let mut steps = 0;
    while !stepped.shadows_ready() {
        renderer.draw_shadows(&mut stepped, scene.triangles).unwrap();
        steps += 1;
        assert!(steps <= quality.directions);
    }
    assert_eq!(steps, quality.directions);
    let after_steps = draw(&mut renderer, &mut stepped, &view, &PLAIN, 1, SIZE);
    let mut scene = open("still.glb");
    let mut whole = upload(&mut renderer, &mut scene);
    let at_once = draw(&mut renderer, &mut whole, &view, &PLAIN, 1, SIZE);
    assert!(after_steps == at_once);
    assert!(unshaded != at_once, "shadows made no difference");
    stepped.refresh_shadows();
    assert!(!stepped.shadows_ready());
    renderer.draw_shadows(&mut stepped, usize::MAX).unwrap();
    assert!(stepped.shadows_ready());
    assert!(draw(&mut renderer, &mut stepped, &view, &PLAIN, 1, SIZE) == at_once);
}

fn quad_shot(material: serde_json::Value, yaw: f32, size: (u32, u32)) -> Shot {
    let mut gltf = Gltf::default();
    gltf.place(&Mesh::quad(1.0), material, [0.0; 3], [1.0; 3]);
    let mut scene = gltf.scene();
    let mut renderer = renderer();
    let mut model = upload(&mut renderer, &mut scene);
    let mut camera = Camera::start(model.center);
    camera.yaw = yaw.to_radians();
    camera.pitch = 0.0;
    camera.frame_round(model.center, model.radius);
    let seen = camera.view(1.0, model.center, model.radius);
    draw(&mut renderer, &mut model, &seen, &PLAIN, 1, size)
}

#[test]
fn opaque_materials_ignore_alpha() {
    let shot = quad_shot(color([0.8, 0.8, 0.8, 0.3]), 0.0, (48, 48));
    assert_eq!(shot.alpha(24, 24), 255);
}

#[test]
fn blended_materials_let_the_background_through() {
    let shot = quad_shot(with(color([0.8, 0.8, 0.8, 0.5]), json!({ "alphaMode": "BLEND" })), 0.0, (48, 48));
    let alpha = shot.alpha(24, 24);
    assert!((110..=145).contains(&alpha), "half see-through drew alpha {alpha}");
}

#[test]
fn masked_materials_cut_holes_without_soft_edges() {
    let mut mesh = Mesh::quad(1.0);
    mesh.colors = vec![[1.0, 1.0, 1.0, 0.0], [1.0, 1.0, 1.0, 1.0], [1.0, 1.0, 1.0, 1.0], [1.0, 1.0, 1.0, 0.0]];
    let mut gltf = Gltf::default();
    gltf.place(&mesh, with(color([0.8, 0.8, 0.8, 1.0]), json!({ "alphaMode": "MASK", "alphaCutoff": 0.5 })), [0.0; 3], [1.0; 3]);
    let mut scene = gltf.scene();
    let mut renderer = renderer();
    let mut model = upload(&mut renderer, &mut scene);
    let mut camera = Camera::start(model.center);
    camera.yaw = 0.0;
    camera.pitch = 0.0;
    camera.frame_round(model.center, model.radius);
    let seen = camera.view(1.0, model.center, model.radius);
    let shot = draw(&mut renderer, &mut model, &seen, &PLAIN, 1, (48, 48));
    shot.save("mask_quad");
    assert_eq!(shot.alpha(16, 24), 0, "the faded half was drawn");
    assert_eq!(shot.alpha(32, 24), 255, "the solid half is missing");
    let (left, _, right, _) = shot.bounds(|pixel| pixel[3] > 0).unwrap();
    let (full_left, _, full_right, _) = quad_shot(color([0.8, 0.8, 0.8, 1.0]), 0.0, (48, 48)).bounds(|pixel| pixel[3] > 0).unwrap();
    assert!(((left as f32) - (full_left + full_right) as f32 / 2.0).abs() <= 1.5 && right == full_right);
}

#[test]
fn the_cutout_fixture_has_holes() {
    let shot = shoot("cutout.glb", &PLAIN, SIZE);
    let (left, top, right, bottom) = shot.bounds(|pixel| pixel[3] > 0).unwrap();
    let holes = (top..=bottom).flat_map(|y| (left..=right).map(move |x| (x, y))).filter(|(x, y)| shot.alpha(*x, *y) == 0).count();
    assert!(holes > 20, "only {holes} transparent pixels inside the model");
    assert!(shot.count(|pixel| pixel[3] > 0 && pixel[3] < 255) < shot.covered() / 4);
}

fn layered(red_front: bool, moving: bool) -> Shot {
    let mut gltf = Gltf::default();
    let material = |rgba| with(unlit(rgba), json!({ "alphaMode": "BLEND", "doubleSided": true }));
    let red = gltf.place(&Mesh::quad(1.0), material([1.0, 0.0, 0.0, 0.5]), [0.0, 0.0, 0.5], [1.0; 3]);
    let blue = gltf.place(&Mesh::quad(1.0), material([0.0, 0.0, 1.0, 0.5]), [0.0, 0.0, -0.5], [1.0; 3]);
    if moving {
        gltf.animate(red, &[0.0, 1.0], &[[0.0, 0.0, 0.5]; 2]);
        gltf.animate(blue, &[0.0, 1.0], &[[0.0, 0.0, -0.5]; 2]);
    }
    let mut scene = gltf.scene();
    let mut renderer = renderer();
    let mut model = upload(&mut renderer, &mut scene);
    let mut camera = Camera::start(model.center);
    camera.yaw = if red_front { 0.0 } else { 180f32.to_radians() };
    camera.pitch = 0.0;
    camera.frame_round(model.center, model.radius);
    let seen = camera.view(1.0, model.center, model.radius);
    draw(&mut renderer, &mut model, &seen, &PLAIN, 1, (48, 48))
}

#[test]
fn blended_layers_are_drawn_back_to_front() {
    for moving in [false, true] {
        let front = layered(true, moving).at(24, 24);
        let back = layered(false, moving).at(24, 24);
        assert!(front[0] > front[2] + 30, "moving {moving}: red in front shows {front:?}");
        assert!(back[2] > back[0] + 30, "moving {moving}: blue in front shows {back:?}");
        assert!(front[3] > 180 && back[3] > 180);
    }
}

fn sided(double: bool, yaw: f32, scale: [f32; 3], moving: bool) -> usize {
    sided_with(double, yaw, scale, moving, &PLAIN)
}

fn sided_with(double: bool, yaw: f32, scale: [f32; 3], moving: bool, options: &Options) -> usize {
    let mut gltf = Gltf::default();
    let node = gltf.place(&Mesh::quad(1.0), with(color([0.8, 0.8, 0.8, 1.0]), json!({ "doubleSided": double })), [0.0; 3], scale);
    if moving {
        gltf.animate(node, &[0.0, 1.0], &[[0.0; 3]; 2]);
    }
    let mut scene = gltf.scene();
    let mut renderer = renderer();
    let mut model = upload(&mut renderer, &mut scene);
    let mut camera = Camera::start(model.center);
    camera.yaw = yaw.to_radians();
    camera.pitch = 0.0;
    camera.frame_round(model.center, model.radius);
    let seen = camera.view(1.0, model.center, model.radius);
    draw(&mut renderer, &mut model, &seen, options, 1, (32, 32)).covered()
}

#[test]
fn single_sided_faces_hide_from_behind() {
    for moving in [false, true] {
        assert!(sided(false, 0.0, [1.0; 3], moving) > 300, "moving {moving}");
        assert_eq!(sided(false, 180.0, [1.0; 3], moving), 0, "moving {moving}");
        assert!(sided(true, 180.0, [1.0; 3], moving) > 300, "moving {moving}");
    }
}

#[test]
fn inverting_faces_shows_single_sided_faces_from_behind_only() {
    let inverted = Options { invert: true, ..PLAIN };
    for moving in [false, true] {
        assert_eq!(sided_with(false, 0.0, [1.0; 3], moving, &inverted), 0, "moving {moving}");
        assert!(sided_with(false, 180.0, [1.0; 3], moving, &inverted) > 300, "moving {moving}");
        assert_eq!(sided_with(false, 0.0, [-1.0, 1.0, 1.0], moving, &inverted), 0, "moving {moving}: a mirrored face flips like the rest");
        assert!(sided_with(false, 180.0, [-1.0, 1.0, 1.0], moving, &inverted) > 300, "moving {moving}: a mirrored face flips like the rest");
        assert!(sided_with(true, 0.0, [1.0; 3], moving, &inverted) > 300, "moving {moving}: double sided faces still show");
        assert!(sided_with(true, 180.0, [1.0; 3], moving, &inverted) > 300, "moving {moving}");
    }
}

#[test]
fn mirrored_faces_keep_their_front() {
    for moving in [false, true] {
        for scale in [[-1.0, 1.0, 1.0], [1.0, -1.0, 1.0], [-1.0, -1.0, -1.0]] {
            let facing = if scale[2] < 0.0 { 180.0 } else { 0.0 };
            assert!(sided(false, facing, scale, moving) > 300, "moving {moving}, scale {scale:?}: the front is missing");
            assert_eq!(sided(false, facing + 180.0, scale, moving), 0, "moving {moving}, scale {scale:?}: the back shows");
        }
    }
}

fn cube_scaled(scale: [f32; 3], moving: bool, double: bool) -> Shot {
    let mut gltf = Gltf::default();
    let node = gltf.place(&Mesh::cube(1.0), with(color([0.8, 0.8, 0.8, 1.0]), json!({ "doubleSided": double })), [0.0; 3], scale);
    if moving {
        gltf.animate(node, &[0.0, 1.0], &[[0.0; 3]; 2]);
    }
    let mut scene = gltf.scene();
    let mut renderer = renderer();
    let mut model = upload(&mut renderer, &mut scene);
    let view = view(&model, &scene, (48, 48));
    draw(&mut renderer, &mut model, &view, &PLAIN, 1, (48, 48))
}

#[test]
fn mirrored_closed_shapes_look_like_the_original() {
    for (moving, double) in [(false, false), (true, false), (false, true), (true, true)] {
        let plain = cube_scaled([1.0; 3], moving, double);
        for scale in [[-1.0, 1.0, 1.0], [-1.0, -1.0, -1.0]] {
            let mirrored = cube_scaled(scale, moving, double);
            mirrored.save(&format!("mirrored_{moving}_{double}_{}", scale[1]));
            let case = format!("moving {moving}, double sided {double}, scale {scale:?}");
            assert_eq!(mirrored.covered(), plain.covered(), "{case}");
            assert!(mirrored.difference(&plain) < 1.0, "{case}: shaded differently by {}", mirrored.difference(&plain));
        }
    }
}

#[test]
fn material_cells_fit_the_frame_without_overlapping() {
    assert!(cells(0, (100, 100), 0.0).is_empty());
    let one = cells(1, (100, 80), 0.0);
    assert_eq!(one.len(), 1);
    assert_eq!((one[0].left, one[0].top, one[0].side), (10.0, 0.0, 80.0));
    for (count, size, label) in [(10, (128, 128), 10.0), (3, (300, 100), 0.0), (7, (90, 400), 12.0), (4, (100, 100), 0.0), (25, (64, 64), 30.0)] {
        let grid = cells(count, size, label);
        assert_eq!(grid.len(), count);
        for (i, a) in grid.iter().enumerate() {
            assert!(a.side >= 1.0);
            assert!(a.left >= 0.0 && a.top >= 0.0, "{count} {size:?}: cell {i} starts outside");
            if a.side + label < size.1 as f32 {
                assert!(a.left + a.side <= size.0 as f32 && a.top + a.side + label <= size.1 as f32, "{count} {size:?}: cell {i} ends outside");
            }
            for b in &grid[i + 1..] {
                let apart = a.left + a.side <= b.left || b.left + b.side <= a.left || a.top + a.side + label <= b.top || b.top + b.side + label <= a.top;
                assert!(apart, "{count} {size:?}: cells overlap");
            }
        }
    }
    let square = cells(4, (100, 100), 0.0);
    assert!(square.iter().all(|cell| cell.side == 50.0));
    let labelled = cells(4, (100, 100), 10.0);
    assert!(labelled[0].side < 50.0);
    assert!(labelled[2].top >= labelled[0].top + labelled[0].side + 10.0);
}

#[test]
fn material_libraries_draw_one_swatch_per_cell() {
    let mut renderer = renderer();
    let mut scene = open("tex.mtl");
    let mut model = upload(&mut renderer, &mut scene);
    assert_eq!(model.cells, 10);
    let mut camera = Camera::start(model.center);
    camera.frame_round(model.center, model.radius);
    let size = (128, 128);
    let label = 10.0;
    let view = camera.view(1.0, model.center, model.radius);
    let shot = draw(&mut renderer, &mut model, &view, &Options { floor: 0.9, label, ..PLAIN }, 1, size);
    shot.save("cells");
    let grid = cells(model.cells, size, label);
    let inside = |x: u32, y: u32| grid.iter().any(|cell| (x as f32) >= cell.left && (x as f32) < cell.left + cell.side && (y as f32) >= cell.top && (y as f32) < cell.top + cell.side);
    assert!(shot.points().all(|(x, y, pixel)| pixel[3] == 0 || inside(x, y)), "something was drawn outside the cells, such as a floor");
    for (i, cell) in grid.iter().enumerate() {
        let (x, y) = ((cell.left + cell.side / 2.0) as u32, (cell.top + cell.side / 2.0) as u32);
        assert_eq!(shot.alpha(x, y), 255, "cell {i} is empty in the middle");
        let under = (cell.top + cell.side + label / 2.0) as u32;
        assert_eq!(shot.alpha(x, under), 0, "cell {i} has something in its label strip");
    }
    let unlabelled = draw(&mut renderer, &mut model, &view, &PLAIN, 1, size);
    let wide_labels = draw(&mut renderer, &mut model, &view, &Options { label: 40.0, ..PLAIN }, 1, size);
    assert!(cells(model.cells, size, 40.0)[0].side < grid[0].side);
    assert!(unlabelled.covered() >= shot.covered() && wide_labels.covered() < shot.covered());
}

#[test]
fn animation_times_move_the_right_parts() {
    let mut renderer = renderer();
    let mut scene = open("moving.glb");
    let mut model = upload(&mut renderer, &mut scene);
    let size = (128, 72);
    let mut camera = Camera::start(model.center);
    camera.yaw = 0.0;
    camera.pitch = 10f32.to_radians();
    camera.frame(&scene.outline, model.center, size.0 as f32 / size.1 as f32);
    let view = camera.view(size.0 as f32 / size.1 as f32, model.center, model.radius);
    let rest = draw(&mut renderer, &mut model, &view, &PLAIN, 1, size);
    rest.save("moving_rest");
    let names: Vec<&str> = scene.rig.clips.iter().map(|clip| clip.name.as_str()).collect();
    assert_eq!(names, ["ArmatureAction", "CubeAction", "IcosphereAction"]);
    let mut middles = Vec::new();
    for (clip, name) in names.iter().enumerate() {
        let duration = scene.rig.clips[clip].duration;
        model.pose(&renderer.gpu, &scene, Some((clip, duration * 0.4))).unwrap();
        model.refresh_shadows();
        renderer.draw_shadows(&mut model, usize::MAX).unwrap();
        let posed = draw(&mut renderer, &mut model, &view, &PLAIN, 1, size);
        posed.save(&format!("moving_{clip}"));
        let changed: Vec<(u32, u32)> = posed.points().zip(rest.points()).filter(|((_, _, a), (_, _, b))| (0..4).any(|c| a[c].abs_diff(b[c]) > 24)).map(|((x, y, _), _)| (x, y)).collect();
        assert!(changed.len() > 30, "{name}: only {} pixels changed", changed.len());
        middles.push(changed.iter().map(|(x, _)| *x as f32).sum::<f32>() / changed.len() as f32);
        model.pose(&renderer.gpu, &scene, Some((clip, duration * 0.4))).unwrap();
        assert!(draw(&mut renderer, &mut model, &view, &PLAIN, 1, size) == posed, "{name}: the same time drew differently");
        model.pose(&renderer.gpu, &scene, None).unwrap();
        model.refresh_shadows();
        renderer.draw_shadows(&mut model, usize::MAX).unwrap();
    }
    let third = size.0 as f32 / 3.0;
    assert!(middles[0] > third && middles[0] < third * 2.0, "the armature moved off centre: {}", middles[0]);
    assert!(middles[1] > third * 2.0, "the cube moved the wrong side: {}", middles[1]);
    assert!(middles[2] < third, "the icosphere moved the wrong side: {}", middles[2]);
    assert!(draw(&mut renderer, &mut model, &view, &PLAIN, 1, size) == rest, "the rest pose did not come back");
}

#[test]
fn flipbooks_step_through_their_frames() {
    let mut renderer = renderer();
    let mut scene = open("pack/assets/minecraft/blockstates/lamp.json");
    let mut model = upload(&mut renderer, &mut scene);
    assert!(model.flips());
    let frames = scene.materials.iter().find(|material| material.flipbook.len() > 1).unwrap().flipbook.clone();
    let total: f32 = frames.iter().map(|(_, seconds)| seconds).sum();
    let view = view(&model, &scene, (64, 64));
    let first = draw(&mut renderer, &mut model, &view, &PLAIN, 1, (64, 64));
    assert!(!model.flip(&renderer.gpu, 0.0).unwrap(), "the first frame is already showing");
    assert!(!model.flip(&renderer.gpu, frames[0].1 * 0.5).unwrap());
    assert!(model.flip(&renderer.gpu, frames[0].1 + 0.01).unwrap());
    assert!(!model.flip(&renderer.gpu, frames[0].1 + 0.02).unwrap());
    let second = draw(&mut renderer, &mut model, &view, &PLAIN, 1, (64, 64));
    first.save("flip_0");
    second.save("flip_1");
    assert!(second.changed(&first, 24) > 100, "the second frame looks the same");
    assert!(second.covered() == first.covered());
    assert!(model.flip(&renderer.gpu, total + 0.01).unwrap(), "the animation does not loop");
    assert!(draw(&mut renderer, &mut model, &view, &PLAIN, 1, (64, 64)) == first);
    assert!(!model.flip(&renderer.gpu, total * 3.0 + 0.01).unwrap());
}

#[test]
fn interpolated_flipbooks_blend_into_the_next_frame_each_tick() {
    let (red, green) = ([200u8, 40, 0, 255], [40u8, 200, 100, 255]);
    let strip: Vec<u8> = [red, green].iter().flat_map(|color| color.repeat(16 * 16)).collect();
    let mut quad = Mesh::quad(1.0);
    quad.uvs.iter_mut().for_each(|uv| uv[1] *= 0.5);
    let mut renderer = renderer();
    for interpolate in [true, false] {
        let mut gltf = Gltf::default();
        let texture = gltf.image(&strip, 16, 32);
        let flipbook = json!({ "frames": [[0.0, 0.0, 0.2], [0.0, 0.5, 0.1]], "interpolate": interpolate });
        let material = json!({ "pbrMetallicRoughness": { "baseColorTexture": { "index": texture } }, "extensions": { "KHR_materials_unlit": {}, "FOCUSVIEWER_flipbook": flipbook } });
        gltf.place(&quad, material, [0.0; 3], [1.0; 3]);
        let mut scene = gltf.scene();
        let mut model = upload(&mut renderer, &mut scene);
        let view = view(&model, &scene, (64, 64));
        let mut shown = (0, 0.0);
        for (tick, from, to, part) in [(0, red, green, 0.0), (1, red, green, 0.25), (3, red, green, 0.75), (4, green, red, 0.0), (5, green, red, 0.5), (6, red, green, 0.0)] {
            let now = (i32::from(from == green), if interpolate { part } else { 0.0 });
            assert_eq!(model.flip(&renderer.gpu, tick as f32 / 20.0 + 0.01).unwrap(), now != shown, "tick {tick}");
            assert!(!model.flip(&renderer.gpu, tick as f32 / 20.0 + 0.04).unwrap(), "tick {tick} changed part way through");
            shown = now;
            let seen = draw(&mut renderer, &mut model, &view, &PLAIN, 1, (64, 64)).at(32, 32);
            for channel in 0..3 {
                let expected = from[channel] as f32 + (to[channel] as f32 - from[channel] as f32) * now.1;
                assert!((seen[channel] as f32 - expected).abs() <= 1.5, "tick {tick}, channel {channel}: {seen:?}, expected {expected}");
            }
        }
    }
}

#[test]
fn still_textures_never_flip() {
    let mut renderer = renderer();
    let mut scene = open("still.glb");
    let mut model = upload(&mut renderer, &mut scene);
    assert!(!model.flips());
    for time in [0.0, 0.5, 10.0] {
        assert!(!model.flip(&renderer.gpu, time).unwrap());
    }
}

fn thumb(scene: &mut Scene, size: u32) -> Shot {
    let mut renderer = renderer();
    Shot::new(size, size, thumbnail(&mut renderer, scene, size).unwrap())
}

#[test]
fn thumbnails_are_transparent_centred_and_full() {
    for name in ["still.glb", "pillar.glb", "moving.glb", "cutout.glb", "tex.mtl", "pack/assets/minecraft/blockstates/lamp.json"] {
        let shot = thumb(&mut open(name), 64);
        shot.save(&format!("thumb_{}", name.replace('/', "_")));
        for (x, y) in [(0, 0), (63, 0), (0, 63), (63, 63)] {
            assert_eq!(shot.alpha(x, y), 0, "{name}: corner ({x}, {y}) is not clear");
        }
        assert!(shot.points().all(|(_, _, pixel)| pixel[3] > 0 || pixel[..3] == [0, 0, 0]), "{name}: a clear pixel has colour");
        let (left, top, right, bottom) = shot.bounds(|pixel| pixel[3] > 0).unwrap();
        let (wide, tall) = (right - left + 1, bottom - top + 1);
        let fill = wide.max(tall) as f32 / 64.0;
        let middle = ((left + right) as f32 / 2.0, (top + bottom) as f32 / 2.0);
        assert!(fill > if name == "tex.mtl" { 0.6 } else { 0.85 }, "{name}: fills only {fill}");
        assert!((middle.0 - 31.5).abs() < 4.0 && (middle.1 - 31.5).abs() < 4.0, "{name}: centred on {middle:?}");
    }
}

#[test]
fn thumbnails_are_bgra_with_no_floor() {
    let mut gltf = Gltf::default();
    gltf.place(&Mesh::cube(1.0), unlit([1.0, 0.0, 0.0, 1.0]), [0.0; 3], [1.0, 2.0, 1.0]);
    let shot = thumb(&mut gltf.scene(), 48);
    let bgra = &shot.bgra[((24 * 48 + 24) * 4) as usize..][..4];
    assert_eq!(bgra, [0, 0, 255, 255]);
    assert!(shot.count(|pixel| pixel[3] > 20 && pixel[0] < pixel[3] / 2) == 0, "a shadow or dark border was drawn");
}

#[test]
fn thumbnails_repeat_exactly() {
    assert!(thumb(&mut open("still.glb"), 48) == thumb(&mut open("still.glb"), 48));
}

#[test]
fn skinned_models_deform_with_their_joints() {
    let mut renderer = renderer();
    let mut scene = open("skin.dae");
    let mut model = upload(&mut renderer, &mut scene);
    let view = view(&model, &scene, (64, 64));
    let rest = draw(&mut renderer, &mut model, &view, &PLAIN, 1, (64, 64));
    let duration = scene.rig.clips[0].duration;
    model.pose(&renderer.gpu, &scene, Some((0, duration * 0.5))).unwrap();
    let bent = draw(&mut renderer, &mut model, &view, &PLAIN, 1, (64, 64));
    rest.save("skin_rest");
    bent.save("skin_bent");
    assert!(bent.changed(&rest, 24) > 50, "the skin did not move");
}

#[test]
fn double_sided_backs_are_shaded_like_fronts() {
    let shot = |double: bool, turned: bool| {
        let mut gltf = Gltf::default();
        let material = gltf.material(with(color([0.8, 0.8, 0.8, 1.0]), json!({ "doubleSided": double })));
        let mesh = gltf.mesh(&Mesh::quad(1.0), material);
        gltf.node(json!({ "mesh": mesh, "rotation": if turned { [0.0, 1.0, 0.0, 0.0] } else { [0.0, 0.0, 0.0, 1.0] } }));
        let mut scene = gltf.scene();
        let mut renderer = renderer();
        let mut model = upload(&mut renderer, &mut scene);
        let mut camera = Camera::start(model.center);
        camera.yaw = 180f32.to_radians();
        camera.pitch = 0.0;
        camera.frame_round(model.center, model.radius);
        let seen = camera.view(1.0, model.center, model.radius);
        draw(&mut renderer, &mut model, &seen, &PLAIN, 1, (32, 32))
    };
    let back = shot(true, false);
    let front = shot(false, true);
    assert!(back.covered() > 300);
    assert!(back.difference(&front) < 1.0, "the back of a double sided face is shaded differently by {}", back.difference(&front));
}

#[test]
fn picking_finds_the_surface_under_the_cursor() {
    let mut gltf = Gltf::default();
    gltf.place(&Mesh::cube(1.0), color([0.8, 0.8, 0.8, 1.0]), [0.0; 3], [1.0; 3]);
    let mut scene = gltf.scene();
    let mut renderer = renderer();
    let model = upload(&mut renderer, &mut scene);
    let mut camera = Camera::start(model.center);
    camera.yaw = 0.0;
    camera.pitch = 0.0;
    camera.frame_round(model.center, model.radius);
    let seen = camera.view(1.0, model.center, model.radius);
    let hit = renderer.pick(&model, &seen, Vec2::new(31.5, 31.5), (64, 64)).unwrap().expect("the middle of the cube was missed");
    assert!((hit.z - 1.0).abs() < 0.02 && hit.x.abs() < 0.05 && hit.y.abs() < 0.05, "picked {hit}");
    let side = renderer.pick(&model, &seen, Vec2::new(40.0, 31.5), (64, 64)).unwrap().unwrap();
    assert!(side.x > 0.1 && (side.z - 1.0).abs() < 0.02, "picked {side}");
    assert!(renderer.pick(&model, &seen, Vec2::new(1.0, 1.0), (64, 64)).unwrap().is_none());
}

#[test]
fn lines_and_points_are_drawn_flat() {
    let square = Mesh { positions: vec![[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [1.0, 1.0, 0.0], [-1.0, 1.0, 0.0]], indices: vec![0, 1, 2, 3], ..Mesh::default() };
    for (mode, least) in [(2, 100), (0, 4)] {
        let mut gltf = Gltf::default();
        let material = gltf.material(color([1.0, 0.0, 0.0, 1.0]));
        let mesh = gltf.mesh_as(&square, material, mode);
        gltf.node(json!({ "mesh": mesh }));
        let mut scene = gltf.scene();
        let mut renderer = renderer();
        let mut model = upload(&mut renderer, &mut scene);
        let mut camera = Camera::start(model.center);
        camera.yaw = 0.0;
        camera.pitch = 0.0;
        camera.frame_round(model.center, model.radius);
        let seen = camera.view(1.0, model.center, model.radius);
        let shot = draw(&mut renderer, &mut model, &seen, &Options { floor: 0.9, ..PLAIN }, 1, (64, 64));
        shot.save(&format!("lines_{mode}"));
        let drawn: Vec<[u8; 4]> = shot.points().map(|(_, _, pixel)| pixel).filter(|pixel| pixel[3] > 0).collect();
        assert!(drawn.len() >= least, "mode {mode}: only {} pixels drawn", drawn.len());
        let shaded: Vec<&[u8; 4]> = drawn.iter().filter(|pixel| !(pixel[1] == 0 && pixel[2] == 0 && pixel[0] >= 254)).collect();
        assert!(shaded.is_empty(), "mode {mode}: the colour is shaded {shaded:?}");
        assert_eq!(shot.alpha(32, 32), 0, "mode {mode}: the middle is filled in");
    }
}

#[test]
fn blended_textures_keep_their_solid_parts_solid() {
    let (width, height) = (8, 8);
    let rgba: Vec<u8> = (0..width * height).flat_map(|i| [255, 0, 0, if i % width < width / 2 { 255 } else { 128 }]).collect();
    let mut gltf = Gltf::default();
    let texture = gltf.image(&rgba, width, height);
    let material = with(unlit([1.0, 1.0, 1.0, 1.0]), json!({ "alphaMode": "BLEND", "pbrMetallicRoughness": { "baseColorTexture": { "index": texture } } }));
    gltf.place(&Mesh::quad(1.0), material, [0.0, 0.0, 0.5], [1.0; 3]);
    gltf.place(&Mesh::quad(1.0), unlit([0.0, 0.0, 1.0, 1.0]), [0.0, 0.0, -0.5], [1.0; 3]);
    let mut scene = gltf.scene();
    let mut renderer = renderer();
    let mut model = upload(&mut renderer, &mut scene);
    let mut camera = Camera::start(model.center);
    camera.yaw = 0.0;
    camera.pitch = 0.0;
    camera.frame_round(model.center, model.radius);
    let seen = camera.view(1.0, model.center, model.radius);
    let shot = draw(&mut renderer, &mut model, &seen, &PLAIN, 1, (48, 48));
    shot.save("blend_texture");
    let solid = shot.at(19, 24);
    let clear = shot.at(29, 24);
    assert!(solid[0] > 240 && solid[2] < 10 && solid[3] == 255, "the solid half shows {solid:?}");
    assert!(clear[0] > 100 && clear[2] > 60 && clear[3] == 255, "the see-through half shows {clear:?}");
}

#[test]
fn the_software_device_reads_back_what_was_drawn() {
    use windows::Win32::Graphics::Direct3D11::D3D11_BIND_RENDER_TARGET;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    let gpu = focusviewer::gpu::Gpu::software().unwrap();
    assert!(gpu.software);
    let texture = gpu.target(5, 3, DXGI_FORMAT_B8G8R8A8_UNORM, 1, D3D11_BIND_RENDER_TARGET).unwrap();
    let view = gpu.render_view(&texture).unwrap();
    unsafe { gpu.context.ClearRenderTargetView(&view, &[1.0, 0.5, 0.0, 1.0]) };
    let bytes = gpu.read(&texture).unwrap();
    assert_eq!(bytes.len(), 5 * 3 * 4);
    assert!(bytes.chunks(4).all(|pixel| pixel == [0, 128, 255, 255]), "{:?}", &bytes[..4]);
    assert_eq!(focusviewer::gpu::bytes_of(&[1u32, 2]), [1, 0, 0, 0, 2, 0, 0, 0]);
}

#[test]
fn every_way_of_storing_triangles_draws_the_same() {
    let smooth = Mesh::sphere(1.0, 300, 240);
    let mut scattered = Mesh::sphere(1.0, 300, 240);
    let rows: Vec<[u32; 3]> = scattered.indices.as_chunks::<3>().0.to_vec();
    let half = rows.len() / 2;
    scattered.indices = (0..half).flat_map(|at| [rows[at], rows[rows.len() - 1 - at]]).flatten().collect();
    let shot = |mesh: &Mesh, alpha: &str| {
        let mut gltf = Gltf::default();
        gltf.place(&Mesh::cube(0.4), json!({ "pbrMetallicRoughness": { "baseColorFactor": [1, 0, 0, 1] } }), [-1.6, 0.0, 0.0], [1.0; 3]);
        gltf.place(mesh, json!({ "alphaMode": alpha, "pbrMetallicRoughness": { "baseColorFactor": [0, 0, 1, 0.5] } }), [0.0; 3], [1.0; 3]);
        gltf.place(&Mesh::cube(0.4), json!({ "pbrMetallicRoughness": { "baseColorFactor": [0, 1, 0, 1] } }), [1.6, 0.0, 0.0], [1.0; 3]);
        let mut scene = gltf.scene();
        let spans: Vec<Span> = scene.batches.iter().flat_map(|batch| batch.spans.clone()).collect();
        let mut renderer = renderer();
        let mut model = upload(&mut renderer, &mut scene);
        let view = view(&model, &scene, SIZE);
        (spans, draw(&mut renderer, &mut model, &view, &PLAIN, 1, SIZE), draw(&mut renderer, &mut model, &view, &wired(Wire::Front), 1, SIZE))
    };
    for alpha in ["OPAQUE", "BLEND"] {
        let (narrow, plain, wires) = shot(&smooth, alpha);
        let (wide, scattered, scattered_wires) = shot(&scattered, alpha);
        assert!(narrow.len() == 4 && narrow.iter().all(|span| !span.wide), "{narrow:?}");
        assert!(wide.len() == 3 && wide.iter().filter(|span| span.wide).count() == 1, "{wide:?}");
        plain.save(&format!("spans_{alpha}"));
        assert!([[255, 0, 0], [0, 255, 0]].iter().all(|cube| plain.count(|pixel| (0..3).all(|c| (pixel[c] > 60) == (cube[c] > 0))) > 40), "{alpha}: both cubes show");
        assert!(plain.changed(&scattered, 2) == 0 && wires.changed(&scattered_wires, 2) == 0, "{alpha}: {} {}", plain.changed(&scattered, 2), wires.changed(&scattered_wires, 2));
    }
}

#[test]
fn textures_sent_to_the_graphics_card_while_loading_look_the_same() {
    let mut gltf = Gltf::default();
    for (at, size) in [16, 200].into_iter().enumerate() {
        let texture = gltf.image(&checks(size, [220, 40, 90]), size, size);
        gltf.place(&Mesh::quad(1.0), textured(texture), [at as f32 * 2.0 - 1.0, 0.0, 0.0], [1.0; 3]);
    }
    let made = std::env::temp_dir().join(format!("focusviewer-test-early-{}.gltf", std::process::id()));
    std::fs::write(&made, gltf.bytes()).unwrap();
    for (path, kept) in [(models().join("cutout.glb"), None), (models().join("tex.obj"), None), (models().join("pack/assets/minecraft/models/block/lamp.json"), None), (made.clone(), Some(1))] {
        let name = path.display();
        let shot = |early: bool| {
            let mut renderer = renderer();
            let device = renderer.gpu.device.clone();
            let give = || Some(device.clone());
            let mut scene = Scene::open_as(&path, Load { device: if early { Some(&give) } else { None }, ..Default::default() }).unwrap();
            if let Some(kept) = kept {
                assert_eq!(scene.images.iter().flatten().count(), if early { kept } else { 2 }, "{name}");
            }
            let mut model = upload(&mut renderer, &mut scene);
            let view = view(&model, &scene, SIZE);
            draw(&mut renderer, &mut model, &view, &PLAIN, 1, SIZE)
        };
        assert!(shot(true) == shot(false), "{name}");
    }
    std::fs::remove_file(made).unwrap();
}

fn checks(size: u32, color: [u8; 3]) -> Vec<u8> {
    let texel = |at: u32| if (at % size + at / size).is_multiple_of(2) { color } else { color.map(|value| value / 2) };
    (0..size * size).flat_map(|at| texel(at).into_iter().chain([255])).collect()
}

fn textured(texture: usize) -> serde_json::Value {
    with(unlit([1.0; 4]), json!({ "pbrMetallicRoughness": { "baseColorTexture": { "index": texture } } }))
}

fn flat_on(gltf: &Gltf, size: (u32, u32)) -> Shot {
    let mut scene = gltf.scene();
    let mut renderer = renderer();
    let mut model = upload(&mut renderer, &mut scene);
    let mut camera = Camera::start(model.center);
    (camera.yaw, camera.pitch) = (0.0, 0.0);
    camera.frame_round(model.center, model.radius);
    let seen = camera.view(size.0 as f32 / size.1 as f32, model.center, model.radius);
    draw(&mut renderer, &mut model, &seen, &PLAIN, 1, size)
}

#[test]
fn many_small_textures_each_show_on_their_own_model() {
    let color = |at: usize| [[230, 30, 30], [30, 230, 30], [30, 30, 230], [230, 230, 30], [30, 230, 230]][at % 5];
    let mut gltf = Gltf::default();
    for at in 0..10 {
        let size = [16, 16, 32][at % 3];
        let texture = gltf.image(&[color(at)[0], color(at)[1], color(at)[2], 255].repeat((size * size) as usize), size, size);
        gltf.place(&Mesh::quad(0.5), textured(texture), [at as f32 - 4.5, 0.0, 0.0], [1.0; 3]);
    }
    let shot = flat_on(&gltf, (240, 60));
    shot.save("small_textures");
    let (left, _, right, _) = shot.bounds(|pixel| pixel[3] == 255).unwrap();
    let step = (right - left) as f32 / 10.0;
    for at in 0..10 {
        let pixel = shot.at(left + (step * (at as f32 + 0.5)) as u32, 30);
        assert!((0..3).all(|c| pixel[c].abs_diff(color(at)[c]) <= 2), "{at}: {pixel:?} is not {:?}", color(at));
    }
}

#[test]
fn surface_maps_look_the_same_when_only_some_channels_are_kept() {
    let size = 32;
    let maps: Vec<u8> = (0..size * size).flat_map(|at| [(at % size * 8) as u8, (at / size * 8) as u8, if at % 7 < 3 { 255 } else { 0 }, 255]).collect();
    for slot in ["metallicRoughnessTexture", "occlusionTexture"] {
        let shot = |shared: bool| {
            let mut gltf = Gltf::default();
            let texture = gltf.image(&maps, size, size);
            let mut material = json!({ "pbrMetallicRoughness": { "baseColorFactor": [0.8, 0.7, 0.6, 1.0] } });
            if slot == "occlusionTexture" {
                material[slot] = json!({ "index": texture });
            } else {
                material["pbrMetallicRoughness"][slot] = json!({ "index": texture });
            }
            gltf.place(&Mesh::cube(1.0), material, [0.0; 3], [1.0; 3]);
            if shared {
                gltf.material(json!({ "normalTexture": { "index": texture } }));
            }
            let mut scene = gltf.scene();
            assert_eq!(scene.textures[0].channels == Channels::All, shared, "{slot}");
            let mut renderer = renderer();
            let mut model = upload(&mut renderer, &mut scene);
            let view = view(&model, &scene, SIZE);
            draw(&mut renderer, &mut model, &view, &PLAIN, 1, SIZE)
        };
        let (part, whole) = (shot(false), shot(true));
        part.save(&format!("channels_{slot}"));
        assert!(part.covered() > 500 && part.changed(&whole, 1) == 0, "{slot}: {} pixels differ", part.changed(&whole, 1));
    }
}

#[test]
fn drawing_again_after_resting_looks_the_same() {
    let mut renderer = renderer();
    let mut scene = open("still.glb");
    let mut model = upload(&mut renderer, &mut scene);
    let view = view(&model, &scene, SIZE);
    let first = draw(&mut renderer, &mut model, &view, &PLAIN, 1, SIZE);
    renderer.rest();
    assert!(Shot::new(SIZE.0, SIZE.1, renderer.capture(None).unwrap()) == first);
    assert!(draw(&mut renderer, &mut model, &view, &PLAIN, 1, SIZE) == first);
}

#[test]
fn turning_a_large_see_through_model_sorts_it_again() {
    let mut gltf = Gltf::default();
    gltf.place(&Mesh::sphere(1.0, 300, 240), with(color([0.2, 0.4, 0.9, 0.5]), json!({ "alphaMode": "BLEND", "doubleSided": true })), [0.0; 3], [1.0; 3]);
    gltf.place(&Mesh::cube(0.4), with(color([0.9, 0.2, 0.1, 0.5]), json!({ "alphaMode": "BLEND", "doubleSided": true })), [0.8, 0.0, 0.0], [1.0; 3]);
    let looks = |yaws: &[f32]| {
        let mut scene = gltf.scene();
        let mut renderer = renderer();
        let mut model = upload(&mut renderer, &mut scene);
        let mut shot = None;
        for yaw in yaws {
            let seen = camera(&model, &scene, *yaw, 0.2, 4.0 / 3.0).view(4.0 / 3.0, model.center, model.radius);
            shot = Some(draw(&mut renderer, &mut model, &seen, &PLAIN, 1, SIZE));
        }
        shot.unwrap()
    };
    let (fresh, turned) = (looks(&[2.5]), looks(&[0.0, 1.0, 2.5]));
    fresh.save("sorted_again");
    assert!(fresh.covered() > 500 && fresh.changed(&turned, 1) == 0, "{} pixels differ", fresh.changed(&turned, 1));
}

#[test]
fn texture_coordinates_look_the_same_in_either_size() {
    let shot = |nudge: f32| {
        let mut gltf = Gltf::default();
        let texture = gltf.image(&checks(16, [40, 200, 120]), 16, 16);
        let mut mesh = Mesh::cube(1.0);
        mesh.uvs[0][0] += nudge;
        gltf.place(&mesh, textured(texture), [0.0; 3], [1.0; 3]);
        let mut scene = gltf.scene();
        let halved = scene.pieces[0].uvs.is_empty();
        let mut renderer = renderer();
        let mut model = upload(&mut renderer, &mut scene);
        let view = view(&model, &scene, SIZE);
        (halved, draw(&mut renderer, &mut model, &view, &PLAIN, 1, SIZE))
    };
    let ((small, half), (large, whole)) = (shot(0.0), shot(1e-7));
    assert!(small && !large);
    assert!(half.covered() > 500 && half.changed(&whole, 1) == 0, "{} pixels differ", half.changed(&whole, 1));
}
