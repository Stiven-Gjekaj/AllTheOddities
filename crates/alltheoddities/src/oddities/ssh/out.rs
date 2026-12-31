//! The "out" part of `odd ssh`: connect from this computer to GitHub.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use clap::ArgMatches;

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::state;

use super::NAME;
use super::server::run_ok;

/// Does the out part. Gives `Exit::Failed` when GitHub does not accept the key.
pub fn run(m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
    // Under sudo, the key and the config would belong to root, and the
    // person could not use them.
    if ctx.host.os != Os::Windows && ctx.env.contains_key("SUDO_USER") {
        ctx.say("Run odd ssh --out without sudo, so the key belongs to you. It changed nothing.");
        return Ok(Exit::Usage);
    }
    let key = full_path(super::key_path(m, ctx), ctx.host.os)?;
    let os = ctx.host.os;
    let identity = identity(&key, os)?;
    let ssh_dir = ctx.home.join(".ssh");

    // 1. The directory. SSH refuses a directory that others can write to.
    ctx.make_dir(&ssh_dir)?;
    if os != Os::Windows {
        chmod(ctx, "700", &ssh_dir)?;
    }
    // The key can be in another directory. One that is there can be for other
    // people too, so odd does not change its mode.
    let dir = key.parent().filter(|d| !d.as_os_str().is_empty());
    if let Some(dir) = dir.filter(|d| !d.exists()) {
        ctx.make_private_dir(dir)?;
    }

    // 2. The key. A key that exists is kept: a deleted key cannot come back.
    if key.exists() {
        ctx.say(&format!("Key exists: {}. It is kept.", key.display()));
    } else {
        let comment = match m.get_one::<String>("comment") {
            Some(c) => c.clone(),
            None => default_comment(ctx),
        };
        let key_s = key.to_string_lossy().into_owned();
        let mut args = vec!["-q", "-t", "ed25519", "-C", &comment, "-f", &key_s];
        if m.get_flag("no-passphrase") {
            args.extend(["-N", ""]);
        }
        if ctx.interactive("ssh-keygen", &args)? != 0 {
            bail!("ssh-keygen failed");
        }
        ctx.say(&format!("Key made: {}", key.display()));
    }

    // 3. The config block.
    let config = ctx.home.join(".ssh").join("config");
    let mut body = vec![
        "Host github.com".to_owned(),
        "    HostName github.com".to_owned(),
        "    User git".to_owned(),
        format!("    IdentityFile {identity}"),
        "    IdentitiesOnly yes".to_owned(),
        "    AddKeysToAgent yes".to_owned(),
    ];
    if os == Os::MacOs {
        body.push("    UseKeychain yes".to_owned());
    }
    if state::upsert_block(
        ctx,
        NAME,
        &config,
        "github",
        &body.join("\n"),
        &|_: &str| false,
    )? {
        ctx.say(&format!("The GitHub block is in {}.", config.display()));
    }
    if os != Os::Windows {
        chmod(ctx, "600", &config)?;
    }

    // 4. The agent.
    let mut good = true;
    if let Err(e) = agent(ctx, &key) {
        ctx.say(&format!("odd {NAME}: {e:#}"));
        good = false;
    }

    // 5. Git on Windows.
    if os == Os::Windows
        && let Err(e) = git_ssh(ctx)
    {
        ctx.say(&format!("odd {NAME}: {e:#}"));
        good = false;
    }

    // 6. GitHub.
    send_key(ctx, &key)?;

    // 7. The test. GitHub ends the session with exit code 1 when the key is good.
    if ctx.dry_run {
        ctx.say("would run: ssh -T git@github.com");
        return Ok(Exit::Done);
    }
    let out = ctx.change(
        "ssh",
        &[
            "-o",
            "StrictHostKeyChecking=accept-new",
            "-o",
            "BatchMode=yes",
            "-T",
            "git@github.com",
        ],
    )?;
    let text = format!("{}{}", out.stdout, out.stderr);
    if text.contains("successfully authenticated") {
        ctx.say("GitHub accepts the key.");
        Ok(if good { Exit::Done } else { Exit::Failed })
    } else {
        ctx.say("GitHub does not accept the key yet:");
        ctx.say(text.trim());
        Ok(Exit::Failed)
    }
}

