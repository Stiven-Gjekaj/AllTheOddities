//! Make the SSH server accept keys only, and refuse passwords.

use std::path::Path;

use anyhow::{Result, bail};

use crate::ctx::Ctx;
use crate::host::Os;
use crate::run::Output;
use crate::state::{self, Undo};

use super::NAME;

/// The SSH server on macOS and Linux.
pub const SSHD_UNIX: &str = "/usr/sbin/sshd";
/// The SSH server of Windows.
pub const SSHD_WINDOWS: &str = r"C:\Windows\System32\OpenSSH\sshd.exe";

/// The two settings. `ChallengeResponseAuthentication` and not
/// `KbdInteractiveAuthentication`: Windows 10 has OpenSSH 8.1, which does not
/// know the new name, and each later version still takes the old one.
const BODY: &str = "PasswordAuthentication no\nChallengeResponseAuthentication no";
const BLOCK: &str = "keys-only";

/// Turns off password login when at least one key may log in. `keys` is
/// the number of keys in the file, or the reason that odd could not read
/// them. On a failed check, it puts back the config and gives an error.
pub fn apply(ctx: &mut Ctx<'_>, keys: Result<usize, String>) -> Result<()> {
    match keys {
        Err(why) => {
            ctx.say(&format!("Passwords stay on: {why}"));
            return Ok(());
        }
        Ok(0) => {
            ctx.say("Passwords stay on: no key may log in yet, so odd does not lock you out.");
            return Ok(());
        }
        Ok(_) if for_root_only(ctx) => {
            ctx.say(
                "Passwords stay on: the keys are for root only, so each other account \
                 needs its password. Run odd ssh --in with sudo from the account that logs in.",
            );
            return Ok(());
        }
        Ok(_) => {}
    }
    let config = super::server::config_path(ctx);
    let Some(text) = state::read_text(&config)? else {
        bail!(
            "{} is not there, so odd cannot turn off passwords",
            config.display()
        );
    };
    let drop_in = ctx.sys_path("/etc/ssh/sshd_config.d/00-odd.conf");
    let (path, before, new) = if ctx.host.os != Os::Windows && reads_drop_ins(&text) {
        let before = state::read_text(&drop_in)?;
        let body = format!("# odd ssh: keys only. odd ssh --undo removes this file.\n{BODY}\n");
        (drop_in, before, body)
    } else {
        // The block goes to the top, for the same reason.
        let rest = crate::block::remove(&text, BLOCK, "#");
        let new = crate::block::upsert_before(&rest, BLOCK, BODY, "#", &|_: &str| true);
        (config.clone(), Some(text.clone()), new)
    };
    // Win32-OpenSSH of winget is in another folder than the server of Windows,
    // so ask the service for its program.
    let sshd = &match ctx.host.os {
        Os::Windows => super::server::service_program(ctx).unwrap_or(SSHD_WINDOWS.into()),
        _ => SSHD_UNIX.to_owned(),
    };
    if before.as_deref() == Some(new.as_str()) {
        // The last run can stop between the config and the restart. Then the
        // server still uses the old config.
        if !ctx.dry_run && ctx.query(sshd, &["-t"])?.success() {
            super::server::reload(ctx)?;
        }
        ctx.say("The SSH server accepts keys only already.");
        return Ok(());
    }
    crate::session::warn(ctx, "keys-only login");
    ctx.write_file(&path, &new)?;
    if !ctx.dry_run {
        let check = check_config(ctx, sshd, &new);
        let good = check.as_ref().is_ok_and(|o| o.success());
        if !good {
            match &before {
                Some(old) => ctx.write_file(&path, old)?,
                None => ctx.remove_file(&path)?,
            }
            let why = match check {
                Ok(o) => o.reason(),
                Err(e) => format!("{e:#}"),
            };
            bail!("the config did not turn off passwords, so odd put back the old one: {why}");
        }
    }
    // Recorded after the check, so a config that odd put back leaves no step.
    // Undo runs the newest step first: the config, the server, and then the
    // keys. So the server takes a password again before the keys go.
    state::record(ctx, NAME, state::reload_ssh())?;
    let step = Undo::RestoreFile {
        path,
        before,
        after_sha256: state::sha256_hex(new.as_bytes()),
    };
    state::record(ctx, NAME, step)?;
    super::server::restart(ctx)?;
    ctx.done("The SSH server accepts keys only.");
    ctx.done("Test a key login from a second window before you close this one.");
    Ok(())
}

