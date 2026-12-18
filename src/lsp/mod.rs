//! `--lsp`: a language server on stdio. This is the transport only: a reader thread frames stdin
//! into a channel; one thread (big stack, as the CLI's workers) parses each message, hands it to
//! [`Server`] and writes what that returns. After each batch of already queued messages it
//! publishes, so a burst of changes is linted once, at its latest version.
//!
//! No single message stops the server: a body that is not JSON-RPC or too big is logged and
//! skipped, a broken header is logged and input is skipped to the next `Content-Length:` (any
//! case; the last one on its line), bad
//! params are an `InvalidParams` error (logged, for a notification), and a panic while handling
//! a message is an `InternalError` for a request (logged either way). Only the end of stdin ends
//! it.

mod server;
pub mod text;

use std::io::{self, BufRead, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::ExitCode;
use std::sync::mpsc;

use lsp_server::{ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::{
    CodeActionParams, DidChangeTextDocumentParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, InitializeParams, LogMessageParams, MessageType,
    TextDocumentContentChangeEvent,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

pub use server::{FIX_ALL, Note, Publish, SOURCE, Server};

/// Serve on stdin / stdout until `exit` or the end of stdin; `stack`: the server thread's stack.
pub fn run(stack: usize) -> ExitCode {
    let (tx, rx) = queue();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        // The end of stdin closes the channel, and with it the server.
        while let Some(m) = read(&mut stdin) {
            if tx.send(m).is_err() {
                break;
            }
        }
    });
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(move || serve(&rx))
        .map_or(ExitCode::from(2), |h| h.join().unwrap_or(ExitCode::from(1)))
}

/// Messages read ahead of the server: a client writing faster than it is served waits (its
/// messages stay in its pipe, not in our memory).
const QUEUE: usize = 16;

fn queue() -> (mpsc::SyncSender<Message>, mpsc::Receiver<Message>) {
    mpsc::sync_channel(QUEUE)
}

/// A longer header line is broken framing.
const MAX_HEADER_LINE: u64 = 8 << 10;
/// A bigger body is read past (not into memory) and skipped.
const MAX_BODY: usize = 16 << 20;
/// A bigger `Content-Length` is no real message: broken framing (reading past it would swallow
/// every later message).
const MAX_SKIP: usize = 1 << 30;

/// The next message on `r`; `None` at its end. Broken frames and bodies are logged and skipped.
fn read(r: &mut impl BufRead) -> Option<Message> {
    let mut next = None;
    loop {
        let len = match header(r, next.take()) {
            Ok(len) => len?,
            Err(e) => {
                eprintln!("{SOURCE}: broken message header, skipped to the next one: {e}");
                next = Some(resync(r)?);
                continue;
            }
        };
        if len > MAX_BODY {
            eprintln!("{SOURCE}: message skipped: {len} bytes, more than {MAX_BODY}");
            io::copy(&mut r.take(len as u64), &mut io::sink()).ok()?;
            continue;
        }
        let mut body = vec![0; len];
        r.read_exact(&mut body).ok()?;
        match serde_json::from_slice(&body) {
            Ok(m) => return Some(m),
            Err(e) => eprintln!("{SOURCE}: message skipped: {e}"),
        }
    }
}

/// The body length of the frame whose header starts with `first` (else the next line of `r`);
/// `Ok(None)` at the end of `r`.
fn header(r: &mut impl BufRead, mut first: Option<Vec<u8>>) -> Result<Option<usize>, String> {
    let mut len = None;
    loop {
        let Some(l) = first.take().or_else(|| line(r)) else {
            return Ok(None);
        };
        let Some(l) = l.strip_suffix(b"\r\n") else {
            return Err(format!(
                "not a `\\r\\n` line of at most {MAX_HEADER_LINE} bytes"
            ));
        };
        if l.is_empty() {
            break;
        }
        let l = String::from_utf8_lossy(l);
        let (name, value) = l
            .split_once(':')
            .ok_or_else(|| format!("not a header: {l:?}"))?;
        if name.eq_ignore_ascii_case("Content-Length") {
            len = value
                .trim()
                .parse()
                .ok()
                .filter(|&n| n <= MAX_SKIP)
                .map(Some)
                .ok_or_else(|| format!("bad length: {l:?}"))?;
        }
    }
    len.map(Some).ok_or_else(|| "no Content-Length".into())
}

/// Input skipped up to the next `Content-Length:` (any ASCII case); that header line is returned.
/// `None` at the end of `r`.
fn resync(r: &mut impl BufRead) -> Option<Vec<u8>> {
    const NAME: &[u8] = b"content-length:";
    let mut matched = 0;
    while matched < NAME.len() {
        let buf = r.fill_buf().ok()?;
        if buf.is_empty() {
            return None;
        }
        let mut used = buf.len();
        for (i, &b) in buf.iter().enumerate() {
            // `NAME` has no prefix that is also a suffix: a mismatch restarts the match.
            let b = b.to_ascii_lowercase();
            matched = if b == NAME[matched] {
                matched + 1
            } else {
                usize::from(b == NAME[0])
            };
            if matched == NAME.len() {
                used = i + 1;
                break;
            }
        }
        r.consume(used);
    }
    // A skipped body can hold the name too (`"params":"Content-Length: 1"}` and the next frame
    // right after it): the header is the last one on the line.
    let mut rest = line(r)?;
    if let Some(i) = rest
        .to_ascii_lowercase()
        .windows(NAME.len())
        .rposition(|w| w == NAME)
    {
        rest.drain(..i + NAME.len());
    }
    Some([NAME, &rest].concat())
}

/// The next line of `r` with its `\n`, cut at [`MAX_HEADER_LINE`] bytes; `None` at the end of `r`.
fn line(r: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut l = Vec::new();
    match r.take(MAX_HEADER_LINE).read_until(b'\n', &mut l) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(l),
    }
}