/// The absolute path of the key. The config needs it: SSH reads a relative
/// path from the directory that a person is in.
fn full_path(key: PathBuf, os: Os) -> Result<PathBuf> {
    // The tests give a path of Windows on another system too.
    let drive = os == Os::Windows && key.to_string_lossy().chars().nth(1) == Some(':');
    if drive {
        return Ok(key);
    }
    Ok(std::path::absolute(&key)?)
}

/// The path of the key as a value in the config of SSH. Without the quotes, a
/// space in the path is a fault, and then SSH stops for each host.
fn identity(key: &Path, os: Os) -> Result<String> {
    let path = key.to_string_lossy();
    let path = match os {
        Os::Windows => path.replace('\\', "/"),
        _ => path.into_owned(),
    };
    // SSH has no safe form for these in a value with quotes.
    if path.contains(['"', '\\', '\u{fffd}'])
        || path.contains("${")
        || path.contains(char::is_control)
    {
        bail!(
            "the config of SSH cannot hold the key path {path:?}. Give another path with \
             --key. odd changed nothing."
        );
    }
    Ok(format!("\"{}\"", path.replace('%', "%%")))
}

fn chmod(ctx: &mut Ctx<'_>, mode: &str, path: &Path) -> Result<()> {
    let out = ctx.change("chmod", &[mode, &path.to_string_lossy()])?;
    if !out.success() {
        bail!("chmod {mode} {} failed: {}", path.display(), out.reason());
    }
    Ok(())
}

fn default_comment(ctx: &Ctx<'_>) -> String {
    let user = ctx
        .env
        .get("USER")
        .or_else(|| ctx.env.get("USERNAME"))
        .cloned()
        .unwrap_or_default();
    let host = ctx
        .query("hostname", &[])
        .map(|o| o.stdout.trim().split('.').next().unwrap_or("").to_owned())
        .unwrap_or_default();
    format!("{user}@{host}")
}

fn agent(ctx: &mut Ctx<'_>, key: &Path) -> Result<()> {
    let key_s = key.to_string_lossy().into_owned();
    match ctx.host.os {
        Os::MacOs => {
            if ctx.interactive("ssh-add", &["--apple-use-keychain", &key_s])? != 0 {
                ctx.say("The agent did not take the key.");
            }
        }
        Os::Linux => {
            if ctx.env.contains_key("SSH_AUTH_SOCK") {
                if ctx.interactive("ssh-add", &[&key_s])? != 0 {
                    ctx.say("The agent did not take the key.");
                }
            } else {
                ctx.say("No SSH agent runs. Start one with: eval \"$(ssh-agent -s)\"");
            }
        }
        Os::Windows => {
            let running = |ctx: &Ctx<'_>| {
                ctx.query("sc", &["query", "ssh-agent"])
                    .is_ok_and(|o| o.stdout.contains("RUNNING"))
            };
            if !running(ctx) {
                let disabled = ctx
                    .query("sc", &["qc", "ssh-agent"])
                    .is_ok_and(|o| o.stdout.contains("DISABLED"));
                if ctx.is_admin {
                    run_ok(ctx, "sc", &["config", "ssh-agent", "start=", "auto"])?;
                    run_ok(ctx, "sc", &["start", "ssh-agent"])?;
                    ctx.done("The ssh-agent service runs, and starts with Windows.");
                } else if disabled || !ctx.change("sc", &["start", "ssh-agent"])?.success() {
                    ctx.say("The ssh-agent service is off. Run odd ssh --out one time as an administrator to turn it on.");
                    return Ok(());
                }
            }
            if ctx.interactive("ssh-add", &[&key_s])? != 0 {
                ctx.say("The agent did not take the key.");
            }
        }
    }
    Ok(())
}

