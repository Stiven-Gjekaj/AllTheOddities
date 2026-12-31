//! `odd update`: replace this binary with the binary of the latest release.

use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::state::sha256_hex;

/// The newest release, from the API of GitHub.
pub const LATEST: &str =
    "https://api.github.com/repos/Stiven-Gjekaj/AllTheOddities/releases/latest";
const DOWNLOAD: &str = "https://github.com/Stiven-Gjekaj/AllTheOddities/releases/download";
/// The target of this build, such as `aarch64-apple-darwin`.
const TARGET: &str = env!("ODD_TARGET");

/// The name of the file of this target in a release.
pub fn file_name(os: Os) -> String {
    let suffix = if os == Os::Windows { ".exe" } else { "" };
    format!("odd-{TARGET}{suffix}")
}

/// The numbers of a version, such as `v2026.12.1`.
fn numbers(tag: &str) -> Option<Vec<u32>> {
    let version = tag.strip_prefix('v')?;
    version.split('.').map(|n| n.parse().ok()).collect()
}

/// Replaces `binary` with the binary of the latest release, after it checks
/// the SHA-256 against `SHA256SUMS`.
pub fn run(ctx: &mut Ctx<'_>, binary: &Path) -> Result<Exit> {
    let latest: serde_json::Value = serde_json::from_str(&ctx.http.get(LATEST)?)
        .context("GitHub gave an answer that odd cannot read")?;
    let Some(tag) = latest["tag_name"].as_str() else {
        bail!("GitHub gave no release");
    };
    let current = format!("v{}", env!("CARGO_PKG_VERSION"));
    let Some(newest) = numbers(tag) else {
        bail!("odd cannot read the version {tag} of the latest release");
    };
    if Some(newest) <= numbers(&current) {
        ctx.say(&format!("odd {} is the latest.", crate::version::LONG));
        return Ok(Exit::Done);
    }
    let file = file_name(ctx.host.os);
    let bytes = ctx.http.get_bytes(&format!("{DOWNLOAD}/{tag}/{file}"))?;
    let sums = ctx.http.get(&format!("{DOWNLOAD}/{tag}/SHA256SUMS"))?;
    let want = sums.lines().find_map(|l| {
        let mut parts = l.split_whitespace();
        let (sum, name) = (parts.next()?, parts.next()?);
        (name == file || name.strip_prefix('*') == Some(file.as_str())).then(|| sum.to_lowercase())
    });
    if want.as_deref() != Some(sha256_hex(&bytes).as_str()) {
        bail!("the checksum of {file} of {tag} does not match SHA256SUMS. odd is unchanged");
    }
    if ctx.dry_run {
        ctx.say(&format!(
            "would replace {} with {file} of {tag}",
            binary.display()
        ));
        return Ok(Exit::Done);
    }
    let new = binary.with_file_name(format!("{file}.new"));
    let done = std::fs::write(&new, &bytes)
        .with_context(|| format!("could not write {}", new.display()))
        .and_then(|()| replace(binary, &new, ctx.host.os, &|a, b| std::fs::rename(a, b)));
    if done.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    done?;
    ctx.say(&format!("odd is now {tag}."));
    Ok(Exit::Done)
}

