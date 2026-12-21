use crate::Source;
use std::collections::BTreeSet;

const MOST: usize = 4 << 20;
const FLAT: usize = 120;
const INDENT: &str = "  ";
pub const SHOWN: usize = 20_000;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Key,
    Text,
    Number,
    Word,
    Mark,
    Comment,
    Plain,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub text: String,
    pub spans: Vec<(Kind, usize, usize)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Spot {
    pub line: usize,
    pub column: usize,
}

pub struct Json {
    pub lines: Vec<Line>,
    pub folds: Vec<Option<usize>>,
}

fn decode(bytes: &[u8]) -> String {
    let pairs = |order: fn([u8; 2]) -> u16| bytes[2..].as_chunks::<2>().0.iter().map(|pair| order(*pair)).collect::<Vec<u16>>();
    match bytes {
        [0xff, 0xfe, ..] => String::from_utf16_lossy(&pairs(u16::from_le_bytes)),
        [0xfe, 0xff, ..] => String::from_utf16_lossy(&pairs(u16::from_be_bytes)),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

fn byte_at(text: &str, unit: usize) -> usize {
    let mut counted = 0;
    for (at, character) in text.char_indices() {
        if counted >= unit {
            return at;
        }
        counted += character.len_utf16();
    }
    text.len()
}

pub fn read(source: &Source) -> Option<Json> {
    let (bytes, named) = match source {
        Source::File(path) if path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("json")) => (std::fs::read(path).ok()?, true),
        Source::File(_) => return None,
        Source::Bytes(bytes) if bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes).trim_ascii_start().starts_with(b"{") => (bytes.to_vec(), false),
        Source::Bytes(_) => return None,
    };
    if focusviewer::formats::model_json(&bytes) {
        return None;
    }
    let mut text = decode(&bytes);
    let parsed = serde_json::from_str::<serde_json::Value>(&text);
    if parsed.as_ref().is_ok_and(|value| value.get("asset").is_some()) || (!named && parsed.is_err()) {
        return None;
    }
    let cut = text.len() > MOST;
    if cut {
        let mut end = MOST;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    let mut pieces = tokens(&text);
    if text.trim().lines().count() == 1 && text.len() > FLAT {
        pieces = indent(pieces);
    }
    if cut {
        pieces.push((Kind::Comment, "\n\nThe rest of the file is too long to show.".into()));
    }
    Some(Json::new(pieces))
}

pub fn tokens(text: &str) -> Vec<(Kind, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut pieces = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let start = at;
        let kind = match chars[at] {
            '"' => {
                at += 1;
                while at < chars.len() && chars[at] != '"' && chars[at] != '\n' {
                    at += if chars[at] == '\\' { 2 } else { 1 };
                }
                at = (at + 1).min(chars.len());
                let mut ahead = at;
                while ahead < chars.len() && chars[ahead].is_whitespace() {
                    ahead += 1;
                }
                if chars.get(ahead) == Some(&':') { Kind::Key } else { Kind::Text }
            }
            '-' | '0'..='9' => {
                at += 1;
                while at < chars.len() && (chars[at].is_ascii_digit() || matches!(chars[at], '.' | 'e' | 'E' | '+' | '-')) {
                    at += 1;
                }
                Kind::Number
            }
            '/' if chars.get(at + 1) == Some(&'/') => {
                while at < chars.len() && chars[at] != '\n' {
                    at += 1;
                }
                Kind::Comment
            }
            '/' if chars.get(at + 1) == Some(&'*') => {
                at += 2;
                while at < chars.len() && !(chars[at] == '*' && chars.get(at + 1) == Some(&'/')) {
                    at += 1;
                }
                at = (at + 2).min(chars.len());
                Kind::Comment
            }
            '{' | '}' | '[' | ']' | ':' | ',' => {
                at += 1;
                Kind::Mark
            }
            letter if letter.is_alphabetic() => {
                while at < chars.len() && chars[at].is_alphanumeric() {
                    at += 1;
                }
                let word: String = chars[start..at].iter().collect();
                if matches!(word.as_str(), "true" | "false" | "null") { Kind::Word } else { Kind::Plain }
            }
            space if space.is_whitespace() => {
                while at < chars.len() && chars[at].is_whitespace() {
                    at += 1;
                }
                Kind::Plain
            }
            _ => {
                at += 1;
                Kind::Plain
            }
        };
        pieces.push((kind, chars[start..at].iter().collect()));
    }
    pieces
}

