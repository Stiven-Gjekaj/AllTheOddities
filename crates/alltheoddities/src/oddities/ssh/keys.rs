//! The keys that may log in to this computer: the public keys of a GitHub user.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::ctx::Ctx;
use crate::host::Os;
use crate::state::{self, Undo};

use super::NAME;

/// The file of the keys that may log in. On Windows, the SSH server reads
/// the keys of a member of Administrators from one shared file.
pub fn authorized_keys_path(ctx: &Ctx<'_>) -> PathBuf {
    if ctx.host.os == Os::Windows && ctx.is_admin {
        ctx.sys_path(r"C:\ProgramData\ssh\administrators_authorized_keys")
    } else {
        ctx.home.join(".ssh").join("authorized_keys")
    }
}

/// The types of key that an SSH server of today takes.
const TYPES: &[&str] = &[
    "ssh-ed25519",
    "ssh-rsa",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "sk-ssh-ed25519@openssh.com",
    "sk-ecdsa-sha2-nistp256@openssh.com",
];

/// True when a text is a public key: its type, its data in base64, and
/// perhaps a comment.
fn is_key(text: &str) -> bool {
    let mut words = text.split_whitespace();
    words.next().is_some_and(|word| TYPES.contains(&word))
        && words.next().is_some_and(|data| {
            // Each key starts with the length of its type, so with zeros.
            data.starts_with("AAAA")
                && data
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+/=".contains(c))
        })
}

/// True when a line of the file lets a person log in. Options can stand before
/// the key. A key that runs one command only, that signs other keys, or that
/// ends at a time does not count: it does not replace a password.
fn lets_log_in(line: &str) -> bool {
    let line = line.trim();
    if is_key(line) {
        return true;
    }
    if line.starts_with('#') {
        return false;
    }
    // The options end at the first space that is not in quotes.
    let (mut quoted, mut escaped) = (false, false);
    let end = line.find(|c: char| {
        let in_text = escaped;
        escaped = c == '\\' && !in_text;
        quoted ^= c == '"' && !in_text;
        c.is_whitespace() && !quoted
    });
    let Some((options, key)) = end.map(|at| line.split_at(at)) else {
        return false;
    };
    let options = options.to_lowercase();
    let limits = ["command=", "cert-authority", "expiry-time="];
    is_key(key) && !limits.iter().any(|limit| options.contains(limit))
}

fn count_keys(text: &str) -> usize {
    text.lines().filter(|line| lets_log_in(line)).count()
}

/// Makes sure that the server takes the keys that are in the file already.
/// Gives the number of keys that let a person log in.
pub fn present(ctx: &mut Ctx<'_>) -> Result<usize> {
    let path = authorized_keys_path(ctx);
    let count = std::fs::read(&path)
        .map(|bytes| count_keys(&String::from_utf8_lossy(&bytes)))
        .unwrap_or(0);
    if count > 0 {
        protect(ctx, &path)?;
    }
    Ok(count)
}

/// Reads the public keys of a GitHub user. It gives an error also when `odd`
/// cannot change the file of the keys, so a run stops before its first change.
pub fn fetch(ctx: &Ctx<'_>, user: &str) -> Result<Vec<String>> {
    let url = format!("https://github.com/{user}.keys");
    let page = ctx
        .http
        .get(&url)
        .with_context(|| format!("could not read the keys of {user}"))?;
    let lines = page.lines().map(str::trim).filter(|k| is_key(k));
    let keys: Vec<String> = lines.map(str::to_owned).collect();
    if keys.is_empty() && !page.trim().is_empty() {
        bail!("{url} did not give a public key");
    }
    state::read_text(&authorized_keys_path(ctx))?;
    Ok(keys)
}

