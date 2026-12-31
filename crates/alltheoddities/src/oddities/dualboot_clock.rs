//! `odd dualboot-clock`: stop the clock from jumping between Windows and Linux
//! on one computer.

use anyhow::{Result, bail};
use clap::{Arg, ArgAction, ArgMatches, Command};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;
use crate::state;

const NAME: &str = "dualboot-clock";
const TZ_KEY: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\TimeZoneInformation";

/// `odd dualboot-clock`.
pub struct DualbootClock;

impl Oddity for DualbootClock {
    fn name(&self) -> &'static str {
        NAME
    }
    fn summary(&self) -> &'static str {
        "Stop the clock from jumping between Windows and Linux on one computer."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd.arg(
            Arg::new("linux-local")
                .long("linux-local")
                .action(ArgAction::SetTrue)
                .help("Make Linux keep local time, in place of a change on Windows"),
        )
    }
    fn needs_admin(&self, m: &ArgMatches, ctx: &Ctx<'_>) -> bool {
        ctx.host.os == Os::Windows || m.get_flag("linux-local")
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        match ctx.host.os {
            Os::Windows => {
                // Windows keeps local time in the hardware clock, and Linux
                // keeps UTC. This makes Windows keep UTC too.
                let before = crate::winreg::read(ctx, TZ_KEY, "RealTimeIsUniversal")?;
                if before.is_some_and(|(_, data)| data == "0x1") {
                    ctx.say("Windows keeps UTC in the hardware clock already.");
                    return Ok(Exit::Done);
                }
                let name = "RealTimeIsUniversal";
                crate::winreg::set(ctx, NAME, TZ_KEY, name, "REG_DWORD", "0x1")?;
                ctx.done(
                    "Windows keeps UTC in the hardware clock from the next restart, as Linux does.",
                );
            }
            _ => {
                if !m.get_flag("linux-local") {
                    ctx.say("Run odd dualboot-clock on Windows. One side is enough, and Windows is the better one.");
                    ctx.say(
                        "Or run odd dualboot-clock --linux-local here, so Linux keeps local time.",
                    );
                    return Ok(Exit::Done);
                }
                let query = ["timedatectl", "show", "-p", "LocalRTC", "--value"];
                if ctx.query(query[0], &query[1..])?.stdout.trim() == "yes" {
                    ctx.say("Linux keeps local time in the hardware clock already.");
                    return Ok(Exit::Done);
                }
                let undo = ["set-local-rtc", "0"].map(String::from).to_vec();
                let undo = ("timedatectl", undo);
                state::change_value(ctx, NAME, &query, undo, &mut |ctx| {
                    // With no --adjust-system-clock, only the hardware clock moves.
                    let out = ctx.change("timedatectl", &["set-local-rtc", "1"])?;
                    if !out.success() {
                        bail!("timedatectl failed: {}", out.reason());
                    }
                    Ok(())
                })?;
                ctx.done("Linux keeps local time in the hardware clock, as Windows does.");
            }
        }
        Ok(Exit::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::oddity::dispatch;
    use crate::run::Output;
    use crate::testing::TestCtx;

    fn odd(t: &mut TestCtx, args: &[&str]) -> Exit {
        let argv = ["odd", "dualboot-clock"]
            .iter()
            .chain(args)
            .map(Into::into)
            .collect();
        dispatch(argv, &mut t.ctx(), &[&DualbootClock])
    }

    #[test]
    fn windows_sets_universal_time() {
        let mut t = TestCtx::new(Os::Windows);
        t.runner
            .answer("reg", &["query"], Output::fail(1, "not found"));
        t.runner.answer("reg", &["add"], Output::ok(""));
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        let add = t
            .runner
            .calls()
            .into_iter()
            .find(|c| c[1] == "add")
            .unwrap();
        assert_eq!(
            add[2..],
            [
                TZ_KEY,
                "/v",
                "RealTimeIsUniversal",
                "/t",
                "REG_DWORD",
                "/d",
                "0x1",
                "/f"
            ]
        );
    }

    #[test]
    fn linux_without_the_flag_changes_nothing() {
        let mut t = TestCtx::new(Os::Linux);
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        assert!(t.runner.calls().is_empty());
        assert!(t.output().contains("--linux-local"), "{}", t.output());
    }

    #[test]
    fn linux_local_sets_the_rtc() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner.answer("timedatectl", &[], Output::ok(""));
        odd(&mut t, &["--linux-local"]);
        let set = ["timedatectl", "set-local-rtc", "1"];
        assert!(t.runner.calls().iter().any(|c| *c == set));
    }

    #[test]
    fn undo_keeps_local_time_that_was_there_before() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner
            .answer("timedatectl", &["show"], Output::ok("yes\n"));
        assert_eq!(odd(&mut t, &["--linux-local"]), Exit::Done);
        assert!(t.output().contains("already"), "{}", t.output());
        assert_eq!(state::steps(&t.ctx(), NAME).unwrap(), []);
    }

    #[test]
    fn undo_keeps_a_value_that_the_person_set_later() {
        let mut t = TestCtx::new(Os::Windows);
        let value =
            |v: &str| Output::ok(&format!("    RealTimeIsUniversal    REG_DWORD    {v}\r\n"));
        t.runner.answer("reg", &["add"], Output::ok(""));
        t.runner.answer("reg", &["query"], value("0x1"));
        // The run reads the old value three times before the change.
        for _ in 0..3 {
            t.runner.answer_once("reg", &["query"], value("0x0"));
        }
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        t.runner.answer("reg", &["query"], value("0x2"));
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Failed);
        assert!(t.output().contains("changed after"), "{}", t.output());
    }

    #[test]
    fn undo_puts_it_back() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner.answer("timedatectl", &[], Output::ok(""));
        odd(&mut t, &["--linux-local"]);
        odd(&mut t, &["--undo"]);
        assert_eq!(
            t.runner.calls().last().unwrap()[..],
            ["timedatectl", "set-local-rtc", "0"]
        );
    }

    #[test]
    fn macos_is_not_a_host() {
        let mut t = TestCtx::new(Os::MacOs);
        assert_eq!(odd(&mut t, &[]), Exit::Usage);
    }
}
