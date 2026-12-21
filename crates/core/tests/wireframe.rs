mod render_kit;

use focusviewer::camera::Camera;
use focusviewer::render::{Options, Wire, Wireframe};
use render_kit::*;

const SIZE: (u32, u32) = (96, 96);

fn grey_cube() -> Gltf {
    let mut gltf = Gltf::default();
    gltf.place(&Mesh::cube(1.0), color([0.6, 0.6, 0.6, 1.0]), [0.0, 0.0, 0.0], [1.0; 3]);
    gltf
}

fn cube_shot(options: &Options) -> Shot {
    let mut renderer = renderer();
    let mut scene = grey_cube().scene();
    let mut model = upload(&mut renderer, &mut scene);
    let view = view(&model, &scene, SIZE);
    draw(&mut renderer, &mut model, &view, options, 1, SIZE)
}

#[test]
fn without_a_wireframe_no_lines_are_drawn() {
    let shot = cube_shot(&PLAIN);
    assert_eq!(shot.count(wire_green), 0);
}

#[test]
fn through_shows_hidden_edges_that_front_hides() {
    let through = cube_shot(&wired(Wire::Through));
    let front = cube_shot(&wired(Wire::Front));
    let alone = cube_shot(&wired(Wire::Alone));
    through.save("wire_through");
    front.save("wire_front");
    alone.save("wire_alone");
    let (through_lines, front_lines, alone_lines) = (through.count(wire_green), front.count(wire_green), alone.count(wire_green));
    assert!(front_lines > 100, "front drew {front_lines} line pixels");
    assert!(through_lines as f32 > front_lines as f32 * 1.2, "through {through_lines}, front {front_lines}");
    assert!((alone_lines as f32 - through_lines as f32).abs() < through_lines as f32 * 0.15, "alone {alone_lines}, through {through_lines}");
    let hidden = through.points().zip(front.points()).filter(|((_, _, a), (_, _, b))| wire_green(*a) && !wire_green(*b)).count();
    assert!(hidden > 50, "only {hidden} hidden edge pixels");
}

#[test]
fn front_and_through_keep_the_surfaces() {
    let plain = cube_shot(&PLAIN);
    for wire in [Wire::Front, Wire::Through] {
        let shot = cube_shot(&wired(wire));
        assert_eq!(shot.covered(), plain.covered(), "{wire:?}");
        let (x, y) = plain.centroid(|pixel| pixel[3] == 255);
        let middle = plain.at(x as u32, y as u32);
        assert!(middle[0].abs_diff(middle[1]) < 12, "{wire:?}: the surface is tinted {middle:?}");
    }
}

#[test]
fn alone_draws_only_lines_and_no_floor() {
    let options = Options { floor: 0.9, ..wired(Wire::Alone) };
    let shot = cube_shot(&options);
    let covered: Vec<[u8; 4]> = shot.points().map(|(_, _, pixel)| pixel).filter(|pixel| pixel[3] > 8).collect();
    assert!(covered.len() > 100);
    assert!(covered.iter().all(|pixel| pixel[1] >= pixel[0] && pixel[1] >= pixel[2]), "a pixel that is not a line was drawn");
    let plain = cube_shot(&PLAIN);
    let (x, y) = plain.centroid(|pixel| pixel[3] == 255);
    let face_middle = (x as u32 - 4..x as u32 + 4).flat_map(|x| (y as u32 - 4..y as u32 + 4).map(move |y| (x, y)));
    let inside: Vec<u8> = face_middle.map(|(x, y)| shot.alpha(x, y)).collect();
    assert!(inside.iter().filter(|alpha| **alpha > 0).count() < inside.len() / 2, "the faces are filled in");
    let (_, _, _, bottom) = plain.bounds(|pixel| pixel[3] > 0).unwrap();
    let below = (bottom + 2..SIZE.1).flat_map(|y| (0..SIZE.0).map(move |x| (x, y)));
    assert!(below.into_iter().all(|(x, y)| shot.alpha(x, y) == 0), "something was drawn under the model");
}