fn indent(pieces: Vec<(Kind, String)>) -> Vec<(Kind, String)> {
    let pieces: Vec<(Kind, String)> = pieces.into_iter().filter(|(kind, text)| !(*kind == Kind::Plain && text.trim().is_empty())).collect();
    let mut out = Vec::new();
    let mut depth = 0usize;
    let line = |depth: usize| (Kind::Plain, format!("\n{}", INDENT.repeat(depth)));
    for (index, (kind, text)) in pieces.iter().enumerate() {
        let next = pieces.get(index + 1).map(|(_, text)| text.as_str());
        match (kind, text.as_str()) {
            (Kind::Mark, "{" | "[") => {
                out.push((*kind, text.clone()));
                if !matches!(next, Some("}" | "]")) {
                    depth += 1;
                    out.push(line(depth));
                }
            }
            (Kind::Mark, "}" | "]") => {
                let empty = index > 0 && matches!(pieces[index - 1].1.as_str(), "{" | "[");
                if !empty {
                    depth = depth.saturating_sub(1);
                    out.push(line(depth));
                }
                out.push((*kind, text.clone()));
            }
            (Kind::Mark, ",") => {
                out.push((*kind, text.clone()));
                out.push(line(depth));
            }
            (Kind::Mark, ":") => {
                out.push((*kind, text.clone()));
                out.push((Kind::Plain, " ".into()));
            }
            _ => out.push((*kind, text.clone())),
        }
    }
    out
}

