//! `odd ssh`: make SSH ready, out from this computer and in to it.
//!
//! Three parts, in this order: out (connect from this computer to GitHub),
//! in (let other computers connect to this one), and Tailscale (reach this
//! computer from anywhere). With no part flag, `odd ssh` asks about each.

pub mod keys;
pub mod keys_only;
pub mod out;
pub mod server;
pub mod tailscale;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Arg, ArgAction, ArgMatches, Command};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;
use crate::state::Undo;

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

/// The path of the key: `--key`, or `~/.ssh/id_ed25519`.
pub fn key_path(m: &ArgMatches, ctx: &Ctx<'_>) -> PathBuf {
    m.get_one::<String>("key")
        .map(PathBuf::from)
        .unwrap_or_else(|| ctx.home.join(".ssh").join("id_ed25519"))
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
    fn needs_admin(&self, m: &ArgMatches, _ctx: &Ctx<'_>) -> bool {
        m.get_flag("in") || m.get_flag("tailscale")
    }
    fn keep_step(&self, step: &Undo, skipped: &[Undo]) -> Option<String> {
        let changes = |step: &Undo, name: &str| matches!(step, Undo::RestoreFile { path, .. } if path.to_string_lossy().contains(name));
        (changes(step, "authorized_keys") && skipped.iter().any(|s| changes(s, "sshd_config")))
            .then(|| "the SSH server takes no password yet, so odd keeps the keys".to_owned())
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
        ctx.system_change = parts.inbound || parts.tailscale;
        if ctx.system_change && !ctx.is_admin && !ctx.dry_run {
            ctx.say("This part of odd ssh needs an administrator. It changed nothing.");
            let mut again = vec!["odd ssh"];
            if parts.out {
                again.push("--out");
            }
            if parts.inbound {
                again.push("--in");
            }
            if parts.tailscale {
                again.push("--tailscale");
            }
            let again = again.join(" ");
            match ctx.host.os {
                Os::Windows => ctx.say(&format!(
                    "Run again in a PowerShell that runs as administrator: {again}"
                )),
                _ => ctx.say(&format!("Run again with: sudo {again}")),
            }
            return Ok(Exit::NeedsAdmin);
        }
        let mut exit = Exit::Done;
        if parts.out {
            exit = out::run(m, ctx)?;
        }
        if parts.inbound {
            server::enable(ctx)?;
            let user = match m.get_one::<String>("github-user") {
                Some(u) => Some(u.clone()),
                None => ctx
                    .ask
                    .text("Which GitHub user may log in with their public keys?", None),
            };
            let count = match user {
                Some(user) => keys::add_from_github(ctx, &user).map_err(|e| format!("{e:#}")),
                None => {
                    ctx.say("No GitHub user: odd adds no key.");
                    Ok(keys::count(ctx))
                }
            };
            if !m.get_flag("keep-passwords") {
                // Passwords stay on after a failure, and the server works. So
                // the Tailscale part still runs, and the exit code is 1.
                if let Err(e) = keys_only::apply(ctx, count) {
                    ctx.say(&format!("odd {NAME}: {e:#}"));
                    exit = Exit::Failed;
                }
            }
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
        t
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
        t.runner
            .answer("systemctl", &["cat", "ssh"], Output::ok("[Unit]\n"));
        t.runner
            .answer("systemctl", &["is-active"], Output::fail(3, "inactive"));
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
}
