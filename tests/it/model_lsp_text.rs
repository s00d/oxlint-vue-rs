//! Model test: LSP text geometry (`oxlint_vue_rs::lsp::text`). proptest builds random texts of
//! ASCII, Cyrillic, emoji (UTF-16 surrogate pairs), `\n`, `\r\n`, lone `\r` and a leading BOM. The
//! model is a char-by-char walk: lines break on `\n`, `\r\n`, `\r`; a column counts UTF-8 bytes or
//! UTF-16 units of the characters before it on its line.

use oxlint_vue_rs::lsp::text::{Encoding, Lines, minimal_edit};
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};

use lsp_types::Position;

const PIECES: &[&str] = &["a", "b", " ", "я", "😀", "\n", "\r\n", "\r"];

fn text() -> impl Strategy<Value = String> {
    (
        any::<bool>(),
        proptest::collection::vec(proptest::sample::select(PIECES), 0..24),
    )
        .prop_map(|(bom, p)| format!("{}{}", if bom { "\u{feff}" } else { "" }, p.concat()))
}

/// The model's position of a byte offset (a char boundary).
pub(crate) fn model(text: &str, off: usize, enc: Encoding) -> Position {
    let (mut line, mut col) = (0, 0);
    let mut it = text[..off].chars().peekable();
    while let Some(c) = it.next() {
        // A CR whose LF is cut off by `off` still ends no line: the CRLF break ends after the LF.
        let crlf_cut = c == '\r' && it.peek().is_none() && text[off..].starts_with('\n');
        if c == '\n' || (c == '\r' && it.peek() != Some(&'\n') && !crlf_cut) {
            (line, col) = (line + 1, 0);
        } else {
            col += match enc {
                Encoding::Utf8 => c.len_utf8(),
                Encoding::Utf16 => c.len_utf16(),
            };
        }
    }
    Position::new(line, col as u32)
}

fn runner() -> TestRunner {
    TestRunner::new(Config {
        cases: 256,
        failure_persistence: None,
        ..Config::default()
    })
}

/// Given a random text
/// When every character boundary is turned into a position and back, in UTF-8 and UTF-16
/// Then the position is the model's and the offset is the one we started from.
#[test]
fn offsets_and_positions_round_trip() {
    runner()
        .run(&text(), |t| {
            for enc in [Encoding::Utf8, Encoding::Utf16] {
                let lines = Lines::new(&t, enc);
                for off in (0..=t.len()).filter(|&o| t.is_char_boundary(o)) {
                    let p = lines.position(off);
                    prop_assert_eq!(p, model(&t, off, enc), "{:?} @{} {:?}", t, off, enc);
                    prop_assert_eq!(lines.offset(p), off, "{:?} {:?} {:?}", t, p, enc);
                }
            }
            Ok(())
        })
        .unwrap();
}

/// Given two random texts
/// When the minimal edit between them is applied to the first
/// Then it gives the second, and the edit neither starts nor ends inside a character or a CRLF.
#[test]
fn minimal_edit_applied_is_the_new_text() {
    runner()
        .run(&(text(), text()), |(old, new)| {
            let (s, e, ins) = minimal_edit(&old, &new);
            prop_assert!(s <= e && old.is_char_boundary(s) && old.is_char_boundary(e));
            for at in [s, e] {
                let inside_crlf =
                    at > 0 && old[..at].ends_with('\r') && old[at..].starts_with('\n');
                prop_assert!(!inside_crlf, "{:?} {:?} {} {}", old, new, s, e);
            }
            prop_assert_eq!(format!("{}{}{}", &old[..s], ins, &old[e..]), new);
            Ok(())
        })
        .unwrap();
}
