use crate::document::Kind;

/// A block of lines that can be folded. The lines strictly between `start` (where the block
/// opens) and `end` (where it closes) are hidden, so the closing line stays visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub start: usize,
    pub end: usize,
}

/// Finds the foldable blocks of a JSON or XML text without building a tree, so unfinished or
/// invalid documents can be folded too. The result is sorted and has one region per start
/// line (the outermost one when several blocks open on the same line).
pub fn regions(text: &str, kind: Kind) -> Vec<Region> {
    let mut found = match kind {
        Kind::Json => json(text.as_bytes()),
        Kind::Xml => xml(text.as_bytes()),
    };
    found.sort_unstable_by_key(|region| (region.start, std::cmp::Reverse(region.end)));
    found.dedup_by_key(|region| region.start);
    found
}

/// Converts increasing byte offsets to line numbers, counting the same line breaks as the
/// editor's rope: `\n`, `\r\n` and a lone `\r`.
struct Lines<'a> {
    bytes: &'a [u8],
    position: usize,
    line: usize,
}

impl<'a> Lines<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            position: 0,
            line: 0,
        }
    }

    fn at(&mut self, offset: usize) -> usize {
        while self.position < offset {
            match self.bytes[self.position] {
                b'\n' => self.line += 1,
                b'\r' if self.bytes.get(self.position + 1) != Some(&b'\n') => self.line += 1,
                _ => {}
            }
            self.position += 1;
        }
        self.line
    }
}

fn push(found: &mut Vec<Region>, start: usize, end: usize) {
    if end >= start + 2 {
        found.push(Region { start, end });
    }
}

fn json(bytes: &[u8]) -> Vec<Region> {
    let mut found = vec![];
    let mut lines = Lines::new(bytes);
    let mut open = vec![];
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'"' => {
                at += 1;
                while at < bytes.len() && bytes[at] != b'"' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
            }
            b'{' | b'[' => open.push(lines.at(at)),
            b'}' | b']' => {
                if let Some(start) = open.pop() {
                    push(&mut found, start, lines.at(at));
                }
            }
            _ => {}
        }
        at += 1;
    }
    found
}

fn find(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    bytes
        .get(from..)?
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|offset| from + offset)
}

/// Offset of the `>` that ends the tag starting at `from`, skipping quoted attribute values.
fn tag_end(bytes: &[u8], from: usize) -> Option<usize> {
    let mut at = from;
    while at < bytes.len() {
        match bytes[at] {
            quote @ (b'"' | b'\'') => at = find(bytes, at + 1, &[quote])?,
            b'>' => return Some(at),
            _ => {}
        }
        at += 1;
    }
    None
}