/// True when the config reads the directory of the drop-in files first. sshd
/// keeps the first value that it reads. So the directory is of use only when
/// its line comes before each line about passwords and each Match.
fn reads_drop_ins(config: &str) -> bool {
    let mut lines = config.lines().map(|l| l.trim().to_lowercase());
    lines
        .find(|l| {
            l.starts_with("match ")
                || l.starts_with("passwordauthentication")
                || l.starts_with("kbdinteractiveauthentication")
                || l.starts_with("challengeresponseauthentication")
                || (l.starts_with("include") && l.contains("sshd_config.d"))
        })
        .is_some_and(|l| l.starts_with("include"))
}

/// Checks the config `new` that `odd` wrote: its syntax, that no password
/// counts, and that the server takes the keys.
fn check_config(ctx: &mut Ctx<'_>, sshd: &str, new: &str) -> Result<Output> {
    let syntax = check_syntax(ctx, sshd)?;
    if !syntax.success() {
        return Ok(syntax);
    }
    // sshd keeps the first value that it reads. Another file, such as
    // 50-cloud-init.conf of Ubuntu, can turn passwords on first. Ask sshd for
    // the value that it uses.
    let effective = match person(ctx) {
        // With a name, sshd also reads the Match blocks. On Windows it cannot
        // look up the groups of a person here.
        Some(name) if ctx.host.os != Os::Windows => {
            let spec = format!("user={name},host=localhost,addr=127.0.0.1");
            ctx.query(sshd, &["-T", "-C", &spec])?
        }
        _ => ctx.query(sshd, &["-T"])?,
    };
    let why = match still_on(&effective.stdout) {
        Some(line) => Some(format!("another file wins: sshd still says {line}")),
        None => refuses_keys(ctx, &effective.stdout, new),
    };
    Ok(why.map_or(effective, |why| Output::fail(1, &why)))
}

/// The value of a setting in the text of `sshd -T`.
fn setting<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines()
        .filter_map(|l| l.trim().split_once(' '))
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim())
}

/// The first setting of `sshd -T` with which the server still asks for a
/// password. PAM asks for it through the other two names, and a server has
/// only one of them or both.
fn still_on(text: &str) -> Option<String> {
    [
        "passwordauthentication",
        "kbdinteractiveauthentication",
        "challengeresponseauthentication",
    ]
    .into_iter()
    .find_map(|name| {
        let value = setting(text, name)?;
        (!value.eq_ignore_ascii_case("no")).then(|| format!("{name} {value}"))
    })
}

/// The account whose keys `odd` adds.
fn person<'a>(ctx: &'a Ctx<'_>) -> Option<&'a str> {
    let name = |key: &str| ctx.env.get(key).map(String::as_str);
    name("SUDO_USER").or_else(|| name("USER"))
}

/// Why the server would not take a key from the file that `odd` writes. `text`
/// is from `sshd -T`, and `config` is the text of the config file.
fn refuses_keys(ctx: &Ctx<'_>, text: &str, config: &str) -> Option<String> {
    if let Some(value) = setting(text, "pubkeyauthentication")
        && value.eq_ignore_ascii_case("no")
    {
        return Some("the server takes no key: sshd says pubkeyauthentication no".into());
    }
    // Each word is one way to log in, and a way can need several methods.
    if let Some(ways) = setting(text, "authenticationmethods")
        && !ways.split_whitespace().any(|way| {
            way == "any"
                || way
                    .split(',')
                    .all(|m| m.split(':').next() == Some("publickey"))
        })
    {
        return Some(format!(
            "a key alone is not enough: sshd says authenticationmethods {ways}"
        ));
    }
    let path = super::keys::authorized_keys_path(ctx);
    if ctx.host.os == Os::Windows {
        // The file of the administrators counts only through its Match block.
        let name = "administrators_authorized_keys";
        let named = |l: &str| !l.trim_start().starts_with('#') && l.contains(name);
        return (!config.lines().any(named))
            .then(|| format!("the server does not read {name}: no line of sshd_config names it"));
    }
    let files = setting(text, "authorizedkeysfile")?;
    let user = person(ctx).unwrap_or_default();
    let home = ctx.home.to_string_lossy();
    // An absolute path takes the place of the home directory in a join.
    let read = files.split_whitespace().any(|file| {
        let file = file.replace("%h", &home).replace("%u", user);
        ctx.home.join(file) == path
    });
    (!read).then(|| {
        format!(
            "the server does not read {}: sshd says authorizedkeysfile {files}",
            path.display()
        )
    })
}

