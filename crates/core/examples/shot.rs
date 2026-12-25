use anyhow::{Context, Result};
use focusviewer::camera::Camera;
use focusviewer::gpu::Gpu;
use focusviewer::image::encode_png;
use focusviewer::render::{Background, Model, Options, Quality, Renderer, Wire, Wireframe, thumbnail};
use focusviewer::scene::{Load, Scene};
use std::time::Instant;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().position(|arg| arg == name).and_then(|at| args.get(at + 1));
    let number = |name: &str, default: f32| flag(name).map_or(default, |value| value.parse().unwrap());
    let (width, height) = (number("--width", 900.0) as u32, number("--height", 700.0) as u32);
    let start = Instant::now();
    let lap = |label: &str| println!("{:7.1} ms {label}", start.elapsed().as_secs_f64() * 1000.0);
    let mut renderer = Renderer::new(if args.iter().any(|arg| arg == "--warp") { Gpu::software()? } else { Gpu::hardware()? })?;
    lap("device");
    if args.iter().any(|arg| arg == "--explorer") {
        let mut scene = Scene::open_thumbnail(args[0].as_ref(), width)?;
        let pixels = thumbnail(&mut renderer, &mut scene, width)?;
        for problem in &scene.problems {
            println!("problem: {problem}");
        }
        return save(&pixels, args.get(1).context("no output path")?, width, width);
    }
    let device = renderer.gpu.device.clone();
    let mut scene = Scene::open_as(args[0].as_ref(), Load { swatches: args.iter().any(|arg| arg == "--materials"), device: Some(&|| Some(device.clone())), ..Default::default() })?;
    lap("scene");
    let thumbnail = args.iter().any(|arg| arg == "--thumbnail");
    let quality = if thumbnail { Quality::thumbnail(scene.triangles, width) } else { Quality::viewer(scene.triangles) };
    let mut model = Model::upload(&renderer.gpu, &mut scene, &quality)?;
    lap("upload");
    if let Some(time) = flag("--time") {
        if !scene.rig.clips.is_empty() {
            model.pose(&renderer.gpu, &scene, Some((number("--clip", 0.0) as usize, time.parse()?)))?;
        }
        model.flip(&renderer.gpu, time.parse()?)?;
    }
    renderer.draw_shadows(&mut model, usize::MAX)?;
    let aspect = width as f32 / height as f32;
    let mut camera = Camera::start(model.center);
    camera.yaw = number("--yaw", camera.yaw.to_degrees()).to_radians();
    camera.pitch = number("--pitch", camera.pitch.to_degrees()).to_radians();
    camera.fov = number("--fov", camera.fov);
    if thumbnail {
        camera.frame_tight(&scene.outline, aspect)
    } else if model.cells > 0 {
        camera.frame_round(model.center, model.radius)
    } else {
        camera.frame_box((scene.mass.0 + scene.mass.1) / 2.0, scene.mass.1 - scene.mass.0)
    }
    camera.zoom(number("--zoom", 0.0), model.radius);
    let view = camera.view(aspect, model.center, model.radius);
    let wire = flag("--wire").map(|style| match style.as_str() {
        "through" => Wire::Through,
        "lines" => Wire::Alone,
        _ => Wire::Front,
    });
    let options = Options { floor: if thumbnail { 0.0 } else { 0.9 }, wireframe: wire.map(|wire| Wireframe { color: [0.1, 0.4, 1.0], wire }), label: 0.0, invert: false };
    for sample in 0..number("--samples", 16.0) as u32 {
        renderer.draw(&mut model, &view, &options, sample, (width, height))?;
    }
    let background = (!thumbnail).then_some(Background { inner: [0.085, 0.088, 0.095], outer: [0.024, 0.025, 0.028] });
    let pixels = renderer.capture(background.as_ref())?;
    lap("drawn");
    for problem in &scene.problems {
        println!("problem: {problem}");
    }
    save(&pixels, args.get(1).context("no output path")?, width, height)
}

fn save(bgra: &[u8], path: &str, width: u32, height: u32) -> Result<()> {
    std::fs::write(path, encode_png(bgra, width, height, false)?)?;
    Ok(())
}
