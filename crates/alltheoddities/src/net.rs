//! Read a page or a file from the network.

use anyhow::{Result, bail};

/// Reads from HTTPS. The tests use a fake.
pub trait Http {
    fn get(&self, url: &str) -> Result<String>;
    fn get_bytes(&self, url: &str) -> Result<Vec<u8>>;
}

/// Reads with the `curl` of the host, or `wget` when the host has no curl.
///
/// macOS, Windows 10 and later, and most Linux hosts have curl. A Rust TLS
/// library would compile C code for each target, which the release builds
/// do not allow.
pub struct HostHttp;

impl Http for HostHttp {
    fn get(&self, url: &str) -> Result<String> {
        String::from_utf8(self.get_bytes(url)?)
            .map_err(|_| anyhow::anyhow!("{url} gave text that is not UTF-8"))
    }

    fn get_bytes(&self, url: &str) -> Result<Vec<u8>> {
        use std::process::{Command, Stdio};
        if !url.starts_with("https://") {
            bail!("odd reads HTTPS only, not {url}");
        }
        let tries: [(&str, Vec<&str>); 2] = [
            ("curl", vec!["-fsSL", "--proto", "=https", "--tlsv1.2", url]),
            ("wget", vec!["-qO-", "--https-only", url]),
        ];
        for (program, args) in tries {
            match Command::new(program)
                .args(&args)
                .stdin(Stdio::null())
                .output()
            {
                Ok(out) if out.status.success() => return Ok(out.stdout),
                Ok(out) => {
                    let why = String::from_utf8_lossy(&out.stderr);
                    bail!("{program} could not read {url}: {}", reason(&why));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => bail!("could not start {program}: {e}"),
            }
        }
        bail!("this host has no curl and no wget, so odd cannot read {url}")
    }
}

/// Why a program failed. The small `wget` of BusyBox does not know
/// `--https-only`, and some builds of it do not check the certificate. The
/// answer can be a login key or a program, so `odd` does not use it.
fn reason(stderr: &str) -> &str {
    if stderr.contains("unrecognized option") {
        "this wget is too small to read HTTPS safely. Install curl"
    } else {
        stderr.trim()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_wget_gives_the_advice_to_install_curl() {
        for text in [
            "wget: unrecognized option: https-only",
            "wget: unrecognized option '--https-only'\nBusyBox v1.36",
        ] {
            assert!(reason(text).contains("Install curl"), "{text}");
        }
        assert_eq!(reason(" no route to host\n"), "no route to host");
    }
}
