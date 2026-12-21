use std::cell::RefCell;
use std::path::{Path, PathBuf};

thread_local! {
    static READ: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

pub fn read(path: impl AsRef<Path>) -> std::io::Result<Vec<u8>> {
    let path = path.as_ref();
    let bytes = std::fs::read(path)?;
    READ.with_borrow_mut(|read| read.push(path.to_path_buf()));
    Ok(bytes)
}

pub fn note(path: &Path) {
    READ.with_borrow_mut(|read| read.push(path.to_path_buf()));
}

pub fn take() -> Vec<PathBuf> {
    READ.take()
}
