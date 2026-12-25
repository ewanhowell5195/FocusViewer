use std::borrow::Cow;
use std::cell::RefCell;
use std::os::windows::fs::FileExt;
use std::path::{Path, PathBuf};

const LARGE: u64 = 16 << 20;

pub enum Input {
    Memory(Vec<u8>),
    Disk(std::fs::File, usize),
}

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

impl Input {
    pub fn open(path: &Path) -> std::io::Result<Self> {
        if std::fs::metadata(path)?.len() < LARGE { std::fs::read(path).map(Self::Memory) } else { Self::disk(path) }
    }

    pub fn disk(path: &Path) -> std::io::Result<Self> {
        let file = std::fs::File::open(path)?;
        let length = file.metadata()?.len() as usize;
        Ok(Self::Disk(file, length))
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Memory(bytes) => bytes.len(),
            Self::Disk(_, length) => *length,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn part(&self, offset: usize, length: usize) -> std::io::Result<Cow<'_, [u8]>> {
        let end = offset.checked_add(length).filter(|end| *end <= self.len()).ok_or(std::io::ErrorKind::UnexpectedEof)?;
        match self {
            Self::Memory(bytes) => Ok(bytes[offset..end].into()),
            Self::Disk(file, _) => {
                let mut out = vec![0; length];
                let mut done = 0;
                while done < length {
                    match file.seek_read(&mut out[done..], (offset + done) as u64)? {
                        0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                        read => done += read,
                    }
                }
                Ok(out.into())
            }
        }
    }

    pub fn head(&self, length: usize) -> std::io::Result<Cow<'_, [u8]>> {
        self.part(0, length.min(self.len()))
    }

    pub fn all(self) -> std::io::Result<Vec<u8>> {
        match self {
            Self::Memory(bytes) => Ok(bytes),
            Self::Disk(_, length) => self.part(0, length).map(Cow::into_owned),
        }
    }
}
