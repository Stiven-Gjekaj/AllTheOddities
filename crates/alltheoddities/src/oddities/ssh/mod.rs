//! `odd ssh`: make SSH ready, out from this computer and in to it.
//!
//! Three parts, in this order: out (connect from this computer to GitHub),
//! in (let other computers connect to this one), and Tailscale (reach this
//! computer from anywhere). With no part flag, `odd ssh` asks about each.

pub mod interrupt;
pub mod keys;
pub mod keys_only;
pub mod out;
pub mod server;
pub mod tailscale;

use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{Arg, ArgAction, ArgMatches, Command};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;
use crate::state::{self, Undo};

pub const NAME: &str = "ssh";

/// `odd ssh`.
pub struct Ssh;

fn flag(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .action(ArgAction::SetTrue)
        .help(help)
}

fn value(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name).long(name).value_name("VALUE").help(help)
}

/// The parts that this run does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Parts {
    pub out: bool,
    pub inbound: bool,
    pub tailscale: bool,
}

impl Parts {
    fn from_flags(m: &ArgMatches) -> Option<Parts> {
        let p = Parts {
            out: m.get_flag("out"),
            inbound: m.get_flag("in"),
            tailscale: m.get_flag("tailscale"),
        };
        (p != Parts::default()).then_some(p)
    }
}

/// Prints how to run the parts again with the options of the person. The out
/// part refuses sudo, so on macOS and Linux it has a line of its own.
fn say_again(m: &ArgMatches, parts: Parts, ctx: &mut Ctx<'_>) {
    let line = |parts: &[(bool, &str, &[&str])]| {
        let mut args = vec![NAME.to_owned()];
        for (_, part, _) in parts.iter().filter(|p| p.0) {
            args.push(format!("--{part}"));
        }
        for name in parts.iter().filter(|p| p.0).flat_map(|p| p.2) {
            match *name {
                "comment" | "key" | "github-user" => {
                    if let Some(value) = m.get_one::<String>(name) {
                        args.extend([format!("--{name}"), value.clone()]);
                    }
                }
                _ if m.get_flag(name) => args.push(format!("--{name}")),
                _ => {}
            }
        }
        if m.get_flag("yes") {
            args.push("--yes".into());
        }
        args
    };
    let out: (bool, &str, &[&str]) = (parts.out, "out", &["no-passphrase", "comment", "key"]);
    let inbound: (bool, &str, &[&str]) = (parts.inbound, "in", &["keep-passwords", "github-user"]);
    let tailscale: (bool, &str, &[&str]) = (parts.tailscale, "tailscale", &["tailscale-ssh"]);
    if ctx.host.os == Os::Windows {
        ctx.say_run_again(&line(&[out, inbound, tailscale]));
        return;
    }
    ctx.say_run_again(&line(&[inbound, tailscale]));
    if parts.out {
        let again = ctx.command_line(&line(&[out]));
        ctx.say(&format!("Then run without sudo: {again}"));
    }
}

/// The path of the key: `--key`, or `~/.ssh/id_ed25519`.
pub fn key_path(m: &ArgMatches, ctx: &Ctx<'_>) -> PathBuf {
    m.get_one::<String>("key")
        .map(PathBuf::from)
        .unwrap_or_else(|| ctx.home.join(".ssh").join("id_ed25519"))
}