fn xml(bytes: &[u8]) -> Vec<Region> {
    let mut found = vec![];
    let mut lines = Lines::new(bytes);
    // Open elements: name and the line where the start tag ends.
    let mut open: Vec<(&[u8], usize)> = vec![];
    let mut at = 0;
    while let Some(offset) = bytes[at..].iter().position(|&byte| byte == b'<') {
        let tag = at + offset;
        let rest = &bytes[tag..];
        let delimited = |opening: usize, closing: &[u8]| find(bytes, tag + opening, closing);
        if rest.starts_with(b"<!--") || rest.starts_with(b"<![CDATA[") {
            let (opening, closing): (usize, &[u8]) = if rest[2] == b'-' {
                (4, b"-->")
            } else {
                (9, b"]]>")
            };
            let Some(end) = delimited(opening, closing) else {
                break;
            };
            let start = lines.at(tag);
            push(&mut found, start, lines.at(end));
            at = end + closing.len();
        } else if rest.starts_with(b"<?") {
            let Some(end) = delimited(2, b"?>") else {
                break;
            };
            at = end + 2;
        } else if rest.starts_with(b"<!") {
            // A DOCTYPE may hold an internal subset in brackets, with `>` inside.
            let mut depth = 0usize;
            let mut end = tag + 2;
            while end < bytes.len() && !(bytes[end] == b'>' && depth == 0) {
                match bytes[end] {
                    b'[' => depth += 1,
                    b']' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                end += 1;
            }
            at = (end + 1).min(bytes.len());
        } else if rest.starts_with(b"</") {
            let name_end = rest
                .iter()
                .position(|byte| byte.is_ascii_whitespace() || *byte == b'>')
                .unwrap_or(rest.len());
            let name = &rest[2..name_end];
            let Some(end) = tag_end(bytes, tag + name_end) else {
                break;
            };
            if let Some(index) = open.iter().rposition(|(opened, _)| *opened == name) {
                let (_, start) = open[index];
                open.truncate(index);
                push(&mut found, start, lines.at(tag));
            }
            at = end + 1;
        } else {
            let name_end = rest[1..]
                .iter()
                .position(|byte| byte.is_ascii_whitespace() || matches!(byte, b'/' | b'>'))
                .map_or(rest.len(), |position| position + 1);
            if name_end == 1 {
                at = tag + 1;
                continue;
            }
            let Some(end) = tag_end(bytes, tag + name_end) else {
                break;
            };
            if bytes[end - 1] != b'/' {
                open.push((&rest[1..name_end], lines.at(end)));
            }
            at = end + 1;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(start: usize, end: usize) -> Region {
        Region { start, end }
    }

    #[test]
    fn json_blocks_fold_between_their_brackets_and_ignore_strings() {
        let text = "{\n  \"a\": \"}\\\"[\",\n  \"b\": [\n    1,\n    2\n  ],\n  \"c\": {}\n}";
        assert_eq!(
            regions(text, Kind::Json),
            [region(0, 7), region(2, 5)],
            "the empty object and the strings do not open blocks"
        );
    }

    #[test]
    fn blocks_that_open_on_the_same_line_keep_the_outermost() {
        let text = "[{\n  \"a\": 1,\n  \"b\": 2\n}]";
        assert_eq!(regions(text, Kind::Json), [region(0, 3)]);
        let adjacent = "{\n}";
        assert!(regions(adjacent, Kind::Json).is_empty());
    }

    #[test]
    fn unfinished_json_still_folds_its_closed_blocks() {
        let text = "{\n  \"a\": [\n    1\n  ],\n  \"b\": [\n    2";
        assert_eq!(regions(text, Kind::Json), [region(1, 3)]);
    }

    #[test]
    fn xml_elements_fold_from_the_end_of_the_start_tag_to_the_end_tag() {
        let text = "<?xml version=\"1.0\"?>\n<r a=\"x>y\">\n  <e\n    id=\"1\">\n    text\n  </e>\n  <empty/>\n  <b/>\n</r>";
        assert_eq!(
            regions(text, Kind::Xml),
            [region(1, 8), region(3, 5)],
            "a multi-line start tag folds from the line where it ends"
        );
    }

    #[test]
    fn xml_comments_cdata_and_doctype_are_handled() {
        let text = "<!DOCTYPE r [\n<!ENTITY a \"b\">\n]>\n<r>\n<!--\n  <x>\n-->\n<![CDATA[\n</r>\n]]>\n</r>";
        assert_eq!(
            regions(text, Kind::Xml),
            [region(3, 10), region(4, 6), region(7, 9)],
            "tags inside comments and CDATA are not elements"
        );
    }

    #[test]
    fn xml_recovers_from_unclosed_and_stray_end_tags() {
        let text = "<r>\n<a>\n<b>\n</a>\n</c>\n</r>";
        assert_eq!(
            regions(text, Kind::Xml),
            [region(0, 5), region(1, 3)],
            "closing a parent closes the unfinished children"
        );
    }

    #[test]
    fn lines_are_counted_like_the_editor_does() {
        let crlf = "{\r\n  \"a\": 1\r\n}";
        assert_eq!(regions(crlf, Kind::Json), [region(0, 2)]);
        let lone_cr = "{\r  \"a\": 1\r}";
        assert_eq!(regions(lone_cr, Kind::Json), [region(0, 2)]);
    }
}