/// Adds each key of [`fetch`] that the file does not have. Gives the number of
/// keys in the file after the step.
pub fn add(ctx: &mut Ctx<'_>, user: &str, keys: &[String]) -> Result<usize> {
    let path = authorized_keys_path(ctx);
    let before = state::read_text(&path)?;
    let mut text = before.clone().unwrap_or_default();
    let has = |text: &str, key: &str| text.lines().any(|l| l.trim() == key);
    let mut added = 0;
    for key in keys {
        if !has(&text, key) {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(key);
            text.push('\n');
            added += 1;
        }
    }
    let count = count_keys(&text);
    if added == 0 {
        if keys.is_empty() {
            ctx.say(&format!("GitHub has no public key for {user}."));
        }
        return present(ctx);
    }
    let step = Undo::RestoreFile {
        path: path.clone(),
        before,
        after_sha256: state::sha256_hex(text.as_bytes()),
    };
    state::record(ctx, NAME, step)?;
    if let Some(dir) = path.parent() {
        ctx.make_dir(dir)?;
    }
    ctx.write_file(&path, &text)?;
    protect(ctx, &path)?;
    ctx.done(&format!(
        "{added} key(s) of {user} may log in. The file has {count} key(s)."
    ));
    if ctx.host.os == Os::Windows && ctx.is_admin {
        let name = ctx.env.get("USERNAME").cloned();
        ctx.say(&format!(
            "The keys are for administrators, such as {}. An account that is not an \
             administrator needs its key in its own .ssh\\authorized_keys.",
            name.unwrap_or_else(|| "you".into())
        ));
    }
    Ok(count)
}

/// Sets the rights that the SSH server asks for.
fn protect(ctx: &mut Ctx<'_>, path: &Path) -> Result<()> {
    let p = path.to_string_lossy().into_owned();
    if ctx.host.os == Os::Windows {
        if ctx.is_admin {
            // The SIDs of Administrators and SYSTEM. A name such as
            // "Administrators" changes with the language of Windows.
            let out = ctx.change(
                "icacls",
                &[
                    &p,
                    "/inheritance:r",
                    "/grant",
                    "*S-1-5-32-544:F",
                    "/grant",
                    "*S-1-5-18:F",
                ],
            )?;
            if !out.success() {
                bail!("icacls failed: {}", out.reason());
            }
        }
        return Ok(());
    }
    let dir = path.parent().unwrap_or(path).to_string_lossy().into_owned();
    for (mode, path) in [("700", &dir), ("600", &p)] {
        let out = ctx.change("chmod", &[mode, path])?;
        if !out.success() {
            bail!("chmod {mode} {path} failed: {}", out.reason());
        }
    }
    if others_can_change(&ctx.home) {
        let home = ctx.home.display();
        bail!(
            "other users can change {home}, so the SSH server refuses the keys in it. \
             Run chmod go-w {home}, then run odd ssh --in again"
        );
    }
    Ok(())
}

