mod common;

use common::*;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use viewer::handlers::{FILE_THUMBNAIL, PROGRAM, STREAM_THUMBNAIL};
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject};

const HOST: &str = "FOCUSVIEWER_SHELL_TEST_HOST";

fn file_thumbnail(path: PathBuf, size: u32) -> anyhow::Result<u32> {
    within(Duration::from_secs(40), &path.display().to_string(), move || {
        let object = with_file(FILE_THUMBNAIL, &path)?;
        Ok(thumbnail(&object, size)?.size)
    })
}

fn helpers() -> Vec<u32> {
    children_named(PROGRAM)
}

fn ends_within(pid: u32, limit: Duration) -> bool {
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else { return true };
        let ended = WaitForSingleObject(process, limit.as_millis() as u32) == WAIT_OBJECT_0;
        let _ = CloseHandle(process);
        ended
    }
}

fn stop(pid: u32) {
    unsafe {
        let process = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid).expect("the helper could not be opened");
        TerminateProcess(process, 9).expect("the helper could not be stopped");
        WaitForSingleObject(process, 5000);
        let _ = CloseHandle(process);
    }
}

#[test]
fn helper_starts_on_demand_and_is_reused() {
    if std::env::var_os(HOST).is_some() {
        return;
    }
    program_path();
    assert!(helpers().is_empty(), "a helper was running before any thumbnail");

    let size = within(Duration::from_secs(40), "a stream thumbnail", || thumbnail(&with_stream(STREAM_THUMBNAIL, &stream_of(&model("cube.off")).unwrap()).unwrap(), 32).unwrap().size);
    assert_eq!(size, 32);
    assert!(helpers().is_empty(), "the stream route started a helper");

    assert_eq!(file_thumbnail(model("tex.obj"), 64).unwrap(), 64);
    let first = helpers();
    assert_eq!(first.len(), 1, "one helper should be running: {first:?}");

    assert_eq!(file_thumbnail(model("box.bbmodel"), 48).unwrap(), 48);
    assert_eq!(helpers(), first, "the helper was not reused");

    let broken = scratch("lifetime broken.glb");
    std::fs::write(&broken, b"glTF\x02\x00\x00\x00").unwrap();
    assert!(file_thumbnail(broken, 48).is_err());
    assert_eq!(helpers(), first, "a failed thumbnail replaced the helper");

    stop(first[0]);
    let start = Instant::now();
    assert_eq!(file_thumbnail(model("still.3ds"), 40).unwrap(), 40);
    assert!(start.elapsed() < Duration::from_secs(20), "restarting the helper took {:?}", start.elapsed());
    let second = helpers();
    assert_eq!(second.len(), 1, "one helper should be running again: {second:?}");
    assert_ne!(second, first, "the stopped helper is still listed");

    let workers: Vec<_> = (0..4).map(|index| std::thread::spawn(move || file_thumbnail(model(["moving.fbx", "skin.dae", "tex.mtl", "house.vox"][index]), 32 + index as u32).unwrap())).collect();
    for (index, worker) in workers.into_iter().enumerate() {
        assert_eq!(worker.join().unwrap(), 32 + index as u32);
    }
    assert_eq!(helpers(), second, "busy hosts started more helpers");
}

#[test]
fn helper_ends_with_its_host() {
    if let Some(record) = std::env::var_os(HOST) {
        file_thumbnail(model("pillar.glb"), 32).unwrap();
        let running = helpers();
        std::fs::write(record, running.iter().map(u32::to_string).collect::<Vec<_>>().join(" ")).unwrap();
        return;
    }
    program_path();
    let record = scratch("host helper.txt");
    let _ = std::fs::remove_file(&record);
    let status = Command::new(std::env::current_exe().unwrap()).args(["--exact", "helper_ends_with_its_host", "--test-threads=1"]).env(HOST, &record).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
    assert!(status.success(), "the host process failed");
    let written = std::fs::read_to_string(&record).expect("the host did not say which helper it started");
    let pids: Vec<u32> = written.split_whitespace().map(|pid| pid.parse().unwrap()).collect();
    assert_eq!(pids.len(), 1, "the host should have started one helper: {pids:?}");
    assert!(ends_within(pids[0], Duration::from_secs(10)), "the helper outlived its host");
}
