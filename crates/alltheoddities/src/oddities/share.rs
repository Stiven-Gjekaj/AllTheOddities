//! `odd share`: serve a file or a folder on the local network until Ctrl+C.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::{Arg, ArgMatches, Command, value_parser};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;

/// The largest request that the server reads.
const HEAD_LIMIT: usize = 16 * 1024;
/// The time that a client has to send its request.
const HEAD_TIME: Duration = Duration::from_secs(10);
/// The time that a client can take no byte of an answer.
const WRITE_TIME: Duration = Duration::from_secs(30);
/// The number of connections that the server answers at the same time.
const CONNECTIONS: usize = 64;

/// `odd share`.
pub struct Share;

impl Oddity for Share {
    fn name(&self) -> &'static str {
        "share"
    }
    fn summary(&self) -> &'static str {
        "Serve a file or a folder on the local network, with a secret link and a QR code, until Ctrl+C."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::MacOs, Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd.arg(
            Arg::new("path")
                .required(true)
                .help("The file or the folder to share"),
        )
        .arg(
            Arg::new("port")
                .long("port")
                .default_value("0")
                .value_parser(value_parser!(u16))
                .help("The port. 0 takes a free one"),
        )
    }
    fn can_undo(&self) -> bool {
        false
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        let path = m.get_one::<String>("path").cloned().unwrap_or_default();
        let root =
            std::fs::canonicalize(&path).with_context(|| format!("{path} does not exist"))?;
        let port = m.get_one::<u16>("port").copied().unwrap_or(0);
        let hidden = hidden(&root);
        if !hidden.is_empty() {
            let names: Vec<_> = hidden.iter().take(3).map(String::as_str).collect();
            let more = if hidden.len() > 3 { ", and more" } else { "" };
            ctx.say(&format!(
                "Warning: this folder has hidden files, and the link shows them too: {}{more}",
                names.join(", ")
            ));
        }
        if ctx.dry_run {
            ctx.say(&format!("would serve {} on port {port}", root.display()));
            return Ok(Exit::Done);
        }
        let listener = TcpListener::bind(("0.0.0.0", port)).context("could not open the port")?;
        let port = listener.local_addr()?.port();
        let url = format!("http://{}:{port}/{}/", address(ctx, lan_ip()), token()?);
        ctx.say(&format!("Sharing {} until Ctrl+C at:", root.display()));
        ctx.say(&url);
        ctx.say("");
        ctx.say(crate::qr::render(&url).trim_end());
        ctx.say("Only a device with this link can read the files.");
        let _ = ctx.out.flush();
        let token = url
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_owned();
        serve(listener, &root, &token);
        Ok(Exit::Done)
    }
}

/// The hidden names in a shared folder, such as `.env` and `.git`. It looks at
/// the top first and at a limited number of names, so a large folder is quick.
fn hidden(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = VecDeque::from([root.to_owned()]);
    let mut left = 10_000;
    while let Some(folder) = folders.pop_front() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if left == 0 || found.len() > 3 {
                return found;
            }
            left -= 1;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                // macOS puts these in many folders. They hold no secret.
                if name != ".DS_Store" && name != ".localized" {
                    let path = entry.path();
                    let path = path.strip_prefix(root).unwrap_or(&path);
                    found.push(path.display().to_string());
                }
            } else if entry.file_type().is_ok_and(|t| t.is_dir()) {
                folders.push_back(entry.path());
            }
        }
    }
    found
}

/// 16 random bytes as hex.
pub fn token() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no random data: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The address of this computer on the local network: the local address of
/// a UDP socket connected to 1.1.1.1. A UDP connect sends no packet. None
/// when the computer has no route to a network.
fn lan_ip() -> Option<IpAddr> {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("1.1.1.1:80").map(|()| s))
        .and_then(|s| s.local_addr())
        .map(|a| a.ip())
        .ok()
        .filter(|ip| !ip.is_unspecified() && !ip.is_loopback())
}