/// True when the mode of a folder lets another user write in it.
fn others_can_change(dir: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        dir.metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o022 != 0)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::run::Output;
    use crate::testing::TestCtx;

    fn add_from_github(ctx: &mut Ctx<'_>, user: &str) -> Result<usize> {
        let keys = fetch(ctx, user)?;
        add(ctx, user, &keys)
    }

    const KEYS: &str = "ssh-ed25519 AAAA1\nssh-ed25519 AAAA2\n";

    fn host(os: Os) -> TestCtx {
        let t = TestCtx::new(os);
        t.http.page("https://github.com/you.keys", KEYS);
        t.runner.answer("chmod", &[], Output::ok(""));
        t.runner.answer("icacls", &[], Output::ok(""));
        std::fs::create_dir_all(t.home()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(t.home(), mode).unwrap();
        }
        t
    }

    #[test]
    fn adds_only_new_keys() {
        let mut t = host(Os::Linux);
        let file = t.home().join(".ssh/authorized_keys");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "ssh-ed25519 AAAA1\n").unwrap();
        add_from_github(&mut t.ctx(), "you").unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, "ssh-ed25519 AAAA1\nssh-ed25519 AAAA2\n");
    }

    #[test]
    fn a_line_counts_only_when_it_lets_a_person_log_in() {
        for line in [
            "ssh-ed25519 AAAAC3+/= you@box",
            "  ssh-rsa AAAAB3",
            "sk-ssh-ed25519@openssh.com AAAAG",
            "no-agent-forwarding,from=\"10.0.0.1, a b\" ssh-ed25519 AAAAC3 x",
            "environment=\"A=\\\"b c\\\"\" ssh-ed25519 AAAAC3",
        ] {
            assert!(lets_log_in(line), "{line}");
        }
        for line in [
            "",
            "# ssh-ed25519 AAAAC3",
            "  # ssh-ed25519 AAAAC3",
            "ssh-ed25519",
            "ssh-ed25519 you@box",
            "ssh-dss AAAAB3",
            "command=\"ls -l\" ssh-ed25519 AAAAC3",
            "cert-authority ssh-ed25519 AAAAC3",
            "restrict,EXPIRY-TIME=\"20200101\" ssh-ed25519 AAAAC3",
            "from=\"a ssh-ed25519 AAAAC3",
        ] {
            assert!(!lets_log_in(line), "{line}");
        }
    }

    #[test]
    fn a_page_that_is_not_a_list_of_keys_adds_nothing() {
        let mut t = host(Os::Linux);
        t.http
            .page("https://github.com/you.keys", "<html>Sorry</html>\n");
        assert!(add_from_github(&mut t.ctx(), "you").is_err());
        assert!(!t.home().join(".ssh/authorized_keys").exists());
    }

    #[test]
    fn gives_the_count_after_the_step() {
        let mut t = host(Os::Linux);
        assert_eq!(add_from_github(&mut t.ctx(), "you").unwrap(), 2);
        assert_eq!(add_from_github(&mut t.ctx(), "you").unwrap(), 2);
    }

    #[test]
    fn a_user_with_no_keys_adds_nothing() {
        let mut t = host(Os::Linux);
        t.http.page("https://github.com/nobody.keys", "");
        assert_eq!(add_from_github(&mut t.ctx(), "nobody").unwrap(), 0);
        assert!(!t.home().join(".ssh/authorized_keys").exists());
    }

    #[test]
    fn no_network_is_an_error() {
        let mut t = host(Os::Linux);
        *t.http.fail.borrow_mut() = true;
        assert!(add_from_github(&mut t.ctx(), "you").is_err());
    }

    #[test]
    fn windows_admin_uses_the_programdata_file() {
        let mut t = host(Os::Windows);
        assert_eq!(
            authorized_keys_path(&t.ctx()),
            t.sys(r"C:\ProgramData\ssh\administrators_authorized_keys")
        );
        t.is_admin = false;
        assert_eq!(
            authorized_keys_path(&t.ctx()),
            t.home().join(".ssh").join("authorized_keys")
        );
    }

    #[test]
    fn windows_says_which_accounts_the_keys_are_for() {
        let mut t = host(Os::Windows);
        t.env.insert("USERNAME".into(), "boss".into());
        add_from_github(&mut t.ctx(), "you").unwrap();
        let out = t.output();
        assert!(out.contains("administrators, such as boss"), "{out}");
    }

    #[test]
    fn windows_acl_uses_sids_not_names() {
        let mut t = host(Os::Windows);
        add_from_github(&mut t.ctx(), "you").unwrap();
        let call = t
            .runner
            .calls()
            .into_iter()
            .find(|c| c[0] == "icacls")
            .unwrap();
        assert!(call.contains(&"*S-1-5-32-544:F".to_owned()), "{call:?}");
        assert!(call.contains(&"*S-1-5-18:F".to_owned()), "{call:?}");
        assert!(
            !call.iter().any(|a| a.contains("Administrators")),
            "{call:?}"
        );
    }

    #[test]
    fn under_sudo_the_file_goes_to_the_person() {
        let mut t = host(Os::Linux);
        t.env.insert("SUDO_USER".into(), "you".into());
        t.runner.answer("chown", &[], Output::ok(""));
        add_from_github(&mut t.ctx(), "you").unwrap();
        assert!(
            t.runner
                .calls()
                .iter()
                .any(|c| c[0] == "chown" && c.contains(&"you".to_owned()))
        );
    }

    #[test]
    fn undo_puts_back_the_file() {
        let mut t = host(Os::Linux);
        add_from_github(&mut t.ctx(), "you").unwrap();
        let mut none = |_: &str, _: &str, _: &mut Ctx<'_>| Ok(());
        crate::state::undo(&mut t.ctx(), "ssh", &mut none).unwrap();
        assert!(!t.home().join(".ssh/authorized_keys").exists());
    }
}
