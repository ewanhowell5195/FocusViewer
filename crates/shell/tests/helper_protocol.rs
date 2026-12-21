mod common;

use common::*;
use std::io::Write;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use viewer::thumbnails::{SERVE, ask};

struct Helper {
    child: Child,
    input: Option<ChildStdin>,
    output: ChildStdout,
}

impl Helper {
    fn start() -> Self {
        let mut child = Command::new(program_path()).arg(SERVE).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("the helper could not start");
        let input = child.stdin.take();
        let output = child.stdout.take().unwrap();
        Self { child, input, output }
    }

    fn ask(&mut self, path: &Path, size: u32) -> anyhow::Result<Vec<u8>> {
        let start = Instant::now();
        let answer = ask(self.input.as_mut().unwrap(), &mut self.output, path, size).expect("the helper stopped answering");
        assert!(start.elapsed() < Duration::from_secs(20), "{} took {:?}", path.display(), start.elapsed());
        answer
    }

    fn close_and_wait(&mut self, limit: Duration) -> ExitStatus {
        self.input.take();
        self.wait(limit)
    }

    fn wait(&mut self, limit: Duration) -> ExitStatus {
        let end = Instant::now() + limit;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() > end {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!("the helper was still running after {limit:?}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn answers_many_requests_in_a_row() {
    let mut helper = Helper::start();
    for (name, size) in [("still.glb", 64), ("tex.obj", 32), ("missing_texture.gltf", 100), ("pack/assets/minecraft/blockstates/lamp.json", 48), ("usd/scene.usda", 16)] {
        let pixels = helper.ask(&model(name), size).unwrap_or_else(|error| panic!("{name}: {error:#}"));
        assert_eq!(pixels.len(), (size * size * 4) as usize, "{name}");
        assert!(pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0), "{name}: nothing was drawn");
        assert_eq!(&pixels[..4], &[0, 0, 0, 0], "{name}: the corner is not clear");
    }
    assert!(helper.close_and_wait(Duration::from_secs(5)).success());
}

#[test]
fn failures_are_answered_and_the_helper_keeps_going() {
    let mut helper = Helper::start();
    let broken = scratch("protocol broken.glb");
    std::fs::write(&broken, b"glTF nonsense").unwrap();
    let missing = scratch("protocol missing.glb");
    for path in [broken, missing, model("side.bin"), models()] {
        let error = helper.ask(&path, 64).err().unwrap_or_else(|| panic!("{} gave a thumbnail", path.display()));
        assert!(!format!("{error:#}").is_empty(), "{}: no reason was given", path.display());
    }
    assert_eq!(helper.ask(&model("cube.off"), 40).unwrap().len(), 40 * 40 * 4);
    assert!(helper.close_and_wait(Duration::from_secs(5)).success());
}

#[test]
fn unusual_paths_arrive_intact() {
    let folder = scratch("odd ünïcödé 名前 folder");
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("tetra ✓.stl");
    std::fs::copy(model("tetra.stl"), &path).unwrap();
    let mut helper = Helper::start();
    let pixels = helper.ask(&path, 32).unwrap();
    assert_eq!(pixels.len(), 32 * 32 * 4);
}

#[test]
fn exits_when_its_input_closes() {
    let mut helper = Helper::start();
    assert!(helper.close_and_wait(Duration::from_secs(5)).success());
    let mut used = Helper::start();
    used.ask(&model("pillar.glb"), 24).unwrap();
    assert!(used.close_and_wait(Duration::from_secs(5)).success());
}

#[test]
fn exits_on_a_cut_off_request() {
    let mut helper = Helper::start();
    let input = helper.input.as_mut().unwrap();
    input.write_all(&64u32.to_le_bytes()).unwrap();
    input.write_all(&10u32.to_le_bytes()).unwrap();
    input.write_all(&[b'a', 0, b'b']).unwrap();
    input.flush().unwrap();
    let status = helper.close_and_wait(Duration::from_secs(5));
    assert!(!status.success(), "a cut off request was treated as a clean finish");
}

#[test]
fn size_is_not_clamped_by_the_helper() {
    let mut helper = Helper::start();
    assert_eq!(helper.ask(&model("cube.off"), 20).unwrap().len(), 20 * 20 * 4);
    assert_eq!(helper.ask(&model("cube.off"), 300).unwrap().len(), 300 * 300 * 4);
}