/// Does the in part. Gives false when a step for the keys failed.
fn inbound(m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<bool> {
    let user = match m.get_one::<String>("github-user") {
        Some(u) => Some(u.clone()),
        None => ctx
            .ask
            .text("Which GitHub user may log in with their public keys?", None),
    };
    // The keys come before the server. With a wrong name, a new server would
    // take passwords and have no key.
    let new = match &user {
        Some(user) => match keys::fetch(ctx, user) {
            Ok(new) => new,
            Err(e) => {
                ctx.say(&format!("odd {NAME}: {e:#}"));
                ctx.say("The in part changed nothing.");
                return Ok(false);
            }
        },
        None => {
            ctx.say("No GitHub user: odd adds no key.");
            Vec::new()
        }
    };
    server::enable(ctx)?;
    let count = match &user {
        Some(user) => keys::add(ctx, user, &new).map_err(|e| format!("{e:#}")),
        None => keys::present(ctx).map_err(|e| format!("{e:#}")),
    };
    let mut good = count.is_ok();
    if !m.get_flag("keep-passwords") {
        if let Err(e) = keys_only::apply(ctx, count) {
            ctx.say(&format!("odd {NAME}: {e:#}"));
            good = false;
        }
    } else if let Err(why) = count {
        ctx.say(&format!("odd {NAME}: {why}"));
    }
    Ok(good)
}

impl Oddity for Ssh {
    fn name(&self) -> &'static str {
        NAME
    }
    fn summary(&self) -> &'static str {
        "Make SSH ready: connect out to GitHub, let others connect in, and join Tailscale."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::MacOs, Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd.arg(flag(
            "out",
            "Make a key and connect from this computer to GitHub",
        ))
        .arg(flag(
            "in",
            "Let other computers connect to this one (needs an administrator)",
        ))
        .arg(flag(
            "tailscale",
            "Join Tailscale with an ephemeral auth key",
        ))
        .arg(flag(
            "tailscale-ssh",
            "Let Tailscale SSH serve the connections (macOS, Linux)",
        ))
        .arg(flag(
            "keep-passwords",
            "Keep password login on, with the keys",
        ))
        .arg(flag("no-passphrase", "Make the key with no passphrase"))
        .arg(value(
            "comment",
            "The comment of the key. The default is user@host",
        ))
        .arg(value(
            "key",
            "The path of the key. The default is ~/.ssh/id_ed25519",
        ))
        .arg(value(
            "github-user",
            "The GitHub user whose public keys may log in",
        ))
    }
    fn keep_step(&self, step: &Undo, skipped: &[Undo]) -> Option<String> {
        let changes = |step: &Undo, name: &str| matches!(step, Undo::RestoreFile { path, .. } if path.to_string_lossy().contains(name));
        let reload = state::reload_ssh();
        let config = skipped.iter().any(|s| changes(s, "sshd_config"));
        if *step == reload {
            return config.then(|| "the config of the SSH server is not back yet".to_owned());
        }
        (changes(step, "authorized_keys") && (config || skipped.contains(&reload)))
            .then(|| "the SSH server takes no password yet, so odd keeps the keys".to_owned())
    }
    fn before_undo(&self, ctx: &mut Ctx<'_>) {
        // The out part changes the connections from this computer only.
        let of_out = |step: &Undo| match step {
            Undo::RemoveBlock { .. } => true,
            Undo::SetValue { program, .. } => program == "git",
            _ => false,
        };
        if state::steps(ctx, NAME).is_ok_and(|steps| !steps.iter().all(of_out)) {
            crate::session::warn(ctx, "undo of the SSH server or of Tailscale");
        }
    }
    fn undo_call(&self, action: &str, _arg: &str, ctx: &mut Ctx<'_>) -> Result<()> {
        match action {
            state::RELOAD => server::reload(ctx),
            _ => bail!("odd {NAME} has no undo step named {action}"),
        }
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        let parts = match Parts::from_flags(m) {
            Some(p) => p,
            None => Parts {
                out: ctx.ask.yes_no(
                    "Make SSH ready to connect from this computer to GitHub?",
                    true,
                ),
                inbound: ctx.ask.yes_no(
                    "Let other computers connect to this one with SSH? It needs an administrator.",
                    false,
                ),
                tailscale: ctx.ask.yes_no(
                    "Join Tailscale, so you can reach this computer from anywhere?",
                    false,
                ),
            },
        };
        // The check is here and not in needs_admin: the answers of the person
        // can add a part, and the line to run again depends on the parts.
        ctx.system_change = parts.inbound || parts.tailscale;
        if ctx.system_change && !ctx.is_admin && !ctx.dry_run {
            ctx.say("This part of odd ssh needs an administrator. It changed nothing.");
            say_again(m, parts, ctx);
            return Ok(Exit::NeedsAdmin);
        }
        if !ctx.dry_run {
            tailscale::delete_old_keys(ctx);
        }
        let mut exit = Exit::Done;
        if parts.out {
            exit = out::run(m, ctx)?;
        }
        // Passwords stay on after a failure. So the Tailscale part still runs,
        // and the exit code is 1.
        if parts.inbound && !inbound(m, ctx)? {
            exit = Exit::Failed;
        }
        if parts.tailscale {
            tailscale::join(m, ctx)?;
        }
        Ok(exit)
    }
}

