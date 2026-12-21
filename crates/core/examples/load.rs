use focusviewer::scene::Scene;
use std::time::Instant;

fn main() {
    for path in std::env::args().skip(1) {
        let start = Instant::now();
        match Scene::open(path.as_ref()) {
            Ok(scene) => println!("{:6.1} ms  {path}: {} triangles, {} vertices, {} batches, {} clips, {} images, size {:?}", start.elapsed().as_secs_f64() * 1000.0, scene.triangles, scene.vertices.len(), scene.batches.len(), scene.rig.clips.len(), scene.images.len(), (scene.high - scene.low).to_array()),
            Err(error) => println!("FAILED    {path}: {error:#}"),
        }
    }
}