/// True when root runs `odd` with no `sudo`, as after `su -`. Then the keys go
/// to the home directory of root, and no other account has one.
fn for_root_only(ctx: &Ctx<'_>) -> bool {
    let user = |name: &str| ctx.env.get(name).map(String::as_str);
    let root_home = ["/root", "/var/root"]
        .map(Path::new)
        .contains(&ctx.home.as_path());
    ctx.host.os != Os::Windows
        && user("SUDO_USER").is_none_or(|u| u == "root")
        && (root_home || user("USER") == Some("root"))
}

/// Runs `sshd -t`. A new SSH server can have no host key yet, and then the
/// check fails on a correct config. So `odd` makes the host keys that are
/// missing, and checks one more time. `ssh-keygen -A` keeps a key that exists.
fn check_syntax(ctx: &mut Ctx<'_>, sshd: &str) -> Result<Output> {
    let first = ctx.query(sshd, &["-t"])?;
    if first.success() || !first.reason().contains("no hostkeys available") {
        return Ok(first);
    }
    // On Windows, use the program next to the server. The ssh-keygen of PATH
    // can be the one of Git, which writes to another folder.
    let keygen = match sshd.rsplit_once('\\') {
        Some((dir, _)) => format!(r"{dir}\ssh-keygen.exe"),
        None => "ssh-keygen".into(),
    };
    let made = ctx.change(&keygen, &["-A"])?;
    if !made.success() {
        bail!("could not make the host keys: {}", made.reason());
    }
    ctx.say("odd made the missing host keys of the SSH server.");
    ctx.query(sshd, &["-t"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestCtx;

    const KEYGEN_UNIX: &str = "ssh-keygen";
    const KEYGEN_WINDOWS: &str = r"C:\Windows\System32\OpenSSH\ssh-keygen.exe";
    const WITH_INCLUDE: &str = "Include /etc/ssh/sshd_config.d/*.conf\nPort 22\n";
    const WINDOWS: &str = "Port 22\r\nMatch Group administrators\r\n       AuthorizedKeysFile __PROGRAMDATA__/ssh/administrators_authorized_keys\r\n";

    fn host(os: Os, config: &str) -> TestCtx {
        let mut t = TestCtx::new(os);
        let path = super::super::server::config_path(&t.ctx());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, config).unwrap();
        t.runner.answer(SSHD_UNIX, &["-t"], Output::ok(""));
        t.runner.answer(SSHD_WINDOWS, &["-t"], Output::ok(""));
        let effective = "port 22\npasswordauthentication no\nkbdinteractiveauthentication no\n";
        t.runner.answer(SSHD_UNIX, &["-T"], Output::ok(effective));
        t.runner
            .answer(SSHD_WINDOWS, &["-T"], Output::ok(effective));
        t.runner
            .answer("sc", &["qc"], Output::fail(1, "no service"));
        t.runner.answer("systemctl", &[], Output::ok(""));
        t.runner.answer("powershell", &[], Output::ok(""));
        t.runner.answer("chown", &[], Output::ok(""));
        t.runner.answer("ps", &[], Output::ok(""));
        t
    }

    fn config(t: &mut TestCtx) -> String {
        std::fs::read_to_string(super::super::server::config_path(&t.ctx())).unwrap()
    }

    fn checked(t: &TestCtx) -> bool {
        t.runner
            .calls()
            .iter()
            .any(|c| c.get(1).is_some_and(|a| a == "-t"))
    }

    #[test]
    fn no_keys_keeps_passwords_on() {
        let mut t = host(Os::Linux, WITH_INCLUDE);
        apply(&mut t.ctx(), Ok(0)).unwrap();
        assert!(!t.sys("/etc/ssh/sshd_config.d/00-odd.conf").exists());
        assert!(!checked(&t));
        assert!(t.output().contains("Passwords stay on"), "{}", t.output());
    }

    #[test]
    fn a_key_fetch_error_keeps_passwords_on() {
        let mut t = host(Os::Linux, WITH_INCLUDE);
        apply(&mut t.ctx(), Err("no network".into())).unwrap();
        assert!(!checked(&t));
        assert!(
            t.output().contains("Passwords stay on: no network"),
            "{}",
            t.output()
        );
    }

    #[test]
    fn keys_for_root_alone_keep_passwords_on() {
        let mut t = host(Os::Linux, WITH_INCLUDE);
        t.env.insert("USER".into(), "root".into());
        apply(&mut t.ctx(), Ok(1)).unwrap();
        assert!(!checked(&t));
        assert!(t.output().contains("for root only"), "{}", t.output());

        // Under sudo, the keys belong to the person who ran sudo.
        t.env.insert("SUDO_USER".into(), "you".into());
        apply(&mut t.ctx(), Ok(1)).unwrap();
        assert!(checked(&t));
    }

    #[test]
    fn uses_the_drop_in_when_the_config_includes_it() {
        let mut t = host(Os::Linux, WITH_INCLUDE);
        apply(&mut t.ctx(), Ok(1)).unwrap();
        let drop_in = std::fs::read_to_string(t.sys("/etc/ssh/sshd_config.d/00-odd.conf")).unwrap();
        assert!(drop_in.contains("PasswordAuthentication no"), "{drop_in}");
        assert_eq!(config(&mut t), WITH_INCLUDE);
        assert!(t.output().contains("second window"), "{}", t.output());
    }

    #[test]
    fn a_new_run_restarts_the_server_that_did_not_restart() {
        let mut t = host(Os::Windows, WINDOWS);
        t.runner
            .answer("sc", &["query"], Output::ok("STATE : 4  RUNNING"));
        let restart = ["-NoProfile", "-Command", "Restart-Service sshd"];
        t.runner
            .answer_once("powershell", &restart, Output::fail(1, "cannot stop"));
        assert!(apply(&mut t.ctx(), Ok(1)).is_err());
        apply(&mut t.ctx(), Ok(1)).unwrap();
        let calls = t.runner.calls();
        let count = calls.iter().filter(|c| c[1..] == restart).count();
        assert_eq!(count, 2);
    }

    #[test]
    fn another_file_that_turns_passwords_on_puts_back_the_config() {
        let mut t = host(Os::Linux, WITH_INCLUDE);
        t.runner.answer(
            SSHD_UNIX,
            &["-T"],
            Output::ok("passwordauthentication yes\n"),
        );
        let err = apply(&mut t.ctx(), Ok(1)).unwrap_err().to_string();
        assert!(err.contains("passwordauthentication yes"), "{err}");
        assert!(!t.sys("/etc/ssh/sshd_config.d/00-odd.conf").exists());
        assert!(
            !t.runner.calls().iter().any(|c| c[0] == "systemctl"),
            "no restart"
        );
    }

    /// Runs the step on a server whose `sshd -T` also says these lines. True
    /// when passwords are off.
    fn off_with(lines: &str) -> bool {
        let mut t = host(Os::Linux, WITH_INCLUDE);
        let text = format!("passwordauthentication no\n{lines}\n");
        t.runner.answer(SSHD_UNIX, &["-T"], Output::ok(&text));
        let done = apply(&mut t.ctx(), Ok(1)).is_ok();
        let off = t.sys("/etc/ssh/sshd_config.d/00-odd.conf").exists();
        assert_eq!(done, off, "{lines}: {}", t.output());
        off
    }

    #[test]
    fn a_server_that_still_asks_for_a_password_puts_back_the_config() {
        assert!(off_with(
            "kbdinteractiveauthentication no\nchallengeresponseauthentication no"
        ));
        assert!(!off_with("kbdinteractiveauthentication yes\nusepam yes"));
        assert!(!off_with("challengeresponseauthentication yes"));
    }

    #[test]
    fn a_server_that_does_not_take_the_keys_puts_back_the_config() {
        for good in [
            "pubkeyauthentication yes",
            "authorizedkeysfile .ssh/authorized_keys .ssh/authorized_keys2",
            "authorizedkeysfile /etc/ssh/keys/%u %h/.ssh/authorized_keys",
            "authenticationmethods any",
            "authenticationmethods publickey,password publickey",
        ] {
            assert!(off_with(good), "{good}");
        }
        for bad in [
            "pubkeyauthentication no",
            "authorizedkeysfile /etc/ssh/keys/%u",
            "authorizedkeysfile none",
            "authenticationmethods publickey,password",
            "authenticationmethods publickey,keyboard-interactive:pam",
        ] {
            assert!(!off_with(bad), "{bad}");
        }
    }

    #[test]
    fn sshd_answers_for_the_person_who_logs_in() {
        let mut t = host(Os::Linux, WITH_INCLUDE);
        t.env.insert("SUDO_USER".into(), "you".into());
        apply(&mut t.ctx(), Ok(1)).unwrap();
        let spec = "user=you,host=localhost,addr=127.0.0.1";
        let want = [SSHD_UNIX, "-T", "-C", spec];
        assert!(t.runner.calls().iter().any(|c| *c == want));
    }

    #[test]
    fn windows_wants_the_line_that_names_the_keys_of_administrators() {
        let mut t = host(Os::Windows, "Port 22\r\n#Match Group administrators\r\n");
        let err = apply(&mut t.ctx(), Ok(1)).unwrap_err().to_string();
        assert!(err.contains("administrators_authorized_keys"), "{err}");
        assert_eq!(config(&mut t), "Port 22\r\n#Match Group administrators\r\n");
    }

    #[test]
    fn the_drop_in_sorts_before_the_files_of_the_distribution() {
        // sshd keeps the first value that it reads, and it reads the files of
        // the directory in name order. 50-cloud-init.conf of Ubuntu says yes.
        let mut t = host(Os::Linux, WITH_INCLUDE);
        apply(&mut t.ctx(), Ok(1)).unwrap();
        let name = "00-odd.conf";
        assert!(name < "50-cloud-init.conf");
        assert!(t.sys("/etc/ssh/sshd_config.d").join(name).exists());
    }

    #[test]
    fn a_commented_include_does_not_count() {
        let mut t = host(
            Os::Linux,
            "#Include /etc/ssh/sshd_config.d/*.conf\nPort 22\n",
        );
        apply(&mut t.ctx(), Ok(1)).unwrap();
        assert!(!t.sys("/etc/ssh/sshd_config.d/00-odd.conf").exists());
        assert!(config(&mut t).contains("PasswordAuthentication no"));
    }

    #[test]
    fn goes_before_match_when_there_is_no_include() {
        let mut t = host(Os::Windows, WINDOWS);
        apply(&mut t.ctx(), Ok(1)).unwrap();
        let text = config(&mut t);
        let block = text.find("PasswordAuthentication no").unwrap();
        assert!(block < text.find("Match Group").unwrap(), "{text}");
        assert!(
            !text.replace("\r\n", "").contains('\n'),
            "CRLF kept: {text:?}"
        );
    }

    /// The first value of a setting in the config, as sshd reads it.
    fn first(text: &str) -> &str {
        let mut lines = text.lines();
        lines
            .find(|l| l.starts_with("PasswordAuthentication"))
            .unwrap()
    }

    #[test]
    fn goes_before_a_line_that_turns_passwords_on() {
        let old = "Port 22\nPasswordAuthentication yes\nUsePAM yes\n";
        for tail in ["", "include /etc/ssh/sshd_config.d/*.conf\n"] {
            let mut t = host(Os::Linux, &format!("{old}{tail}"));
            apply(&mut t.ctx(), Ok(1)).unwrap();
            let text = config(&mut t);
            assert_eq!(first(&text), "PasswordAuthentication no", "{text}");
            let mut none = |_: &str, _: &str, _: &mut crate::ctx::Ctx<'_>| Ok(());
            crate::state::undo(&mut t.ctx(), "ssh", &mut none).unwrap();
            assert_eq!(config(&mut t), format!("{old}{tail}"));
        }
    }

    #[test]
    fn a_block_of_an_older_version_moves_to_the_top() {
        let old = crate::block::upsert("PasswordAuthentication yes\n", BLOCK, BODY, "#");
        let mut t = host(Os::Linux, &old);
        apply(&mut t.ctx(), Ok(1)).unwrap();
        let text = config(&mut t);
        assert_eq!(first(&text), "PasswordAuthentication no", "{text}");
        assert_eq!(text.matches("PasswordAuthentication no").count(), 1);
    }

    #[test]
    fn a_failed_check_puts_back_the_config() {
        let mut t = host(Os::Windows, WINDOWS);
        t.runner.answer(
            SSHD_WINDOWS,
            &["-t"],
            Output::fail(255, "Bad configuration option"),
        );
        assert!(apply(&mut t.ctx(), Ok(1)).is_err());
        assert_eq!(config(&mut t), WINDOWS);
        assert!(
            !t.runner.calls().iter().any(|c| c[0] == "powershell"),
            "no restart"
        );
        assert!(
            crate::state::steps(&t.ctx(), "ssh").unwrap().is_empty(),
            "nothing to undo"
        );
    }

    #[test]
    fn windows_checks_with_the_programs_of_the_service() {
        let own = r"C:\Program Files\OpenSSH\sshd.exe";
        let keygen = r"C:\Program Files\OpenSSH\ssh-keygen.exe";
        let mut t = host(Os::Windows, WINDOWS);
        let qc = format!("        BINARY_PATH_NAME   : \"{own}\"\r\n");
        t.runner.answer("sc", &["qc", "sshd"], Output::ok(&qc));
        for args in [["-t"], ["-T"]] {
            let gone = Output::fail(1, "no such program");
            t.runner.answer(SSHD_WINDOWS, &args, gone);
            let good = Output::ok("passwordauthentication no\r\n");
            t.runner.answer(own, &args, good);
        }
        t.runner
            .answer_once(own, &["-t"], Output::fail(1, NO_HOST_KEYS));
        t.runner.answer(keygen, &["-A"], Output::ok(""));
        apply(&mut t.ctx(), Ok(1)).unwrap();
        assert!(t.runner.calls().iter().any(|c| c[0] == keygen));
    }

    const NO_HOST_KEYS: &str = "sshd: no hostkeys available -- exiting.";

    #[test]
    fn missing_host_keys_are_made_before_a_second_check() {
        for (os, text, sshd, keygen) in [
            (Os::Windows, WINDOWS, SSHD_WINDOWS, KEYGEN_WINDOWS),
            (Os::Linux, WITH_INCLUDE, SSHD_UNIX, KEYGEN_UNIX),
        ] {
            let mut t = host(os, text);
            t.runner
                .answer_once(sshd, &["-t"], Output::fail(1, NO_HOST_KEYS));
            t.runner.answer(keygen, &["-A"], Output::ok(""));
            apply(&mut t.ctx(), Ok(1)).unwrap();
            let mut calls = t.runner.calls();
            calls.retain(|c| c[0] != "sc");
            assert_eq!(
                calls[..3],
                [vec![sshd, "-t"], vec![keygen, "-A"], vec![sshd, "-t"]]
            );
            assert!(t.output().contains("accepts keys only"), "{}", t.output());
        }
    }

    #[test]
    fn a_failed_host_key_puts_back_the_config() {
        let mut t = host(Os::Windows, WINDOWS);
        t.runner
            .answer(SSHD_WINDOWS, &["-t"], Output::fail(1, NO_HOST_KEYS));
        t.runner
            .answer(KEYGEN_WINDOWS, &["-A"], Output::fail(1, "no rights"));
        let err = apply(&mut t.ctx(), Ok(1)).unwrap_err().to_string();
        assert!(err.contains("no rights"), "{err}");
        assert_eq!(config(&mut t), WINDOWS);
    }

    #[test]
    fn undo_turns_passwords_back_on() {
        let mut t = host(Os::Linux, WITH_INCLUDE);
        apply(&mut t.ctx(), Ok(1)).unwrap();
        let mut none = |_: &str, _: &str, _: &mut crate::ctx::Ctx<'_>| Ok(());
        crate::state::undo(&mut t.ctx(), "ssh", &mut none).unwrap();
        assert!(!t.sys("/etc/ssh/sshd_config.d/00-odd.conf").exists());
    }
}