/// The ssh that uses the agent of Windows: the one of Windows, or one that
/// is not in the directory of Git, such as Win32-OpenSSH.
fn windows_ssh(ctx: &Ctx<'_>) -> Option<String> {
    const SSH: &str = r"C:\Windows\System32\OpenSSH\ssh.exe";
    if ctx.sys_path(SSH).exists() {
        return Some(SSH.to_owned());
    }
    let found = ctx.query("where", &["ssh"]).ok()?;
    let of_git = |path: &str| {
        let path = path.to_lowercase();
        path.contains(r"\git\") || path.contains(r"\usr\bin\")
    };
    let mut lines = found.stdout.lines().map(str::trim);
    lines
        .find(|l| !l.is_empty() && !of_git(l))
        .map(str::to_owned)
}

/// Git for Windows has its own ssh, which does not use the agent of Windows.
/// So Git asks for the passphrase each time. The ssh of Windows fixes it.
fn git_ssh(ctx: &mut Ctx<'_>) -> Result<()> {
    if !ctx.runner.on_path("git") {
        return Ok(());
    }
    let now = ctx.query("git", &["config", "--global", "core.sshCommand"])?;
    if now.success() && !now.stdout.trim().is_empty() {
        ctx.say(&format!(
            "Git uses this ssh already: {}. It is kept.",
            now.stdout.trim()
        ));
        return Ok(());
    }
    let Some(ssh) = windows_ssh(ctx) else {
        ctx.say("Windows has no ssh of its own, so Git keeps the one that it uses.");
        return Ok(());
    };
    // Git gives the value to a shell, which splits it at a space.
    let mut ssh = ssh.replace('\\', "/");
    if ssh.contains(' ') {
        ssh = format!("\"{ssh}\"");
    }
    let undo = ["config", "--global", "--unset", "core.sshCommand"];
    state::change_value(
        ctx,
        NAME,
        &["git", "config", "--global", "core.sshCommand"],
        ("git", undo.map(String::from).to_vec()),
        &mut |ctx| run_ok(ctx, "git", &["config", "--global", "core.sshCommand", &ssh]),
    )?;
    ctx.done(&format!("Git uses {ssh} now."));
    Ok(())
}

fn send_key(ctx: &mut Ctx<'_>, key: &Path) -> Result<()> {
    let public = format!("{}.pub", key.to_string_lossy());
    let signed_in = ctx.runner.on_path("gh")
        && ctx
            .query("gh", &["auth", "status"])
            .is_ok_and(|o| o.success());
    if signed_in {
        let title = ctx
            .query("hostname", &[])
            .map(|o| o.stdout.trim().split('.').next().unwrap_or("").to_owned())
            .unwrap_or_default();
        let out = ctx.change("gh", &["ssh-key", "add", &public, "--title", &title])?;
        if out.success() {
            ctx.say(&format!("The key is on GitHub with the title \"{title}\"."));
        } else {
            ctx.say("gh did not add the key. GitHub can have it already.");
        }
    } else {
        ctx.say("gh is not signed in. Add this key at https://github.com/settings/ssh/new:");
        let text = std::fs::read_to_string(&public).unwrap_or_default();
        ctx.say(text.trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::exit::Exit;
    use crate::host::Os;
    use crate::oddity::dispatch;
    use crate::run::Output;
    use crate::testing::TestCtx;

    const OK_TEXT: &str =
        "Hi you! You've successfully authenticated, but GitHub does not provide shell access.";

    const WINDOWS_SSH: &str = "C:/Windows/System32/OpenSSH/ssh.exe";

    fn odd(t: &mut TestCtx, args: &[&str]) -> Exit {
        let argv = ["odd", "ssh", "--out"]
            .iter()
            .chain(args)
            .map(Into::into)
            .collect();
        dispatch(argv, &mut t.ctx(), &[&super::super::Ssh])
    }

    /// A host where each command works, gh is not signed in, and GitHub
    /// accepts the key.
    fn host(os: Os) -> TestCtx {
        let mut t = TestCtx::new(os);
        for p in ["chmod", "ssh-keygen", "ssh-add", "hostname"] {
            t.runner.answer(p, &[], Output::ok("box\n"));
        }
        t.runner.answer(
            "ssh",
            &[],
            Output {
                status: 1,
                stdout: String::new(),
                stderr: OK_TEXT.into(),
            },
        );
        t.runner.answer(
            "sc",
            &["query"],
            Output::ok("        STATE              : 4  RUNNING\n"),
        );
        t.runner.answer(
            "where",
            &[],
            Output::ok("C:\\Windows\\System32\\OpenSSH\\ssh.exe\r\n"),
        );
        t.runner.answer(
            "git",
            &["config", "--global", "core.sshCommand"],
            Output::fail(1, ""),
        );
        t.runner.answer(
            "git",
            &["config", "--global", "core.sshCommand", WINDOWS_SSH],
            Output::ok(""),
        );
        t.runner
            .answer("git", &["config", "--global", "--unset"], Output::ok(""));
        t.env.insert("USER".into(), "you".into());
        t
    }

    fn keygen(t: &TestCtx) -> Option<Vec<String>> {
        t.runner.calls().into_iter().find(|c| c[0] == "ssh-keygen")
    }

    fn config(t: &TestCtx) -> String {
        std::fs::read_to_string(t.home().join(".ssh/config")).unwrap()
    }

    #[test]
    fn under_sudo_out_stops_before_a_change() {
        let mut t = host(Os::Linux);
        t.env.insert("SUDO_USER".into(), "you".into());
        assert_eq!(odd(&mut t, &[]), Exit::Usage);
        assert!(t.runner.calls().is_empty());
        assert!(t.output().contains("without sudo"), "{}", t.output());
    }

    #[test]
    fn the_key_option_keeps_the_mode_of_a_folder_that_was_there() {
        let mut t = host(Os::Linux);
        let shared = t.dir.path().join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let key = shared.join("k").to_string_lossy().into_owned();
        assert_eq!(odd(&mut t, &["--key", &key]), Exit::Done);
        let ssh_dir = t.home().join(".ssh").to_string_lossy().into_owned();
        let modes: Vec<_> = t.runner.calls();
        let dirs: Vec<_> = modes.iter().filter(|c| c.contains(&"700".into())).collect();
        assert_eq!(dirs, [&["chmod", "700", &ssh_dir].map(str::to_owned)]);
    }

    #[test]
    fn a_folder_that_odd_makes_for_the_key_is_private() {
        let mut t = host(Os::Linux);
        let dir = t.dir.path().join("new");
        let key = dir.join("k").to_string_lossy().into_owned();
        assert_eq!(odd(&mut t, &["--key", &key]), Exit::Done);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        assert!(dir.is_dir());
    }

    #[test]
    fn a_relative_key_path_becomes_absolute() {
        let mut t = host(Os::Linux);
        t.dry_run = true;
        assert_eq!(odd(&mut t, &["--key", "k"]), Exit::Done);
        let full = std::env::current_dir().unwrap().join("k");
        let want = format!("-f {}", full.display());
        assert!(t.output().contains(&want), "{}", t.output());
    }

    #[test]
    fn out_makes_the_key_with_the_comment() {
        let mut t = host(Os::Linux);
        assert_eq!(
            odd(&mut t, &["--comment", "test@test", "--no-passphrase"]),
            Exit::Done
        );
        let call = keygen(&t).unwrap();
        assert!(
            call.windows(2).any(|w| w == ["-C", "test@test"]),
            "{call:?}"
        );
        assert!(call.windows(2).any(|w| w == ["-N", ""]), "{call:?}");
    }

    #[test]
    fn without_no_passphrase_ssh_keygen_asks_for_it() {
        let mut t = host(Os::Linux);
        odd(&mut t, &[]);
        assert!(!keygen(&t).unwrap().contains(&"-N".to_owned()));
    }

    #[test]
    fn out_keeps_an_existing_key() {
        let mut t = host(Os::Linux);
        std::fs::create_dir_all(t.home().join(".ssh")).unwrap();
        std::fs::write(t.home().join(".ssh/id_ed25519"), "key").unwrap();
        odd(&mut t, &[]);
        assert!(keygen(&t).is_none());
    }

    #[test]
    fn out_keeps_the_old_config_entry() {
        let mut t = host(Os::Linux);
        std::fs::create_dir_all(t.home().join(".ssh")).unwrap();
        std::fs::write(
            t.home().join(".ssh/config"),
            "Host old\n    HostName old.example",
        )
        .unwrap();
        odd(&mut t, &[]);
        let text = config(&t);
        assert!(
            text.contains("Host old\n    HostName old.example\n"),
            "{text}"
        );
        assert!(text.contains("Host github.com"), "{text}");
    }

    #[test]
    fn out_twice_gives_one_block() {
        let mut t = host(Os::Linux);
        odd(&mut t, &[]);
        odd(&mut t, &[]);
        assert_eq!(config(&t).matches("Host github.com").count(), 1);
    }

    #[test]
    fn use_keychain_on_macos_only() {
        let mut mac = host(Os::MacOs);
        odd(&mut mac, &[]);
        assert!(config(&mac).contains("UseKeychain yes"));
        let mut linux = host(Os::Linux);
        odd(&mut linux, &[]);
        assert!(!config(&linux).contains("UseKeychain"));
    }

    #[test]
    fn the_key_path_has_forward_slashes() {
        let mut t = host(Os::Windows);
        t.runner.with_path(&["git"]);
        odd(&mut t, &["--key", r"C:\Users\you\.ssh\id_ed25519"]);
        assert!(
            config(&t).contains("IdentityFile \"C:/Users/you/.ssh/id_ed25519\"\n"),
            "{}",
            config(&t)
        );
    }

    #[test]
    fn the_key_path_in_the_config_has_quotes() {
        for (path, want) in [
            ("/a b/k", "\"/a b/k\""),
            ("/a/50%d", "\"/a/50%%d\""),
            ("/a#b/k", "\"/a#b/k\""),
        ] {
            assert_eq!(super::identity(path.as_ref(), Os::Linux).unwrap(), want);
        }
        let win = super::identity(r"C:\Users\Ann Lee\k".as_ref(), Os::Windows);
        assert_eq!(win.unwrap(), "\"C:/Users/Ann Lee/k\"");
    }

    #[test]
    fn a_key_path_that_the_config_cannot_hold_stops_before_a_change() {
        for name in ["a\"b", "a\nHost *", "a${HOME}", r"a\b"] {
            let mut t = host(Os::Linux);
            let key = t.dir.path().join(name).to_string_lossy().into_owned();
            assert_eq!(odd(&mut t, &["--key", &key]), Exit::Failed, "{name}");
            assert!(t.runner.calls().is_empty(), "{name}");
            assert!(!t.home().join(".ssh").exists(), "{name}");
        }
    }

    #[test]
    fn windows_sets_git_ssh_only_when_unset() {
        let mut t = host(Os::Windows);
        t.runner.with_path(&["git"]);
        odd(&mut t, &[]);
        let set = t
            .runner
            .calls()
            .into_iter()
            .find(|c| c.len() == 5 && c[0] == "git");
        assert_eq!(set.unwrap()[4], "C:/Windows/System32/OpenSSH/ssh.exe");

        let mut u = host(Os::Windows);
        u.runner.with_path(&["git"]);
        u.runner.answer(
            "git",
            &["config", "--global", "core.sshCommand"],
            Output::ok("plink\n"),
        );
        odd(&mut u, &[]);
        assert!(
            !u.runner
                .calls()
                .iter()
                .any(|c| c.len() == 5 && c[0] == "git")
        );
    }

    #[test]
    fn a_failed_step_on_windows_is_not_a_success() {
        let stopped = Output::ok("        STATE              : 1  STOPPED\n");
        let denied = Output {
            stdout: "[SC] OpenService FAILED 5:\r\n\r\nAccess is denied.\r\n".into(),
            ..Output::fail(5, "")
        };
        let set = ["config", "--global", "core.sshCommand", WINDOWS_SSH];

        let mut t = host(Os::Windows);
        t.runner.answer("sc", &["query"], stopped.clone());
        t.runner.answer("sc", &["qc"], Output::ok(""));
        t.runner.answer("sc", &["config"], Output::ok(""));
        t.runner.answer("sc", &["start"], denied.clone());
        assert_eq!(odd(&mut t, &[]), Exit::Failed);
        assert!(!t.output().contains("service runs"), "{}", t.output());
        assert!(t.output().contains("FAILED 5"), "{}", t.output());
        assert!(t.output().contains("GitHub accepts"), "{}", t.output());

        let mut t = host(Os::Windows);
        t.runner.with_path(&["git"]);
        t.runner
            .answer("git", &set, Output::fail(255, "could not lock config file"));
        assert_eq!(odd(&mut t, &[]), Exit::Failed);
        assert!(!t.output().contains("Git uses"), "{}", t.output());
        assert!(t.output().contains("could not lock"), "{}", t.output());

        // A person who is no administrator may not start the service.
        let mut t = host(Os::Windows);
        t.is_admin = false;
        t.runner.answer("sc", &["query"], stopped);
        t.runner.answer("sc", &["qc"], Output::ok(""));
        t.runner.answer("sc", &["start"], denied);
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        assert!(t.output().contains("administrator"), "{}", t.output());
        assert!(!t.runner.calls().iter().any(|c| c[0] == "ssh-add"));
    }

    /// The value that odd gives to `core.sshCommand`, with these lines of
    /// `where ssh`.
    fn ssh_of_git(lines: &str, windows_has_it: bool) -> (Option<String>, String) {
        let mut t = host(Os::Windows);
        t.runner.with_path(&["git"]);
        t.runner.answer("where", &[], Output::ok(lines));
        let get = ["config", "--global", "core.sshCommand"];
        for value in [
            "C:/Program Files/Git/usr/bin/ssh.exe",
            "\"C:/Program Files/OpenSSH/ssh.exe\"",
        ] {
            t.runner
                .answer("git", &[&get[..], &[value]].concat(), Output::ok(""));
        }
        if windows_has_it {
            let path = t.sys(r"C:\Windows\System32\OpenSSH\ssh.exe");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        super::git_ssh(&mut t.ctx()).unwrap();
        let calls = t.runner.calls();
        let set = calls.into_iter().find(|c| c.len() == 5 && c[0] == "git");
        (set.map(|c| c[4].clone()), t.output())
    }

    #[test]
    fn git_gets_the_ssh_of_windows_and_not_its_own() {
        let git = "C:\\Program Files\\Git\\usr\\bin\\ssh.exe\r\n";
        let winget = "C:\\Program Files\\OpenSSH\\ssh.exe\r\n";
        let (set, _) = ssh_of_git(git, true);
        assert_eq!(set.as_deref(), Some(WINDOWS_SSH));
        let (set, _) = ssh_of_git(&format!("{git}{winget}"), false);
        assert_eq!(set.unwrap(), "\"C:/Program Files/OpenSSH/ssh.exe\"");
        let (set, out) = ssh_of_git(git, false);
        assert_eq!(set, None);
        assert!(out.contains("no ssh of its own"), "{out}");
    }

    #[test]
    fn a_disabled_agent_without_admin_says_how_to_turn_it_on() {
        let mut t = host(Os::Windows);
        t.is_admin = false;
        t.runner.answer(
            "sc",
            &["query"],
            Output::ok("        STATE              : 1  STOPPED\n"),
        );
        t.runner.answer(
            "sc",
            &["qc"],
            Output::ok("        START_TYPE         : 4   DISABLED\n"),
        );
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        assert!(t.output().contains("administrator"), "{}", t.output());
        assert!(!t.runner.calls().iter().any(|c| c[0] == "ssh-add"));
    }

    #[test]
    fn gh_signed_in_adds_the_key() {
        let mut t = host(Os::Linux);
        t.runner.with_path(&["gh"]);
        t.runner.answer("gh", &["auth"], Output::ok(""));
        t.runner.answer("gh", &["ssh-key"], Output::ok(""));
        odd(&mut t, &[]);
        assert!(
            t.runner
                .calls()
                .iter()
                .any(|c| c[0] == "gh" && c[1] == "ssh-key")
        );
    }

    #[test]
    fn without_gh_it_prints_the_link() {
        let mut t = host(Os::Linux);
        odd(&mut t, &["--no-passphrase"]);
        assert!(
            t.output().contains("https://github.com/settings/ssh/new"),
            "{}",
            t.output()
        );
    }

    #[test]
    fn the_test_reads_success_from_exit_1() {
        let mut t = host(Os::Linux);
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        assert!(
            t.output().contains("GitHub accepts the key."),
            "{}",
            t.output()
        );
    }

    #[test]
    fn a_refused_key_fails() {
        let mut t = host(Os::Linux);
        t.runner.answer(
            "ssh",
            &[],
            Output::fail(255, "git@github.com: Permission denied (publickey)."),
        );
        assert_eq!(odd(&mut t, &[]), Exit::Failed);
        assert!(t.output().contains("Permission denied"), "{}", t.output());
    }

    #[test]
    fn undo_removes_the_block_and_keeps_the_key() {
        let mut t = host(Os::Linux);
        odd(&mut t, &["--no-passphrase"]);
        std::fs::write(t.home().join(".ssh/id_ed25519"), "key").unwrap();
        let argv = ["odd", "ssh", "--undo"].iter().map(Into::into).collect();
        assert_eq!(
            dispatch(argv, &mut t.ctx(), &[&super::super::Ssh]),
            Exit::Done
        );
        assert!(!t.home().join(".ssh/config").exists());
        assert!(t.home().join(".ssh/id_ed25519").exists());
    }

    #[test]
    fn undo_keeps_a_git_setting_that_the_person_set_later() {
        let get = ["config", "--global", "core.sshCommand"];
        let set = ["config", "--global", "core.sshCommand", "C:"];
        let mut t = host(Os::Windows);
        t.runner.with_path(&["git"]);
        t.runner
            .answer("git", &[&set[..3], &["C:/x"]].concat(), Output::ok(""));
        t.runner.answer("git", &set, Output::ok(""));
        t.runner.answer("where", &[], Output::ok("C:\\x\r\n"));
        // It is not set: for the check, and then for the record.
        t.runner.answer_once("git", &get, Output::fail(1, ""));
        t.runner.answer_once("git", &get, Output::fail(1, ""));
        t.runner.answer("git", &get, Output::ok("C:/x\n"));
        super::git_ssh(&mut t.ctx()).unwrap();
        t.runner.answer("git", &get, Output::ok("plink\n"));
        odd(&mut t, &["--undo"]);
        let calls = t.runner.calls();
        assert!(!calls.iter().any(|c| c.contains(&"--unset".into())));
    }
}