#[test]
fn the_wire_colour_follows_the_option() {
    let red = cube_shot(&Options { wireframe: Some(Wireframe { color: [1.0, 0.0, 0.0], wire: Wire::Alone }), ..PLAIN });
    let blue = cube_shot(&Options { wireframe: Some(Wireframe { color: [0.0, 0.0, 1.0], wire: Wire::Alone }), ..PLAIN });
    let reddish = |pixel: [u8; 4]| pixel[3] > 64 && pixel[0] > pixel[2] + 64;
    let bluish = |pixel: [u8; 4]| pixel[3] > 64 && pixel[2] > pixel[0] + 64;
    assert!(red.count(reddish) > 100 && red.count(bluish) == 0);
    assert!(blue.count(bluish) > 100 && blue.count(reddish) == 0);
    assert_eq!(red.count(reddish), blue.count(bluish));
}

fn sphere_far_away(wire: Wire, around: u32) -> Shot {
    let mut gltf = Gltf::default();
    gltf.place(&Mesh::sphere(1.0, around, around / 2), color([0.6, 0.6, 0.6, 1.0]), [0.0; 3], [1.0; 3]);
    let mut scene = gltf.scene();
    let mut renderer = renderer();
    let mut model = upload(&mut renderer, &mut scene);
    let mut camera = Camera::start(model.center);
    camera.frame_round(model.center, model.radius);
    camera.distance *= 2.5;
    let view = camera.view(1.0, model.center, model.radius);
    draw(&mut renderer, &mut model, &view, &wired(wire), 1, SIZE)
}

fn mean_alpha(shot: &Shot) -> f32 {
    let lines: Vec<u8> = shot.points().map(|(_, _, pixel)| pixel[3]).filter(|alpha| *alpha > 0).collect();
    lines.iter().map(|alpha| *alpha as f32).sum::<f32>() / lines.len() as f32
}

#[test]
fn dense_distant_meshes_fade_instead_of_turning_solid() {
    let through = sphere_far_away(Wire::Through, 96);
    through.save("wire_dense");
    let inside: Vec<[u8; 4]> = through.points().filter(|(_, _, pixel)| pixel[3] == 255).map(|(_, _, pixel)| pixel).collect();
    let solid = inside.iter().filter(|pixel| pixel[1] > 200 && pixel[0] < 80).count() as f32 / inside.len() as f32;
    assert!(solid < 0.2, "{:.0}% of the dense sphere is solid line colour", solid * 100.0);
    let tint = inside.iter().map(|pixel| pixel[1] as f32 - (pixel[0] as f32 + pixel[2] as f32) / 2.0).sum::<f32>() / inside.len() as f32;
    assert!(tint < 160.0, "the dense sphere is tinted {tint} towards the line colour");
    let dense = mean_alpha(&sphere_far_away(Wire::Alone, 96));
    assert!(dense < 180.0, "dense lines alone average alpha {dense}");
    let near = cube_shot(&wired(Wire::Alone));
    assert!(near.count(|pixel| pixel[3] >= 250) > 50, "lines on a large shape are not drawn at full strength");
    assert!(mean_alpha(&near) > dense);
}

#[test]
fn wireframes_stay_inside_their_material_cells() {
    let mut renderer = renderer();
    let mut scene = open("tex.mtl");
    let mut model = upload(&mut renderer, &mut scene);
    assert!(model.cells > 0);
    let mut camera = Camera::start(model.center);
    camera.frame_round(model.center, model.radius);
    let view = camera.view(1.0, model.center, model.radius);
    let size = (128, 128);
    let options = Options { label: 10.0, ..wired(Wire::Through) };
    let shot = draw(&mut renderer, &mut model, &view, &options, 1, size);
    shot.save("wire_cells");
    let cells = focusviewer::render::cells(model.cells, size, 10.0);
    let inside = |x: u32, y: u32| cells.iter().any(|cell| (x as f32) >= cell.left && (x as f32) < cell.left + cell.side && (y as f32) >= cell.top && (y as f32) < cell.top + cell.side);
    assert!(shot.points().all(|(x, y, pixel)| pixel[3] == 0 || inside(x, y)), "lines were drawn outside the cells");
    for cell in &cells {
        let lines = shot.points().filter(|(x, y, pixel)| wire_green(*pixel) && (*x as f32) >= cell.left && (*x as f32) < cell.left + cell.side && (*y as f32) >= cell.top && (*y as f32) < cell.top + cell.side).count();
        assert!(lines > 0, "a cell has no lines");
    }
}