impl Json {
    pub fn new(pieces: Vec<(Kind, String)>) -> Self {
        let mut lines = vec![Line { text: String::new(), spans: Vec::new() }];
        let mut open: Vec<usize> = Vec::new();
        let mut folds: Vec<Option<usize>> = vec![None];
        for (kind, text) in pieces {
            for (index, part) in text.split('\n').enumerate() {
                if index > 0 {
                    lines.push(Line { text: String::new(), spans: Vec::new() });
                    folds.push(None);
                }
                let part = part.trim_end_matches('\r');
                if part.is_empty() {
                    continue;
                }
                let at = lines.len() - 1;
                let line = &mut lines[at];
                let start = units(&line.text);
                line.text.push_str(part);
                line.spans.push((kind, start, start + units(part)));
                if kind == Kind::Mark {
                    match part {
                        "{" | "[" => open.push(at),
                        "}" | "]" => {
                            if let Some(from) = open.pop()
                                && from != at
                            {
                                folds[from] = Some(folds[from].map_or(at, |end| end.max(at)));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Self { lines, folds }
    }

    #[cfg(test)]
    pub fn text(&self) -> String {
        self.lines.iter().map(|line| line.text.as_str()).collect::<Vec<&str>>().join("\n")
    }

    pub fn rows(&self, folded: &BTreeSet<usize>) -> Vec<usize> {
        let mut rows = Vec::new();
        let mut line = 0;
        while line < self.lines.len() {
            rows.push(line);
            line = match self.folds[line] {
                Some(end) if folded.contains(&line) => end + 1,
                _ => line + 1,
            };
        }
        rows
    }

    pub fn length(&self, line: usize) -> usize {
        units(&self.lines[line].text)
    }

    pub fn end(&self) -> Spot {
        let line = self.lines.len() - 1;
        Spot { line, column: self.length(line) }
    }

    pub fn shown(&self, line: usize, folded: bool) -> (String, Vec<(Kind, usize, usize)>) {
        let own = &self.lines[line];
        let (mut text, mut spans) = (own.text.clone(), own.spans.clone());
        if let (true, Some(end)) = (folded, self.folds[line]) {
            let tail = &self.lines[end];
            let skipped = units(&tail.text) - units(tail.text.trim_start());
            let start = units(&text);
            text.push_str(" \u{2026} ");
            spans.push((Kind::Comment, start, start + 3));
            let offset = start + 3;
            text.push_str(tail.text.trim_start());
            spans.extend(tail.spans.iter().filter(|(_, _, to)| *to > skipped).map(|(kind, from, to)| (*kind, from.max(&skipped) - skipped + offset, to - skipped + offset)));
        }
        if units(&text) > SHOWN {
            text.truncate(byte_at(&text, SHOWN));
            let cut = units(&text);
            spans.retain(|(_, from, _)| *from < cut);
            if let Some(last) = spans.last_mut() {
                last.2 = last.2.min(cut);
            }
            text.push('\u{2026}');
            spans.push((Kind::Comment, cut, cut + 1));
        }
        (text, spans)
    }

    pub fn between(&self, from: Spot, to: Spot) -> String {
        let (from, to) = if from <= to { (from, to) } else { (to, from) };
        let mut out = String::new();
        for line in from.line..=to.line.min(self.lines.len() - 1) {
            let text = &self.lines[line].text;
            let start = if line == from.line { byte_at(text, from.column) } else { 0 };
            let end = if line == to.line { byte_at(text, to.column) } else { text.len() };
            if line > from.line {
                out.push_str("\r\n");
            }
            out.push_str(&text[start..end.max(start)]);
        }
        out
    }

    pub fn word(&self, spot: Spot) -> (Spot, Spot) {
        let line = &self.lines[spot.line];
        let found = line.spans.iter().find(|(_, from, to)| spot.column >= *from && spot.column < *to).or_else(|| line.spans.last().filter(|(_, _, to)| *to == spot.column));
        match found {
            Some((kind, from, to)) if !(*kind == Kind::Plain && line.text[byte_at(&line.text, *from)..byte_at(&line.text, *to)].trim().is_empty()) => (Spot { line: spot.line, column: *from }, Spot { line: spot.line, column: *to }),
            _ => (spot, spot),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::tests::Folder;
    use std::sync::Arc;

    fn kinds(text: &str) -> Vec<(Kind, String)> {
        tokens(text).into_iter().filter(|(kind, text)| !(*kind == Kind::Plain && text.trim().is_empty())).collect()
    }

    fn json(text: &str) -> Json {
        Json::new(tokens(text))
    }

    #[test]
    fn tokens_tell_keys_from_values() {
        let found = kinds(r#"{"name": "a \"b\"", "count": -1.5e3, "on": true, "none": null} // done"#);
        let expected = [
            (Kind::Mark, "{"),
            (Kind::Key, "\"name\""),
            (Kind::Mark, ":"),
            (Kind::Text, "\"a \\\"b\\\"\""),
            (Kind::Mark, ","),
            (Kind::Key, "\"count\""),
            (Kind::Mark, ":"),
            (Kind::Number, "-1.5e3"),
            (Kind::Mark, ","),
            (Kind::Key, "\"on\""),
            (Kind::Mark, ":"),
            (Kind::Word, "true"),
            (Kind::Mark, ","),
            (Kind::Key, "\"none\""),
            (Kind::Mark, ":"),
            (Kind::Word, "null"),
            (Kind::Mark, "}"),
            (Kind::Comment, "// done"),
        ];
        assert_eq!(found, expected.map(|(kind, text)| (kind, text.to_string())));
    }

    #[test]
    fn tokens_keep_every_character() {
        for text in [r#"{"a": [1, 2], "b": {"c": "d"}}"#, "{\n  \"a\": /* note */ 1\n}", "not json at all {{", "\"unterminated", "{\"é\": \"日本\"}"] {
            assert_eq!(tokens(text).into_iter().map(|(_, text)| text).collect::<String>(), text);
            assert_eq!(json(text).text(), text);
        }
    }

    #[test]
    fn one_line_files_are_indented_and_others_are_kept() {
        let flat = format!(r#"{{"list": [1, 2], "empty": [], "inner": {{"name": "{}"}}}}"#, "x".repeat(FLAT));
        let indented = format!("{{\n  \"list\": [\n    1,\n    2\n  ],\n  \"empty\": [],\n  \"inner\": {{\n    \"name\": \"{}\"\n  }}\n}}", "x".repeat(FLAT));
        assert_eq!(Json::new(indent(tokens(&flat))).text(), indented);
        let folder = Folder::new("json");
        let laid_out = "{\n  \"a\": [1, 2]\n}";
        assert_eq!(read(&Source::File(folder.write("laid.json", laid_out))).unwrap().text(), laid_out);
        assert_eq!(read(&Source::File(folder.write("flat.json", format!("{flat}\r\n")))).unwrap().text(), indented, "a trailing line break still counts as one line");
    }

    #[test]
    fn only_json_that_is_not_a_model_is_shown_as_text() {
        let folder = Folder::new("json-kinds");
        let write = |name: &str, text: &str| Source::File(folder.write(name, text));
        assert!(read(&write("package.json", r#"{"name": "thing", "version": "1.0.0"}"#)).is_some());
        assert!(read(&write("harness.json", r#"{"layers": {"happy_ghast_body": [{"texture": "minecraft:blue_harness"}]}}"#)).is_some());
        assert!(read(&write("broken.json", "{ not really json")).is_some());
        assert!(read(&write("model.json", r#"{"parent": "block/cube_all", "textures": {"all": "block/stone"}}"#)).is_none());
        assert!(read(&write("scene.gltf", r#"{"asset": {"version": "2.0"}}"#)).is_none());
        assert!(read(&write("scene.json", r#"{"asset": {"version": "2.0"}}"#)).is_none(), "a gltf named .json stays a model");
        assert!(read(&write("project.bbmodel", r#"{"meta": {}}"#)).is_none());
        assert!(read(&Source::Bytes(Arc::new(br#"{"name": "thing"}"#.to_vec()))).is_some());
        assert!(read(&Source::Bytes(Arc::new(br#"{"asset": {"version": "2.0"}}"#.to_vec()))).is_none());
        assert!(read(&Source::Bytes(Arc::new(b"solid nothing".to_vec()))).is_none());
    }

    #[test]
    fn blocks_over_several_lines_fold_and_hide_their_lines() {
        let json = json("{\n  \"a\": [\n    1,\n    2\n  ],\n  \"b\": {}, \"c\": [3]\n}");
        assert_eq!(json.folds, [Some(6), Some(4), None, None, None, None, None]);
        assert_eq!(json.rows(&BTreeSet::new()), [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(json.rows(&BTreeSet::from([1])), [0, 1, 5, 6]);
        assert_eq!(json.rows(&BTreeSet::from([0, 1])), [0]);
        let (text, spans) = json.shown(1, true);
        assert_eq!(text, "  \"a\": [ \u{2026} ],");
        assert_eq!(spans.last(), Some(&(Kind::Mark, 12, 13)));
        assert_eq!(spans[spans.len() - 2], (Kind::Mark, 11, 12));
        assert_eq!(json.shown(1, false).0, "  \"a\": [");
    }

    #[test]
    fn selections_copy_the_real_text_across_lines() {
        let json = json("{\n  \"日本\": [\n    1\n  ]\n}");
        assert_eq!(json.between(Spot { line: 1, column: 3 }, Spot { line: 1, column: 5 }), "日本");
        assert_eq!(json.between(Spot { line: 3, column: 3 }, Spot { line: 1, column: 2 }), "\"日本\": [\r\n    1\r\n  ]");
        assert_eq!(json.between(Spot::default(), json.end()), json.text().replace('\n', "\r\n"));
        assert_eq!(json.word(Spot { line: 1, column: 4 }), (Spot { line: 1, column: 2 }, Spot { line: 1, column: 6 }));
        assert_eq!(json.word(Spot { line: 1, column: 0 }), (Spot { line: 1, column: 0 }, Spot { line: 1, column: 0 }));
    }

    #[test]
    fn very_long_lines_are_cut_short_when_shown() {
        let json = json(&format!("\"{}\"", "x".repeat(SHOWN * 2)));
        let (text, spans) = json.shown(0, false);
        assert_eq!(units(&text), SHOWN + 1);
        assert_eq!(spans, [(Kind::Text, 0, SHOWN), (Kind::Comment, SHOWN, SHOWN + 1)]);
        assert_eq!(units(&json.between(Spot::default(), json.end())), SHOWN * 2 + 2);
    }
}
