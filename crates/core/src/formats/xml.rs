use super::text;
use anyhow::{Result, ensure};
use std::io::Read;

const BLOCK: u64 = 1 << 20;
const SPANS: [(&[u8], &[u8]); 3] = [(b"<!--", b"-->"), (b"<![CDATA[", b"]]>"), (b"<?", b"?>")];

pub struct Tags<R> {
    from: R,
    buffer: Vec<u8>,
    at: usize,
    done: bool,
}

pub struct Tag<'a>(&'a [u8]);

impl<R: Read> Tags<R> {
    pub fn new(from: R) -> Result<Self> {
        let mut tags = Self { from, buffer: Vec::new(), at: 0, done: false };
        tags.more()?;
        if let [0xff, 0xfe, ..] | [0xfe, 0xff, ..] = tags.buffer[..] {
            while tags.more()? {}
            tags.buffer = text(std::mem::take(&mut tags.buffer)).into_bytes();
        } else if tags.buffer.starts_with(b"\xef\xbb\xbf") {
            tags.at = 3;
        }
        Ok(tags)
    }

    fn more(&mut self) -> Result<bool> {
        if self.done {
            return Ok(false);
        }
        self.buffer.drain(..self.at);
        self.at = 0;
        self.done = (&mut self.from).take(BLOCK).read_to_end(&mut self.buffer)? == 0;
        Ok(!self.done)
    }

    pub fn text(&mut self, out: &mut Vec<u8>) -> Result<bool> {
        loop {
            let rest = &self.buffer[self.at..];
            let end = rest.iter().position(|byte| *byte == b'<');
            let length = end.unwrap_or(rest.len());
            out.extend_from_slice(&rest[..length]);
            self.at += length;
            if end.is_some() {
                return Ok(true);
            }
            if !self.more()? {
                return Ok(false);
            }
        }
    }

    pub fn words(&mut self, mut each: impl FnMut(&str)) -> Result<()> {
        loop {
            let rest = &self.buffer[self.at..];
            let start = rest.iter().position(|byte| !byte.is_ascii_whitespace()).unwrap_or(rest.len());
            let length = rest[start..].iter().position(|byte| byte.is_ascii_whitespace() || *byte == b'<').unwrap_or(rest.len() - start);
            if start + length == rest.len() && self.more()? {
                continue;
            }
            if length == 0 {
                self.at += start;
                return Ok(());
            }
            each(std::str::from_utf8(&self.buffer[self.at + start..self.at + start + length]).unwrap_or_default());
            self.at += start + length;
        }
    }

    pub fn tag(&mut self) -> Result<Tag<'_>> {
        let mut seen = 1;
        let mut quote = None;
        loop {
            let rest = &self.buffer[self.at..];
            let end = if let Some((start, end)) = SPANS.iter().find(|(start, _)| rest.starts_with(start)) {
                rest[start.len()..].windows(end.len()).position(|bytes| bytes == *end).map(|at| start.len() + at + end.len())
            } else {
                let mut found = None;
                while let Some(byte) = rest.get(seen) {
                    seen += 1;
                    match (quote, byte) {
                        (None, b'>') => {
                            found = Some(seen);
                            break;
                        }
                        (None, b'"' | b'\'') => quote = Some(*byte),
                        (Some(open), _) if open == *byte => quote = None,
                        _ => {}
                    }
                }
                found
            };
            if let Some(end) = end {
                let start = self.at;
                self.at += end;
                return Ok(Tag(&self.buffer[start..start + end]));
            }
            ensure!(self.more()?, "the file is cut short");
        }
    }
}

impl<'a> Tag<'a> {
    pub fn closes(&self) -> bool {
        self.0.starts_with(b"</")
    }

    pub fn opens(&self) -> bool {
        !self.closes() && !self.0.ends_with(b"/>")
    }

    fn whole_name(&self) -> &'a [u8] {
        let start = if self.closes() { 2 } else { 1 };
        let rest = &self.0[start..];
        &rest[..rest.iter().position(|byte| byte.is_ascii_whitespace() || matches!(byte, b'>' | b'/')).unwrap_or(rest.len())]
    }

    pub fn name(&self) -> &'a [u8] {
        local(self.whole_name())
    }

    pub fn copy(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.0);
    }

    pub fn copy_with(&self, out: &mut Vec<u8>, attribute: &str) {
        let (start, rest) = self.0.split_at(1 + self.whole_name().len());
        out.extend_from_slice(start);
        out.extend_from_slice(attribute.as_bytes());
        out.extend_from_slice(rest);
    }

    pub fn attributes(&self) -> impl Iterator<Item = (&'a [u8], &'a str)> {
        let mut rest = &self.0[1 + self.whole_name().len()..];
        std::iter::from_fn(move || {
            let equals = rest.iter().position(|byte| *byte == b'=')?;
            let name = rest[..equals].trim_ascii();
            let after = rest[equals + 1..].trim_ascii_start();
            let quote = *after.first()?;
            let length = after[1..].iter().position(|byte| *byte == quote)?;
            rest = &after[length + 2..];
            Some((local(name), std::str::from_utf8(&after[1..=length]).unwrap_or_default().trim()))
        })
    }
}

fn local(name: &[u8]) -> &[u8] {
    name.iter().position(|byte| *byte == b':').map_or(name, |at| &name[at + 1..])
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Slow<'a>(&'a [u8]);

    impl Read for Slow<'_> {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let length = self.0.len().min(out.len()).min(3);
            out[..length].copy_from_slice(&self.0[..length]);
            self.0 = &self.0[length..];
            Ok(length)
        }
    }

    #[test]
    fn tags_words_and_attributes_are_told_apart() {
        let source = "\u{feff}<?xml version=\"1.0\"?><a:list count = '2' b:note=\"a > b\"> 1 2.5\n-3 </a:list><!-- <list> --><![CDATA[it's > <list>]]><empty/>end";
        let utf16: Vec<u8> = source.encode_utf16().flat_map(u16::to_le_bytes).collect();
        for bytes in [source.as_bytes(), &utf16] {
            let mut tags = Tags::new(Slow(bytes)).unwrap();
            let mut copied = Vec::new();
            assert!(tags.text(&mut copied).unwrap());
            tags.tag().unwrap().copy(&mut copied);
            let tag = tags.tag().unwrap();
            assert_eq!((tag.name(), tag.opens(), tag.closes()), (&b"list"[..], true, false));
            assert_eq!(tag.attributes().collect::<Vec<_>>(), [(&b"count"[..], "2"), (&b"note"[..], "a > b")]);
            tag.copy_with(&mut copied, " at=\"0\"");
            let mut words = Vec::new();
            tags.words(|word| words.push(word.to_string())).unwrap();
            assert_eq!(words, ["1", "2.5", "-3"]);
            assert!(tags.tag().unwrap().closes());
            assert_eq!(tags.tag().unwrap().0, b"<!-- <list> -->");
            assert_eq!(tags.tag().unwrap().0, b"<![CDATA[it's > <list>]]>");
            let empty = tags.tag().unwrap();
            assert_eq!((empty.name(), empty.opens(), empty.closes()), (&b"empty"[..], false, false));
            assert!(!tags.text(&mut copied).unwrap());
            assert_eq!(String::from_utf8(copied).unwrap(), "<?xml version=\"1.0\"?><a:list at=\"0\" count = '2' b:note=\"a > b\">end");
        }
        assert!(Tags::new(&b"<cut short"[..]).unwrap().tag().is_err());
    }
}