/// Puts the file `new` in the place of `binary`. When it fails, the old binary
/// is in its place. `rename` is [`std::fs::rename`], and a test makes it fail.
fn replace(
    binary: &Path,
    new: &Path,
    os: Os,
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(new, std::fs::Permissions::from_mode(0o755))?;
    }
    if os != Os::Windows {
        return rename(new, binary).context("could not put the new odd in place");
    }
    // Windows cannot overwrite a running binary, but it can rename it.
    // The next start of odd deletes the old one.
    let old = binary.with_file_name("odd.old.exe");
    let _ = std::fs::remove_file(&old);
    rename(binary, &old).context("could not move the running odd aside")?;
    let Err(e) = rename(new, binary) else {
        return Ok(());
    };
    if rename(&old, binary).is_err() {
        bail!(
            "could not put the new odd in place: {e}. The old odd is now {}. Give it the name {} again",
            old.display(),
            binary.display()
        );
    }
    Err(e).context("could not put the new odd in place, so the old one stays")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::state::sha256_hex;
    use crate::testing::TestCtx;

    fn release(t: &TestCtx, tag: &str, bytes: &[u8], sum: &str) {
        t.http.page(LATEST, &format!(r#"{{"tag_name":"{tag}"}}"#));
        let base =
            format!("https://github.com/Stiven-Gjekaj/AllTheOddities/releases/download/{tag}");
        t.http
            .bytes(&format!("{base}/{}", file_name(t.os)), bytes.to_vec());
        t.http.page(
            &format!("{base}/SHA256SUMS"),
            &format!("{sum}  {}\n", file_name(t.os)),
        );
    }

    fn binary(t: &TestCtx) -> std::path::PathBuf {
        let p = t.dir.path().join("bin").join(if t.os == Os::Windows {
            "odd.exe"
        } else {
            "odd"
        });
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"old binary").unwrap();
        p
    }

    #[test]
    fn the_same_version_changes_nothing() {
        let mut t = TestCtx::new(Os::Linux);
        t.http.page(
            LATEST,
            &format!(r#"{{"tag_name":"v{}"}}"#, env!("CARGO_PKG_VERSION")),
        );
        let bin = binary(&t);
        assert_eq!(run(&mut t.ctx(), &bin).unwrap(), Exit::Done);
        assert_eq!(std::fs::read(&bin).unwrap(), b"old binary");
        assert!(t.output().contains("is the latest"), "{}", t.output());
    }

    #[test]
    fn an_older_release_changes_nothing() {
        let mut t = TestCtx::new(Os::Linux);
        release(&t, "v2020.1.0", b"older", &sha256_hex(b"older"));
        let bin = binary(&t);
        assert_eq!(run(&mut t.ctx(), &bin).unwrap(), Exit::Done);
        assert_eq!(std::fs::read(&bin).unwrap(), b"old binary");
        assert!(t.output().contains("is the latest"), "{}", t.output());
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(numbers("v2026.12.0") > numbers("v2026.9.3"));
        assert!(numbers("v2027.1.0") > numbers("v2026.12.10"));
        assert_eq!(numbers("nightly"), None);
    }

    #[test]
    fn a_bad_checksum_changes_nothing() {
        let mut t = TestCtx::new(Os::Linux);
        release(
            &t,
            "v2099.1.0",
            b"new binary",
            &sha256_hex(b"something else"),
        );
        let bin = binary(&t);
        assert!(run(&mut t.ctx(), &bin).is_err());
        assert_eq!(std::fs::read(&bin).unwrap(), b"old binary");
    }

    #[test]
    fn a_new_version_replaces_the_binary() {
        let mut t = TestCtx::new(Os::Linux);
        release(&t, "v2099.1.0", b"new binary", &sha256_hex(b"new binary"));
        let bin = binary(&t);
        assert_eq!(run(&mut t.ctx(), &bin).unwrap(), Exit::Done);
        assert_eq!(std::fs::read(&bin).unwrap(), b"new binary");
    }

    #[test]
    fn windows_moves_the_running_binary_aside() {
        let mut t = TestCtx::new(Os::Windows);
        release(&t, "v2099.1.0", b"new binary", &sha256_hex(b"new binary"));
        let bin = binary(&t);
        run(&mut t.ctx(), &bin).unwrap();
        assert_eq!(std::fs::read(&bin).unwrap(), b"new binary");
        assert_eq!(
            std::fs::read(bin.with_file_name("odd.old.exe")).unwrap(),
            b"old binary"
        );
    }

    #[test]
    fn windows_puts_the_old_binary_back_when_the_new_one_fails() {
        let t = TestCtx::new(Os::Windows);
        let bin = binary(&t);
        let new = bin.with_file_name("x.new");
        std::fs::write(&new, b"new binary").unwrap();
        let rename = |a: &Path, b: &Path| {
            if a == new {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            std::fs::rename(a, b)
        };
        assert!(replace(&bin, &new, Os::Windows, &rename).is_err());
        assert_eq!(std::fs::read(&bin).unwrap(), b"old binary");
        assert!(!bin.with_file_name("odd.old.exe").exists());
    }

    #[test]
    fn a_failed_update_leaves_no_new_file() {
        let mut t = TestCtx::new(Os::Linux);
        release(&t, "v2099.1.0", b"new", &sha256_hex(b"new"));
        // A directory in the place of the binary makes the rename fail.
        let bin = t.dir.path().join("odd");
        std::fs::create_dir_all(bin.join("x")).unwrap();
        assert!(run(&mut t.ctx(), &bin).is_err());
        assert_eq!(std::fs::read_dir(t.dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn dry_run_changes_nothing() {
        let mut t = TestCtx::new(Os::Linux);
        t.dry_run = true;
        release(&t, "v2099.1.0", b"new binary", &sha256_hex(b"new binary"));
        let bin = binary(&t);
        run(&mut t.ctx(), &bin).unwrap();
        assert_eq!(std::fs::read(&bin).unwrap(), b"old binary");
    }
}