fn serve(rx: &mpsc::Receiver<Message>) -> ExitCode {
    let mut server: Option<Server> = None;
    let mut shutdown = false;
    while let Ok(first) = rx.recv() {
        for msg in std::iter::once(first).chain(rx.try_iter()) {
            if matches!(&msg, Message::Notification(n) if n.method == "exit") {
                return exit_code(shutdown);
            }
            let (what, id) = match &msg {
                Message::Request(r) => (r.method.clone(), Some(r.id.clone())),
                Message::Notification(n) => (n.method.clone(), None),
                Message::Response(_) => continue,
            };
            let handled = catch_unwind(AssertUnwindSafe(|| match msg {
                Message::Request(r) => request(&mut server, &mut shutdown, r),
                Message::Notification(n) => {
                    if let Some(s) = &mut server {
                        notification(s, n);
                    }
                }
                Message::Response(_) => {}
            }));
            if let Err(e) = handled {
                let e = format!(
                    "{what}: internal error (panic): {}",
                    server::panic_text(&*e)
                );
                log(&e);
                if let Some(id) = id {
                    send(Response::new_err(id, ErrorCode::InternalError as i32, e));
                }
            }
            if let Some(s) = &mut server {
                notes(s);
            }
        }
        if let Some(s) = &mut server {
            let published = catch_unwind(AssertUnwindSafe(|| {
                for p in s.publish() {
                    notify("textDocument/publishDiagnostics", p);
                }
                for (id, method, params) in s.watch_requests() {
                    send(Request::new(RequestId::from(id), method.into(), params));
                }
            }));
            if let Err(e) = published {
                log(&format!(
                    "publish: internal error (panic): {}",
                    server::panic_text(&*e)
                ));
            }
            notes(s);
        }
    }
    exit_code(shutdown)
}

/// An error for the user's logs: stderr and `window/logMessage`.
fn log(msg: &str) {
    eprintln!("{SOURCE}: {msg}");
    notify(
        "window/logMessage",
        LogMessageParams::new(MessageType::Error, format!("{SOURCE}: {msg}")),
    );
}

/// 0 after `shutdown`, 1 when the client went away without it (LSP `exit`).
fn exit_code(shutdown: bool) -> ExitCode {
    ExitCode::from(u8::from(!shutdown))
}

fn send(m: impl Into<Message>) {
    // A client that is gone is noticed by the reader (EOF).
    let _ = m.into().write(&mut std::io::stdout().lock());
    let _ = std::io::stdout().flush();
}