#[cfg(test)]
mod tests {
    use crate::exit::Exit;
    use crate::host::Os;
    use crate::oddity::dispatch;
    use crate::run::Output;
    use crate::testing::TestCtx;

    fn odd(t: &mut TestCtx, args: &[&str]) -> Exit {
        let argv = ["odd", "ssh"].iter().chain(args).map(Into::into).collect();
        dispatch(argv, &mut t.ctx(), &[&super::Ssh])
    }

    fn linux_server_on() -> TestCtx {
        let mut t = TestCtx::new(Os::Linux);
        t.distro = Some("ubuntu".into());
        t.runner.answer("systemctl", &[], Output::ok("active\n"));
        t.runner.answer("chmod", &[], Output::ok(""));
        t.http
            .page("https://github.com/you.keys", "ssh-ed25519 AAAA1\n");
        make_home(&t);
        t
    }

    /// Makes a home directory with the mode 755. The mode of a new one depends
    /// on the settings of the person who runs the tests.
    fn make_home(t: &TestCtx) {
        std::fs::create_dir_all(t.home()).unwrap();
        set_mode(&t.home(), 0o755);
    }

    fn set_mode(path: &std::path::Path, mode: u32) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        let _ = (path, mode);
    }

    fn ran(t: &TestCtx, call: &[&str]) -> bool {
        t.runner.calls().iter().any(|c| c == call)
    }

    fn put(path: &std::path::Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// As `linux_server_on`, with a config that includes the drop-in
    /// directory, and an `sshd` that finds no fault in it.
    fn ssh_host() -> TestCtx {
        let t = linux_server_on();
        let sshd = crate::oddities::ssh::keys_only::SSHD_UNIX;
        t.runner.answer(sshd, &["-t"], Output::ok(""));
        t.runner
            .answer(sshd, &["-T"], Output::ok("passwordauthentication no\n"));
        put(
            &t.sys("/etc/ssh/sshd_config"),
            b"Include /etc/ssh/sshd_config.d/*.conf\n",
        );
        t
    }

    fn passwords_off(t: &TestCtx) -> bool {
        t.sys("/etc/ssh/sshd_config.d/00-odd.conf").exists()
    }

    #[test]
    fn over_ssh_odd_warns_before_a_step_that_can_end_the_connection() {
        let warned = |t: &TestCtx| t.output().contains("you are connected with SSH");
        for connected in [true, false] {
            let mut t = ssh_host();
            if connected {
                t.env.insert("SSH_CONNECTION".into(), "a 1 b 22".into());
            }
            odd(&mut t, &["--in", "--github-user", "you", "--dry-run"]);
            assert_eq!(warned(&t), connected, "{}", t.output());

            let from = t.output().len();
            odd(&mut t, &["--in", "--github-user", "you"]);
            let run = t.output()[from..].to_owned();
            assert_eq!(run.contains("connected with SSH"), connected, "{run}");
            assert!(passwords_off(&t));

            let from = t.output().len();
            odd(&mut t, &["--undo"]);
            let undo = t.output()[from..].to_owned();
            assert_eq!(undo.contains("connected with SSH"), connected, "{undo}");
        }
    }

    #[test]
    fn undo_of_the_out_part_gives_no_warning() {
        let mut t = TestCtx::new(Os::Linux);
        t.env.insert("SSH_CONNECTION".into(), "a 1 b 22".into());
        let config = t.home().join(".ssh/config");
        crate::state::upsert_block(&mut t.ctx(), "ssh", &config, "github", "x", &|_: &str| {
            false
        })
        .unwrap();
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert!(!t.output().contains("Warning"), "{}", t.output());
    }

    #[test]
    fn keys_that_are_not_utf8_stay() {
        let mut t = ssh_host();
        let path = t.home().join(".ssh/authorized_keys");
        let old = b"ssh-ed25519 AAAA9 Andr\xe9\n";
        put(&path, old);
        odd(&mut t, &["--in", "--github-user", "you"]);
        assert_eq!(std::fs::read(&path).unwrap(), old);
        assert!(!passwords_off(&t));
        assert!(t.output().contains("not UTF-8"), "{}", t.output());
    }

    #[test]
    fn a_config_that_is_not_utf8_stays() {
        let old = b"# Andr\xe9\nPasswordAuthentication yes\n";
        for path in ["/etc/ssh/sshd_config", "/etc/ssh/sshd_config.d/00-odd.conf"] {
            let mut t = ssh_host();
            put(&t.sys(path), old);
            let exit = odd(&mut t, &["--in", "--github-user", "you"]);
            assert_eq!(exit, Exit::Failed, "{path}");
            assert_eq!(std::fs::read(t.sys(path)).unwrap(), old);
            assert!(t.output().contains("not UTF-8"), "{}", t.output());
        }
    }

    #[test]
    fn a_file_with_no_key_keeps_passwords_on() {
        for text in [
            "  # old key, removed\n",
            "this is not a key\n",
            "ssh-ed25519\n",
            "ssh-ed25519 # the key is gone\n",
            "command=\"backup now\" ssh-ed25519 AAAA1\n",
        ] {
            let mut t = ssh_host();
            put(&t.home().join(".ssh/authorized_keys"), text.as_bytes());
            t.ask.push("");
            odd(&mut t, &["--in"]);
            assert!(!passwords_off(&t), "{text:?}: {}", t.output());
        }
    }

    #[test]
    fn a_failed_read_of_the_keys_exits_1_and_starts_no_server() {
        for args in [&["--keep-passwords"][..], &[]] {
            let mut t = ssh_host();
            let all = [&["--in", "--github-user", "nobody"], args].concat();
            assert_eq!(odd(&mut t, &all), Exit::Failed);
            assert!(t.output().contains("nobody"), "{}", t.output());
            assert!(t.runner.calls().is_empty(), "{:?}", t.runner.calls());
            assert!(!passwords_off(&t));
        }
    }

    #[test]
    fn keys_that_odd_cannot_change_start_no_server() {
        let mut t = ssh_host();
        put(&t.home().join(".ssh/authorized_keys"), b"\xe9\n");
        let exit = odd(&mut t, &["--in", "--github-user", "you"]);
        assert_eq!(exit, Exit::Failed);
        assert!(t.runner.calls().is_empty(), "{:?}", t.runner.calls());
    }

    #[test]
    fn a_key_that_was_there_gets_the_mode_that_the_server_wants() {
        for user in ["you", ""] {
            let mut t = ssh_host();
            let path = t.home().join(".ssh/authorized_keys");
            put(&path, b"ssh-ed25519 AAAA1\n");
            t.ask.push(user);
            assert_eq!(odd(&mut t, &["--in"]), Exit::Done);
            let (dir, file) = (path.parent().unwrap(), path.to_string_lossy());
            assert!(ran(&t, &["chmod", "600", &file]), "{user:?}");
            assert!(ran(&t, &["chmod", "700", &dir.to_string_lossy()]));
            assert!(passwords_off(&t));
        }
    }

    #[test]
    fn a_failed_change_of_the_mode_keeps_passwords_on() {
        let mut t = ssh_host();
        t.runner
            .answer("chmod", &["600"], Output::fail(1, "Read-only file system"));
        let exit = odd(&mut t, &["--in", "--github-user", "you"]);
        assert_eq!(exit, Exit::Failed);
        assert!(!passwords_off(&t));
        assert!(t.output().contains("Read-only"), "{}", t.output());
    }

    #[cfg(unix)]
    #[test]
    fn a_home_that_others_can_change_keeps_passwords_on() {
        let mut t = ssh_host();
        set_mode(&t.home(), 0o775);
        let exit = odd(&mut t, &["--in", "--github-user", "you"]);
        assert_eq!(exit, Exit::Failed);
        assert!(!passwords_off(&t));
        assert!(t.output().contains("chmod go-w"), "{}", t.output());
    }

    #[test]
    fn in_asks_for_the_github_user() {
        let mut t = linux_server_on();
        t.ask.push("you");
        odd(&mut t, &["--in", "--keep-passwords"]);
        assert!(t.home().join(".ssh/authorized_keys").exists());
    }

    #[test]
    fn in_takes_the_github_user_flag() {
        let mut t = linux_server_on();
        odd(
            &mut t,
            &["--in", "--keep-passwords", "--github-user", "you"],
        );
        assert!(t.home().join(".ssh/authorized_keys").exists());
    }

    #[test]
    fn a_second_run_records_no_step_twice() {
        let mut t = TestCtx::new(Os::Linux);
        t.distro = Some("ubuntu".into());
        make_home(&t);
        t.runner
            .answer("systemctl", &["cat", "ssh"], Output::ok("[Unit]\n"));
        t.runner
            .answer("systemctl", &["is-active"], Output::fail(3, "inactive"));
        t.runner
            .answer("systemctl", &["is-enabled"], Output::fail(1, "disabled"));
        t.runner.answer("systemctl", &["enable"], Output::ok(""));
        t.runner.answer("systemctl", &["restart"], Output::ok(""));
        for p in [
            "chmod",
            "ssh-keygen",
            "ssh-add",
            "hostname",
            crate::oddities::ssh::keys_only::SSHD_UNIX,
        ] {
            t.runner.answer(p, &[], Output::ok("box\n"));
        }
        t.runner
            .answer("ssh", &[], Output::fail(1, "successfully authenticated"));
        t.http
            .page("https://github.com/you.keys", "ssh-ed25519 AAAA1\n");
        let sshd = t.sys("/etc/ssh/sshd_config");
        std::fs::create_dir_all(sshd.parent().unwrap()).unwrap();
        std::fs::write(&sshd, "Port 22\n").unwrap();
        let args = ["--out", "--in", "--github-user", "you", "--no-passphrase"];
        assert_eq!(odd(&mut t, &args), Exit::Done);
        let first = crate::state::steps(&t.ctx(), "ssh").unwrap();
        assert_eq!(odd(&mut t, &args), Exit::Done);
        let second = crate::state::steps(&t.ctx(), "ssh").unwrap();
        assert_eq!(first, second);
        assert!(!first.is_empty());
    }

    /// Runs `--in --tailscale` on a host where the check of the config fails.
    /// The answer "n" keeps Tailscale away from the install.
    #[test]
    fn a_failed_keys_only_step_does_not_stop_tailscale() {
        let mut t = linux_server_on();
        let sshd = crate::oddities::ssh::keys_only::SSHD_UNIX;
        t.runner
            .answer(sshd, &["-t"], Output::fail(255, "Bad configuration option"));
        let config = t.sys("/etc/ssh/sshd_config");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(&config, "Port 22\n").unwrap();
        t.ask.push("n");
        let exit = odd(&mut t, &["--in", "--github-user", "you", "--tailscale"]);
        let out = t.output();
        assert!(out.contains("Bad configuration option"), "{out}");
        assert!(out.contains("odd skips Tailscale."), "{out}");
        assert_eq!(exit, Exit::Failed, "the failed step still shows");
    }

    #[test]
    fn in_without_admin_exits_3() {
        let mut t = linux_server_on();
        t.is_admin = false;
        assert_eq!(odd(&mut t, &["--in"]), Exit::NeedsAdmin);
        assert!(t.runner.calls().is_empty());
    }

    #[test]
    fn undo_keeps_the_keys_while_passwords_stay_off() {
        use crate::state::{Undo, record, sha256_hex};
        let mut t = linux_server_on();
        t.runner.answer("systemctl", &[], Output::ok(""));
        let keys = t.home().join(".ssh/authorized_keys");
        let drop_in = t.sys("/etc/ssh/sshd_config.d/00-odd.conf");
        for path in [&keys, &drop_in] {
            t.ctx().write_file(path, "odd").unwrap();
            let step = Undo::RestoreFile {
                path: path.clone(),
                before: None,
                after_sha256: sha256_hex(b"odd"),
            };
            record(&mut t.ctx(), "ssh", step).unwrap();
        }
        // The person changed the file, so undo skips it.
        std::fs::write(&drop_in, "odd and more").unwrap();
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Failed);
        assert!(keys.exists() && drop_in.exists());
        assert!(t.output().contains("no password"), "{}", t.output());

        std::fs::write(&drop_in, "odd").unwrap();
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert!(!keys.exists() && !drop_in.exists());
    }

    /// Makes the server take keys only, and gives the file of the keys.
    fn keys_only_host() -> (TestCtx, std::path::PathBuf) {
        let mut t = ssh_host();
        let exit = odd(&mut t, &["--in", "--github-user", "you"]);
        assert_eq!(exit, Exit::Done, "{}", t.output());
        let keys = t.home().join(".ssh/authorized_keys");
        assert!(passwords_off(&t) && keys.exists());
        t.out.clear();
        (t, keys)
    }

    fn restarts(t: &TestCtx) -> usize {
        let calls = t.runner.calls();
        calls.iter().filter(|c| c[1] == "restart").count()
    }

    #[test]
    fn undo_restarts_the_server_before_the_keys_go() {
        let (mut t, keys) = keys_only_host();
        let before = restarts(&t);
        t.runner
            .answer_once("systemctl", &["restart"], Output::fail(1, "no bus"));
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Failed);
        assert_eq!(restarts(&t), before + 1);
        assert!(!passwords_off(&t));
        assert!(keys.exists(), "the server still takes no password");

        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert_eq!(restarts(&t), before + 2);
        assert!(!keys.exists());
    }

    #[test]
    fn undo_keeps_the_restart_while_the_config_stays() {
        let (mut t, keys) = keys_only_host();
        let drop_in = t.sys("/etc/ssh/sshd_config.d/00-odd.conf");
        let text = std::fs::read(&drop_in).unwrap();
        std::fs::write(&drop_in, "more").unwrap();
        let before = restarts(&t);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Failed);
        assert_eq!(restarts(&t), before);
        std::fs::write(&drop_in, text).unwrap();
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert_eq!(restarts(&t), before + 1);
        assert!(!keys.exists() && !drop_in.exists());
    }

    #[test]
    fn undo_does_not_start_a_server_that_is_off() {
        let (mut t, keys) = keys_only_host();
        t.runner
            .answer("systemctl", &["is-active"], Output::fail(3, "inactive"));
        let before = restarts(&t);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert_eq!(restarts(&t), before);
        assert!(!keys.exists());
    }

    #[test]
    fn undo_of_an_old_record_restarts_the_server_too() {
        let (mut t, keys) = keys_only_host();
        // The record of version 2026.12.1 has no step for the server.
        let path = t.state_dir().join("ssh.json");
        let text = std::fs::read_to_string(&path).unwrap();
        let mut record: serde_json::Value = serde_json::from_str(&text).unwrap();
        record["steps"]
            .as_array_mut()
            .unwrap()
            .retain(|s| s["kind"] == "restore-file");
        record.as_object_mut().unwrap().remove("admin");
        assert_eq!(record["steps"].as_array().unwrap().len(), 2);
        std::fs::write(&path, record.to_string()).unwrap();
        let before = restarts(&t);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert_eq!(restarts(&t), before + 1);
        assert!(!keys.exists() && !passwords_off(&t) && !path.exists());
    }

    #[test]
    fn the_line_to_run_again_keeps_the_options() {
        let mut t = linux_server_on();
        t.is_admin = false;
        for answer in ["y", "y", "n"] {
            t.ask.push(answer);
        }
        let options = ["--keep-passwords", "--github-user", "you", "--key", "/k"];
        assert_eq!(odd(&mut t, &options), Exit::NeedsAdmin);
        let out = t.output();
        let system = "Run again with: sudo odd ssh --in --keep-passwords --github-user you\n";
        assert!(out.contains(system), "{out}");
        assert!(out.contains("odd ssh --out --key /k\n"), "{out}");
    }

    #[test]
    fn the_line_with_sudo_never_has_the_out_part() {
        let mut t = linux_server_on();
        t.is_admin = false;
        let args = ["--out", "--in", "--tailscale", "--tailscale-ssh", "--yes"];
        assert_eq!(odd(&mut t, &args), Exit::NeedsAdmin);
        let out = t.output();
        let system = "sudo odd ssh --in --tailscale --tailscale-ssh --yes\n";
        assert!(out.contains(system), "{out}");
        assert!(out.contains(": odd ssh --out --yes\n"), "{out}");
        assert!(t.runner.calls().is_empty());
    }

    #[test]
    fn on_windows_one_line_has_each_part() {
        let mut t = TestCtx::new(Os::Windows);
        t.is_admin = false;
        odd(&mut t, &["--out", "--in", "--comment", "a b"]);
        let line = "as administrator: odd ssh --out --in --comment 'a b'\n";
        assert!(t.output().contains(line), "{}", t.output());
    }
}
