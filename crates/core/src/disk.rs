use std::borrow::{Borrow, Cow};
use std::cell::RefCell;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::os::windows::fs::FileExt;
use std::path::{Path, PathBuf};

const LARGE: u64 = 16 << 20;
const BLOCK: usize = 1 << 20;
const SEEK: usize = 4096;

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

    pub fn window(&self, start: usize, length: usize) -> std::io::Result<Reader<&Self>> {
        start.checked_add(length).filter(|end| *end <= self.len()).ok_or(std::io::ErrorKind::UnexpectedEof)?;
        Ok(Reader { input: self, start, length, at: 0 })
    }

    pub fn head(&self, length: usize) -> std::io::Result<Cow<'_, [u8]>> {
        self.part(0, length.min(self.len()))
    }

    pub fn blocks(&self) -> std::io::Result<Vec<Range<usize>>> {
        let mut blocks = Vec::new();
        let mut start = 0;
        while start < self.len() {
            let mut end = start + BLOCK;
            while end < self.len() {
                let near = self.part(end - 2, SEEK.min(self.len() - end + 2))?;
                if let Some(line) = (2..near.len()).find(|at| near[*at] == b'\n' && near[at - 1] != b'\\' && near[at - 2..*at] != *b"\\\r") {
                    end += line - 1;
                    break;
                }
                end += near.len() - 2;
            }
            blocks.push(start..end.min(self.len()));
            start = end;
        }
        Ok(blocks)
    }

    pub fn lines(&self, start: usize) -> std::io::Result<Lines<'_>> {
        let blocks = self.blocks()?.into_iter().filter(|block| block.end > start).map(|block| block.start.max(start)..block.end).collect::<Vec<_>>();
        Ok(Lines { input: self, blocks: blocks.into_iter(), block: Cow::default(), at: 0 })
    }

    pub fn all(self) -> std::io::Result<Vec<u8>> {
        match self {
            Self::Memory(bytes) => Ok(bytes),
            Self::Disk(_, length) => self.part(0, length).map(Cow::into_owned),
        }
    }
}

pub struct Lines<'a> {
    input: &'a Input,
    blocks: std::vec::IntoIter<Range<usize>>,
    block: Cow<'a, [u8]>,
    at: usize,
}

impl Lines<'_> {
    pub fn line(&mut self) -> std::io::Result<Option<Cow<'_, str>>> {
        while self.at >= self.block.len() {
            let Some(block) = self.blocks.next() else { return Ok(None) };
            self.block = self.input.part(block.start, block.len())?;
            self.at = 0;
        }
        let rest = &self.block[self.at..];
        let length = rest.iter().position(|byte| *byte == b'\n').unwrap_or(rest.len());
        self.at += length + 1;
        Ok(Some(String::from_utf8_lossy(&rest[..length])))
    }
}

pub struct Reader<I> {
    input: I,
    start: usize,
    length: usize,
    at: u64,
}

impl From<Input> for Reader<Input> {
    fn from(input: Input) -> Self {
        Self { start: 0, length: input.len(), at: 0, input }
    }
}

impl<I: Borrow<Input>> Reader<I> {
    pub fn all(self) -> std::io::Result<Vec<u8>> {
        self.input.borrow().part(self.start, self.length).map(Cow::into_owned)
    }
}

impl<I: Borrow<Input>> Read for Reader<I> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let at = self.at.min(self.length as u64) as usize;
        let length = out.len().min(self.length - at);
        out[..length].copy_from_slice(&self.input.borrow().part(self.start + at, length)?);
        self.at += length as u64;
        Ok(length)
    }
}

impl<I: Borrow<Input>> Seek for Reader<I> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let place = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => (self.length as u64).checked_add_signed(by),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
        };
        self.at = place.ok_or(std::io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn long() -> Vec<u8> {
        (0..90_000).flat_map(|line| format!("line {line} runs \\{}on{}\n", if line % 2 == 0 { "\n" } else { "\r\n" }, ".".repeat(line % 13)).into_bytes()).collect()
    }

    #[test]
    fn blocks_end_where_lines_end() {
        let bytes = long();
        let input = Input::Memory(bytes.clone());
        let blocks = input.blocks().unwrap();
        assert!(blocks.len() > 2);
        assert_eq!((blocks[0].start, blocks.last().unwrap().end), (0, bytes.len()));
        for pair in blocks.windows(2) {
            assert_eq!(pair[0].end, pair[1].start);
            assert!(bytes[pair[1].start..].starts_with(b"line "));
        }
        let endless = Input::Memory(vec![b'x'; BLOCK * 2 + 5]);
        assert_eq!(endless.blocks().unwrap().iter().map(|block| (block.start, block.end)).collect::<Vec<_>>(), [(0, BLOCK * 2 + 5)]);
        assert!(Input::Memory(Vec::new()).blocks().unwrap().is_empty());
    }

    #[test]
    fn lines_come_back_whole() {
        let text = String::from_utf8(long()).unwrap();
        let input = Input::Memory(text.clone().into_bytes());
        for start in [0, 5, BLOCK + 9] {
            let mut lines = input.lines(start).unwrap();
            for expected in text[start..].split_terminator('\n') {
                assert_eq!(lines.line().unwrap().unwrap(), expected);
            }
            assert!(lines.line().unwrap().is_none());
        }
    }

    #[test]
    fn windows_stay_inside_their_part() {
        let input = Input::Memory((0..100).collect());
        assert!(input.window(90, 11).is_err());
        let mut window = input.window(10, 20).unwrap();
        let mut out = Vec::new();
        window.read_to_end(&mut out).unwrap();
        assert!(out.iter().copied().eq(10..30));
        assert_eq!(window.seek(SeekFrom::End(-2)).unwrap(), 18);
        out.clear();
        window.read_to_end(&mut out).unwrap();
        assert_eq!(out, [28, 29]);
        assert!(window.seek(SeekFrom::Current(-40)).is_err());
        assert!(window.all().unwrap().into_iter().eq(10..30));
    }
}