/// The address for the link.
fn address(ctx: &mut Ctx<'_>, found: Option<IpAddr>) -> IpAddr {
    found.unwrap_or_else(|| {
        ctx.say("Warning: odd found no network address, so this link works only on this computer.");
        ctx.say("For another device, put the address of this computer in the place of 127.0.0.1.");
        IpAddr::from([127, 0, 0, 1])
    })
}

/// Answers each connection on its own thread. It runs until the process ends.
pub fn serve(listener: TcpListener, root: &Path, token: &str) {
    // The check that a path stays inside the root compares real paths.
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_owned());
    // Each connection holds one copy of this until it ends.
    let open = Arc::new(());
    for stream in listener.incoming().flatten() {
        if Arc::strong_count(&open) > CONNECTIONS {
            continue;
        }
        let one = Arc::clone(&open);
        let root = root.to_owned();
        let token = token.to_owned();
        // With no free thread, the connection closes and the server goes on.
        let _ = std::thread::Builder::new().spawn(move || {
            let _one = one;
            let _ = answer(stream, &root, &token);
        });
    }
}

/// The request up to the empty line after the headers. None when it is too
/// long or too slow.
fn head(mut s: &TcpStream, limit: usize, time: Duration) -> std::io::Result<Option<String>> {
    let end = Instant::now() + time;
    let mut head = Vec::new();
    let mut part = [0u8; 1024];
    loop {
        // A client that sends one byte at a time gets no more time.
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        s.set_read_timeout(Some(left))?;
        let n = s.read(&mut part)?;
        head.extend_from_slice(&part[..n]);
        if head.len() > limit {
            return Ok(None);
        }
        let ends = |mark: &[u8]| head.windows(mark.len()).any(|w| w == mark);
        if n == 0 || ends(b"\r\n\r\n") || ends(b"\n\n") {
            return Ok(Some(String::from_utf8_lossy(&head).into_owned()));
        }
    }
}