fn notify(method: &str, params: impl serde::Serialize) {
    send(Notification::new(method.into(), params));
}

fn notes(s: &mut Server) {
    for n in s.take_notes() {
        match n {
            Note::Show(p) => notify("window/showMessage", p),
            Note::Log(p) => notify("window/logMessage", p),
        }
    }
}

fn params<P: DeserializeOwned>(v: Value) -> Result<P, String> {
    serde_json::from_value(v).map_err(|e| e.to_string())
}

fn request(server: &mut Option<Server>, shutdown: &mut bool, r: Request) {
    #[cfg(feature = "test-panic")]
    assert!(r.method != "$/oxlint-vue-rs/testPanic", "test-panic method");
    if *shutdown || (r.method == "initialize" && server.is_some()) {
        let code = ErrorCode::InvalidRequest as i32;
        let why = if *shutdown {
            "shut down"
        } else {
            "already initialized"
        };
        return send(Response::new_err(
            r.id,
            code,
            format!("{}: {why}", r.method),
        ));
    }
    let result = match (r.method.as_str(), server.as_mut()) {
        ("initialize", None) => params::<InitializeParams>(r.params).map(|p| {
            let cwd = std::env::current_dir().unwrap_or_default();
            let s = server.insert(Server::new(&p, &crate::config::absolute(&cwd)));
            s.initialize_result()
        }),
        (_, None) => {
            let code = ErrorCode::ServerNotInitialized as i32;
            return send(Response::new_err(r.id, code, "not initialized".into()));
        }
        ("shutdown", Some(_)) => {
            *shutdown = true;
            Ok(Value::Null)
        }
        ("textDocument/codeAction", Some(s)) => params::<CodeActionParams>(r.params).map(|p| {
            let (uri, c) = (&p.text_document.uri, &p.context);
            let actions = s.code_actions(uri, p.range, &c.diagnostics, c.only.as_deref());
            serde_json::to_value(actions).unwrap_or_default()
        }),
        (m, Some(_)) => {
            let code = ErrorCode::MethodNotFound as i32;
            return send(Response::new_err(r.id, code, format!("unknown method {m}")));
        }
    };
    match result {
        Ok(v) => send(Response::new_ok(r.id, v)),
        Err(e) => send(Response::new_err(r.id, ErrorCode::InvalidParams as i32, e)),
    }
}

fn notification(s: &mut Server, n: Notification) {
    let done = match n.method.as_str() {
        "initialized" => {
            s.initialized();
            Ok(())
        }
        "textDocument/didOpen" => params::<DidOpenTextDocumentParams>(n.params).map(|p| {
            let d = p.text_document;
            s.open(d.uri, d.version, d.text);
        }),
        "textDocument/didChange" => {
            params::<DidChangeTextDocumentParams>(n.params).map(|mut p| {
                // Full sync: the last change is the whole text.
                if let Some(
                    TextDocumentContentChangeEvent::TextDocumentContentChangeWholeDocument(c),
                ) = p.content_changes.pop()
                {
                    let d = p.text_document;
                    s.change(&d.text_document_identifier.uri, d.version, c.text);
                }
            })
        }
        "textDocument/didClose" => params::<DidCloseTextDocumentParams>(n.params).map(|p| {
            for p in s.close(&p.text_document.uri) {
                notify("textDocument/publishDiagnostics", p);
            }
        }),
        "workspace/didChangeWatchedFiles" => {
            s.configs_changed();
            Ok(())
        }
        _ => Ok(()),
    };
    if let Err(e) = done {
        log(&format!("{}: invalid params, ignored: {e}", n.method));
    }
}

#[cfg(test)]
mod tests {
    /// The reader runs at most [`super::QUEUE`] messages ahead of the server.
    #[test]
    fn queue_is_bounded() {
        let (tx, _rx) = super::queue();
        let m = || lsp_server::Notification::new("x".into(), ()).into();
        for _ in 0..super::QUEUE {
            tx.try_send(m()).unwrap();
        }
        assert!(matches!(
            tx.try_send(m()),
            Err(std::sync::mpsc::TrySendError::Full(_))
        ));
    }
}
