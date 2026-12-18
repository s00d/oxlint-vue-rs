//! Text geometry of LSP documents: byte offsets <-> positions, the minimal edit between two
//! texts, and `file://` URIs as paths. Pure functions of a text; no state, no IO.

use lsp_types::Position;

/// How a position's `character` counts (the negotiated `positionEncoding`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16,
}

impl Encoding {
    fn units(self, c: char) -> u32 {
        match self {
            Encoding::Utf8 => c.len_utf8() as u32,
            Encoding::Utf16 => c.len_utf16() as u32,
        }
    }
}

/// Bytes of a leading BOM (0 or 3). Lint offsets count from after it.
pub fn bom_len(text: &str) -> usize {
    if text.starts_with('\u{feff}') { 3 } else { 0 }
}

/// Line starts of a text; lines break on `\n`, `\r\n` and `\r`, as LSP says.
pub struct Lines<'a> {
    text: &'a str,
    starts: Vec<usize>,
    enc: Encoding,
}

impl<'a> Lines<'a> {
    pub fn new(text: &'a str, enc: Encoding) -> Self {
        let b = text.as_bytes();
        let mut starts = vec![0];
        starts.extend((0..b.len()).filter_map(|i| {
            (b[i] == b'\n' || (b[i] == b'\r' && b.get(i + 1) != Some(&b'\n'))).then_some(i + 1)
        }));
        Lines { text, starts, enc }
    }

    /// Position of a byte offset (rounded down to a character, clamped to the text).
    pub fn position(&self, offset: usize) -> Position {
        let mut off = offset.min(self.text.len());
        while !self.text.is_char_boundary(off) {
            off -= 1;
        }
        let line = self.starts.partition_point(|&s| s <= off) - 1;
        let character = self.text[self.starts[line]..off]
            .chars()
            .map(|c| self.enc.units(c))
            .sum();
        Position::new(line as u32, character)
    }

    /// Byte offset of a position: inside a character it rounds down; past the end of its line it is
    /// the line's end (before the line break); past the last line, the end of the text.
    pub fn offset(&self, p: Position) -> usize {
        let Some(&start) = self.starts.get(p.line as usize) else {
            return self.text.len();
        };
        let end = self
            .starts
            .get(p.line as usize + 1)
            .copied()
            .unwrap_or(self.text.len());
        let line = &self.text[start..end];
        let mut units = 0;
        for (i, c) in line.char_indices() {
            units += self.enc.units(c);
            if units > p.character {
                return start + i;
            }
        }
        start + line.trim_end_matches(['\r', '\n']).len()
    }
}

/// `old` → `new` as one replacement `(start, end, text)` of `old[start..end]`, without the common
/// prefix and suffix. It never starts or ends inside a character or a CRLF of `old`.
pub fn minimal_edit<'n>(old: &str, new: &'n str) -> (usize, usize, &'n str) {
    let (o, n) = (old.as_bytes(), new.as_bytes());
    let mut p = o.iter().zip(n).take_while(|(a, b)| a == b).count();
    while !old.is_char_boundary(p) || !new.is_char_boundary(p) {
        p -= 1;
    }
    if p > 0 && o[p - 1] == b'\r' && o.get(p) == Some(&b'\n') {
        p -= 1;
    }
    let max = o.len().min(n.len()) - p;
    let mut s = o
        .iter()
        .rev()
        .zip(n.iter().rev())
        .take(max)
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(o.len() - s) || !new.is_char_boundary(n.len() - s) {
        s -= 1;
    }
    let end = o.len() - s;
    if end > 0 && o[end - 1] == b'\r' && o.get(end) == Some(&b'\n') {
        s -= 1;
    }
    (p, o.len() - s, &new[p..n.len() - s])
}

/// The path of a `file://` URI (percent-decoded), as Windows (`windows`) or POSIX spells it:
/// `file:///c:/x` is `c:/x` and `file://server/share/x` is `\\server\share\x` on Windows.
pub fn file_path(uri: &str, windows: bool) -> Option<String> {
    let p = percent_encoding::percent_decode_str(uri.strip_prefix("file://")?)
        .decode_utf8()
        .ok()?
        .into_owned();
    if !windows {
        return Some(p);
    }
    let drive = |s: &str| s.get(1..2) == Some(":");
    Some(match p.strip_prefix('/') {
        Some(r) if drive(r) => r.to_string(),
        Some(_) => p,
        // `file://c:/x` (not RFC 8089, but seen) is local too.
        None if drive(&p) => p,
        None => format!(r"\\{}", p.replace('/', "\\")),
    })
}

/// The `file://` URI of an absolute path, as Windows (`windows`) or POSIX spells it; the inverse
/// of [`file_path`]: `c:\x` is `file:///c:/x` and `\\server\share\x` is `file://server/share/x`.
pub fn file_uri(path: &str, windows: bool) -> String {
    use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
    const KEEP: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'/')
        .remove(b':')
        .remove(b'.')
        .remove(b'-')
        .remove(b'_')
        .remove(b'~');
    let p = if windows {
        path.replace('\\', "/")
    } else {
        path.to_string()
    };
    let p = utf8_percent_encode(&p, KEEP).to_string();
    match p.strip_prefix("//") {
        Some(unc) if windows => format!("file://{unc}"),
        _ if windows => format!("file:///{p}"),
        _ => format!("file://{p}"),
    }
}