fn respond(mut s: &TcpStream, status: &str, kind: &str, body: &[u8]) -> std::io::Result<()> {
    write!(
        s,
        "HTTP/1.0 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    s.write_all(body)
}

fn not_found(s: &TcpStream) -> std::io::Result<()> {
    respond(s, "404 Not Found", "text/plain", b"Not found.\n")
}

fn answer(stream: TcpStream, root: &Path, token: &str) -> Result<()> {
    stream.set_write_timeout(Some(WRITE_TIME))?;
    let Some(head) = head(&stream, HEAD_LIMIT, HEAD_TIME)? else {
        return Ok(());
    };
    let line = head.lines().next().unwrap_or_default();
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if method != "GET" {
        respond(
            &stream,
            "405 Method Not Allowed",
            "text/plain",
            b"GET only.\n",
        )?;
        return Ok(());
    }
    let prefix = format!("/{token}/");
    let Some(rest) = target
        .split('?')
        .next()
        .and_then(|p| p.strip_prefix(&prefix))
    else {
        not_found(&stream)?;
        return Ok(());
    };
    let Some(rest) = decode(rest) else {
        not_found(&stream)?;
        return Ok(());
    };
    match resolve(root, &rest) {
        None => not_found(&stream)?,
        Some(path) if path.is_dir() => respond(
            &stream,
            "200 OK",
            "text/html; charset=utf-8",
            listing(&path).as_bytes(),
        )?,
        Some(_) if rest.is_empty() => {
            // A share of one file: a page with a link to it.
            let name = root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            respond(
                &stream,
                "200 OK",
                "text/html; charset=utf-8",
                page(&[(name, false)]).as_bytes(),
            )?
        }
        Some(path) => {
            let bytes = std::fs::read(&path)?;
            respond(&stream, "200 OK", "application/octet-stream", &bytes)?
        }
    }
    Ok(())
}

/// The path of a request inside the root, or None when it leaves the root.
fn resolve(root: &Path, rest: &str) -> Option<PathBuf> {
    if root.is_file() {
        let name = root.file_name()?.to_string_lossy().into_owned();
        return match rest {
            "" => Some(root.to_owned()),
            r if r == name => Some(root.to_owned()),
            _ => None,
        };
    }
    let mut path = root.to_owned();
    for c in Path::new(rest).components() {
        match c {
            Component::Normal(part) => path.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    let real = std::fs::canonicalize(&path).ok()?;
    real.starts_with(root).then_some(real)
}

/// `%XX` to bytes. None for a bad escape or text that is not UTF-8.
fn decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn listing(dir: &Path) -> String {
    let mut entries: Vec<(String, bool)> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| {
                    (
                        e.file_name().to_string_lossy().into_owned(),
                        e.path().is_dir(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    entries.sort();
    page(&entries)
}

fn page(entries: &[(String, bool)]) -> String {
    let mut out = String::from(
        "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width\"><title>odd share</title><ul>\n",
    );
    for (name, dir) in entries {
        let slash = if *dir { "/" } else { "" };
        out.push_str(&format!(
            "<li><a href=\"{}{slash}\">{}{slash}</a></li>\n",
            encode(name),
            html(name)
        ));
    }
    out.push_str("</ul>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestCtx;
    const TOKEN: &str = "00112233445566778899aabbccddeeff";

    /// A server on a free port of 127.0.0.1 for `root`. Gives its port.
    fn start(root: &std::path::Path) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let root = root.to_owned();
        std::thread::spawn(move || serve(listener, &root, TOKEN));
        port
    }

    fn get(port: u16, path: &str) -> (u16, String) {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut text = String::new();
        s.read_to_string(&mut text).unwrap();
        let code = text.split_whitespace().nth(1).unwrap().parse().unwrap();
        let body = text
            .split_once("\r\n\r\n")
            .map(|(_, b)| b.to_owned())
            .unwrap_or_default();
        (code, body)
    }

    fn folder() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("shared");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("a b.txt"), "hello").unwrap();
        std::fs::write(root.join("sub/c.txt"), "deep").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "no").unwrap();
        (dir, root)
    }

    #[test]
    fn a_file_is_served() {
        let (_d, root) = folder();
        let port = start(&root);
        assert_eq!(
            get(port, &format!("/{TOKEN}/a%20b.txt")),
            (200, "hello".into())
        );
        assert_eq!(
            get(port, &format!("/{TOKEN}/sub/c.txt")),
            (200, "deep".into())
        );
    }

    #[test]
    fn a_folder_is_listed() {
        let (_d, root) = folder();
        let port = start(&root);
        let (code, body) = get(port, &format!("/{TOKEN}/"));
        assert_eq!(code, 200);
        assert!(
            body.contains("a%20b.txt") && body.contains("a b.txt") && body.contains("sub/"),
            "{body}"
        );
    }

    #[test]
    fn no_token_gives_404() {
        let (_d, root) = folder();
        let port = start(&root);
        assert_eq!(get(port, "/a%20b.txt").0, 404);
        assert_eq!(get(port, "/wrongtoken/a%20b.txt").0, 404);
    }

    #[test]
    fn dot_dot_gives_404() {
        let (_d, root) = folder();
        let port = start(&root);
        assert_eq!(get(port, &format!("/{TOKEN}/../secret.txt")).0, 404);
        assert_eq!(get(port, &format!("/{TOKEN}/%2e%2e/secret.txt")).0, 404);
        assert_eq!(get(port, &format!("/{TOKEN}/sub/../../secret.txt")).0, 404);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_root_gives_404() {
        let (d, root) = folder();
        std::os::unix::fs::symlink(d.path().join("secret.txt"), root.join("link.txt")).unwrap();
        let port = start(&root);
        assert_eq!(get(port, &format!("/{TOKEN}/link.txt")).0, 404);
    }

    #[test]
    fn a_single_file_share_serves_only_that_file() {
        let (_d, root) = folder();
        let port = start(&root.join("a b.txt"));
        assert_eq!(
            get(port, &format!("/{TOKEN}/a%20b.txt")),
            (200, "hello".into())
        );
        assert_eq!(get(port, &format!("/{TOKEN}/sub/c.txt")).0, 404);
        assert!(get(port, &format!("/{TOKEN}/")).1.contains("a%20b.txt"));
    }

    #[test]
    fn a_request_that_is_too_long_ends_the_connection() {
        let (_d, root) = folder();
        let port = start(&root);
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let part = vec![b'a'; 1 << 20];
        let sent = (0..64).take_while(|_| s.write_all(&part).is_ok()).count();
        assert!(sent < 64, "the server took {sent} MiB");
    }

    #[test]
    fn a_request_that_is_too_slow_ends_the_connection() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let server = l.accept().unwrap().0;
        // One byte at a time, and each one comes long before the limit.
        std::thread::spawn(move || {
            while client.write_all(b"a").is_ok() {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let started = Instant::now();
        let got = head(&server, HEAD_LIMIT, Duration::from_millis(200));
        assert!(!matches!(got, Ok(Some(_))), "{got:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn many_open_connections_do_not_stop_the_server() {
        let (_d, root) = folder();
        let port = start(&root);
        let connect = || std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut held: Vec<_> = (0..CONNECTIONS).map(|_| connect()).collect();
        // The server closes one more connection with no answer.
        let mut more = connect();
        let _ = more.set_read_timeout(Some(Duration::from_secs(5)));
        let mut byte = [0u8; 1];
        assert!(matches!(more.read(&mut byte), Ok(0)));
        // When the others end, it answers again.
        held.clear();
        let path = format!("/{TOKEN}/a%20b.txt");
        let again = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            let mut s = connect();
            let mut text = String::new();
            let _ = write!(s, "GET {path} HTTP/1.1\r\n\r\n");
            let _ = s.read_to_string(&mut text);
            text.ends_with("hello")
        });
        assert!(again);
    }

    #[test]
    fn a_link_for_this_computer_only_has_a_warning() {
        let mut t = TestCtx::new(Os::Linux);
        let ip = address(&mut t.ctx(), None);
        assert_eq!(ip.to_string(), "127.0.0.1");
        assert!(
            t.output().contains("only on this computer"),
            "{}",
            t.output()
        );
    }

    #[test]
    fn a_link_for_the_network_has_no_warning() {
        let mut t = TestCtx::new(Os::Linux);
        let found = IpAddr::from([192, 168, 1, 5]);
        assert_eq!(address(&mut t.ctx(), Some(found)), found);
        assert_eq!(t.output(), "");
    }

    /// The output of a dry run for `root`.
    fn dry_run(root: &std::path::Path) -> String {
        let mut t = TestCtx::new(Os::Linux);
        let argv = ["odd", "share", "--dry-run"].map(Into::into);
        let argv = argv.into_iter().chain([root.into()]).collect();
        let exit = crate::oddity::dispatch(argv, &mut t.ctx(), &[&Share]);
        assert_eq!(exit, Exit::Done);
        t.output()
    }

    #[test]
    fn a_folder_with_hidden_files_gives_a_warning() {
        let (_d, root) = folder();
        std::fs::write(root.join("sub/.env"), "KEY=1").unwrap();
        let out = dry_run(&root);
        let name = std::path::Path::new("sub").join(".env");
        assert!(out.contains("hidden files"), "{out}");
        assert!(out.contains(&name.display().to_string()), "{out}");
    }

    #[test]
    fn a_folder_with_no_hidden_file_gives_no_warning() {
        let (_d, root) = folder();
        std::fs::write(root.join(".DS_Store"), "").unwrap();
        let out = dry_run(&root);
        assert!(!out.contains("Warning"), "{out}");
    }

    #[test]
    fn a_post_gives_405() {
        let (_d, root) = folder();
        let port = start(&root);
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(s, "POST /{TOKEN}/ HTTP/1.1\r\n\r\n").unwrap();
        let mut text = String::new();
        s.read_to_string(&mut text).unwrap();
        assert!(text.starts_with("HTTP/1.0 405"), "{text}");
    }

    #[test]
    fn the_token_is_32_hex_characters() {
        let a = token().unwrap();
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, token().unwrap());
    }
}
