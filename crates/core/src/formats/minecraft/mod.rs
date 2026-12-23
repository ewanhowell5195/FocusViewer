pub mod bedrock;
pub mod java;
mod obj;
pub mod optifine;

use super::{pack_root, text};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

fn split(id: &str) -> (&str, &str) {
    match id.split_once(':') {
        Some((namespace, path)) => (namespace, path),
        None => ("minecraft", id),
    }
}

fn release(name: &str) -> Option<Vec<u32>> {
    name.split('.').map(|part| part.parse().ok()).collect()
}

fn vanilla_jar() -> Option<PathBuf> {
    let versions = PathBuf::from(std::env::var_os("APPDATA")?).join(".minecraft").join("versions");
    std::fs::read_dir(&versions)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let order = release(&name)?;
            let jar = entry.path().join(format!("{name}.jar"));
            jar.is_file().then_some((order, jar))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, jar)| jar)
}

struct Jar {
    path: PathBuf,
    modified: Option<SystemTime>,
    archive: zip::ZipArchive<std::fs::File>,
}

static JAR: Mutex<Option<Jar>> = Mutex::new(None);

struct Assets {
    root: Option<PathBuf>,
    jar: Option<Option<PathBuf>>,
}

impl Assets {
    fn new(path: Option<&Path>) -> Self {
        Self { root: path.and_then(|path| pack_root(path, "assets")), jar: None }
    }

    fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        self.packed(path).or_else(|| self.vanilla(path))
    }

    fn packed(&self, path: &str) -> Option<Vec<u8>> {
        crate::disk::read(self.root.as_ref()?.join(path)).ok()
    }

    fn with_jar<T>(&mut self, act: impl FnOnce(&mut zip::ZipArchive<std::fs::File>) -> Option<T>) -> Option<T> {
        let jar = self.jar.get_or_insert_with(vanilla_jar).clone()?;
        let modified = std::fs::metadata(&jar).and_then(|about| about.modified()).ok();
        let mut open = JAR.lock().unwrap_or_else(PoisonError::into_inner);
        if !open.as_ref().is_some_and(|open| open.path == jar && open.modified == modified) {
            *open = std::fs::File::open(&jar).ok().and_then(|file| zip::ZipArchive::new(file).ok()).map(|archive| Jar { path: jar, modified, archive });
        }
        act(&mut open.as_mut()?.archive)
    }

    fn vanilla(&mut self, path: &str) -> Option<Vec<u8>> {
        self.with_jar(|archive| {
            let mut entry = archive.by_name(path).ok()?;
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).ok()?;
            Some(bytes)
        })
    }

    fn list(&mut self, folder: &str) -> Vec<String> {
        let prefix = format!("{}/", folder.trim_end_matches('/'));
        let mut names = Vec::new();
        let mut folders: Vec<PathBuf> = self.root.iter().map(|root| root.join(&prefix)).collect();
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    folders.push(path);
                } else if let Some(relative) = self.root.as_ref().and_then(|root| path.strip_prefix(root).ok()) {
                    names.push(relative.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        let vanilla = self.with_jar(|archive| Some(archive.file_names().filter_map(Result::ok).filter(|name| name.len() > prefix.len() && name.starts_with(&prefix) && !name.ends_with('/')).map(|name| name.into_owned()).collect::<Vec<_>>()));
        names.extend(vanilla.unwrap_or_default());
        names.sort();
        names.dedup();
        names
    }

    fn json(&mut self, path: &str) -> Option<Value> {
        let bytes = self.read(path)?;
        serde_json::from_str(&text(&bytes)).ok()
    }
}
