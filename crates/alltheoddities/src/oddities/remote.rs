//! `odd remote`: turn on remote desktop.

use anyhow::{Result, bail};
use clap::{ArgMatches, Command};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;
use crate::state::{self, Undo};

const NAME: &str = "remote";
const EDITION_KEY: &str = r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion";
const TS_KEY: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\Terminal Server";
/// The name of the rule, not its display name, which changes with the
/// language of Windows.
const RDP_RULE: &str = "RemoteDesktop-UserMode-In-TCP";
const MAC_PLIST: &str = "/System/Library/LaunchDaemons/com.apple.screensharing.plist";

/// `odd remote`.
pub struct Remote;

impl Oddity for Remote {
    fn name(&self) -> &'static str {
        NAME
    }
    fn summary(&self) -> &'static str {
        "Turn on remote desktop: Screen Sharing, Remote Desktop, or GNOME Remote Desktop."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::MacOs, Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd
    }
    fn needs_admin(&self, _m: &ArgMatches, ctx: &Ctx<'_>) -> bool {
        ctx.host.os != Os::Linux
    }
    fn no_undo_under_sudo(&self, os: Os) -> bool {
        os == Os::Linux
    }
    fn run(&self, _m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        match ctx.host.os {
            Os::MacOs => {
                if mac_is_on(ctx)? {
                    ctx.say("Screen Sharing is on already. odd changed nothing.");
                    return Ok(Exit::Done);
                }
                let undo = Undo::run("launchctl", &["unload", "-w", MAC_PLIST]);
                state::record(ctx, NAME, undo.clone())?;
                ctx.change_ok("launchctl", &["load", "-w", MAC_PLIST])?;
                // launchctl load can print an error and still give a success.
                if !ctx.dry_run && !mac_is_on(ctx)? {
                    // The person can turn it on by hand now, and undo must not
                    // turn that off. So go back at once.
                    ctx.change_ok("launchctl", &["unload", "-w", MAC_PLIST])?;
                    state::forget(ctx, NAME, &|s| *s == undo)?;
                    bail!(
                        "macOS did not turn on Screen Sharing. Turn it on in System Settings > General > Sharing > Screen Sharing"
                    );
                }
                ctx.done("Screen Sharing is on. Connect with vnc://<this computer>.");
            }
            Os::Windows => {
                let edition = crate::winreg::read(ctx, EDITION_KEY, "EditionID")?
                    .map(|(_, d)| d)
                    .unwrap_or_default();
                if edition.starts_with("Core") {
                    ctx.say("Windows Home has no Remote Desktop server. odd changed nothing.");
                    return Ok(Exit::Usage);
                }
                let before = crate::winreg::read(ctx, TS_KEY, "fDenyTSConnections")?;
                if before.is_none_or(|(_, data)| data != "0x0") {
                    let name = "fDenyTSConnections";
                    crate::winreg::set(ctx, NAME, TS_KEY, name, "REG_DWORD", "0x0")?;
                }
                let read = format!("(Get-NetFirewallRule -Name {RDP_RULE}).Enabled");
                let query = ["powershell", "-NoProfile", "-Command", &read];
                let rule = ctx.query(query[0], &query[1..])?;
                // With the rule on, undo would close it for a person who used
                // Remote Desktop before odd.
                if rule.stdout.trim() != "True" {
                    let command = |verb: &str| {
                        let line = format!("{verb}-NetFirewallRule -Name {RDP_RULE}");
                        vec!["-NoProfile".to_owned(), "-Command".into(), line]
                    };
                    let undo = ("powershell", command("Disable"));
                    state::change_value(ctx, NAME, &query, undo, &mut |ctx| {
                        let on = command("Enable");
                        let on: Vec<&str> = on.iter().map(String::as_str).collect();
                        ctx.change_ok("powershell", &on)
                    })?;
                }
                ctx.done(
                    "Remote Desktop is on. Connect with the Remote Desktop app to this computer.",
                );
            }
            Os::Linux => {
                if ctx.env.contains_key("SUDO_USER") {
                    ctx.say("GNOME Remote Desktop belongs to one person, and sudo changes the one of root.");
                    ctx.say("Run odd remote without sudo.");
                    return Ok(Exit::Usage);
                }
                if !ctx.runner.on_path("grdctl") {
                    bail!("this Linux has no grdctl, so odd cannot turn on GNOME Remote Desktop");
                }
                if !rdp_is_on(&ctx.query("grdctl", &["status"])?.stdout) {
                    let undo = Undo::run("grdctl", &["rdp", "disable"]);
                    state::record(ctx, NAME, undo.clone())?;
                    if let Err(why) = ctx.change_ok("grdctl", &["rdp", "enable"]) {
                        state::forget(ctx, NAME, &|s| *s == undo)?;
                        return Err(why);
                    }
                }
                ctx.done("GNOME Remote Desktop is on.");
                ctx.say("Set its user name and password in Settings > System > Remote Desktop. grdctl takes them only on the command line, where other programs can read them.");
            }
        }
        Ok(Exit::Done)
    }
}

/// True when the daemon of Screen Sharing is loaded.
fn mac_is_on(ctx: &Ctx<'_>) -> Result<bool> {
    let print = ["print", "system/com.apple.screensharing"];
    Ok(ctx.query("launchctl", &print)?.success())
}

/// True when the answer of `grdctl status` says that RDP is on. The answer has
/// a part for VNC too, with the same words.
fn rdp_is_on(status: &str) -> bool {
    status
        .lines()
        .map(str::trim)
        .skip_while(|l| *l != "RDP:")
        .find_map(|l| l.strip_prefix("Status:"))
        .is_some_and(|s| s.trim() == "enabled")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::oddity::dispatch;
    use crate::run::Output;
    use crate::testing::TestCtx;

    fn odd(t: &mut TestCtx, args: &[&str]) -> Exit {
        let argv = ["odd", "remote"]
            .iter()
            .chain(args)
            .map(Into::into)
            .collect();
        dispatch(argv, &mut t.ctx(), &[&Remote])
    }

    fn windows(edition: &str) -> TestCtx {
        let t = TestCtx::new(Os::Windows);
        t.runner.answer(
            "reg",
            &["query", EDITION_KEY],
            Output::ok(&format!(
                "\r\nX\r\n    EditionID    REG_SZ    {edition}\r\n"
            )),
        );
        t.runner.answer(
            "reg",
            &["query", TS_KEY],
            Output::ok("\r\nX\r\n    fDenyTSConnections    REG_DWORD    0x1\r\n"),
        );
        t.runner.answer("reg", &["add"], Output::ok(""));
        t.runner.answer("powershell", &[], Output::ok(""));
        t
    }

    #[test]
    fn windows_home_exits_2() {
        let mut t = windows("Core");
        assert_eq!(odd(&mut t, &[]), Exit::Usage);
        assert!(t.output().contains("Home"), "{}", t.output());
        assert!(!t.runner.calls().iter().any(|c| c[1] == "add"));
    }

    #[test]
    fn windows_turns_on_rdp_and_the_rule() {
        let mut t = windows("Professional");
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        let calls = t.runner.calls();
        let add = calls.iter().find(|c| c[1] == "add").unwrap();
        assert_eq!(add[4], "fDenyTSConnections");
        assert_eq!(add[8], "0x0");
        assert!(
            calls.iter().any(|c| c
                .iter()
                .any(|a| a.contains("Enable-NetFirewallRule -Name RemoteDesktop-UserMode-In-TCP")))
        );
    }

    #[test]
    fn macos_loads_screen_sharing() {
        let mut t = TestCtx::new(Os::MacOs);
        t.runner.answer("launchctl", &[], Output::ok(""));
        t.runner
            .answer_once("launchctl", &["print"], Output::fail(113, "not found"));
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        assert_eq!(t.runner.calls()[1], ["launchctl", "load", "-w", MAC_PLIST]);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        let last = t.runner.calls().pop().unwrap();
        assert_eq!(last, ["launchctl", "unload", "-w", MAC_PLIST]);
    }

    #[test]
    fn undo_keeps_remote_access_that_was_on_before() {
        let mac = TestCtx::new(Os::MacOs);
        mac.runner.answer("launchctl", &["print"], Output::ok("{}"));
        let linux = TestCtx::new(Os::Linux);
        linux.runner.with_path(&["grdctl"]);
        linux.runner.answer(
            "grdctl",
            &["status"],
            Output::ok("Overall:\n\tUnit status: active\nRDP:\n\tStatus: enabled\n\tPort: 3389\nVNC:\n\tStatus: disabled\n"),
        );
        let win = windows("Professional");
        win.runner.answer(
            "reg",
            &["query", TS_KEY],
            Output::ok("    fDenyTSConnections    REG_DWORD    0x0\r\n"),
        );
        win.runner.answer("powershell", &[], Output::ok("True\r\n"));
        for mut t in [mac, linux, win] {
            assert_eq!(odd(&mut t, &[]), Exit::Done);
            assert!(t.output().contains(" on"), "{}", t.output());
            assert_eq!(state::steps(&t.ctx(), NAME).unwrap(), [], "{:?}", t.os);
        }
    }

    #[test]
    fn macos_that_refuses_is_an_error() {
        let mut t = TestCtx::new(Os::MacOs);
        t.runner.answer("launchctl", &[], Output::ok(""));
        t.runner
            .answer("launchctl", &["print"], Output::fail(113, "not found"));
        assert_eq!(odd(&mut t, &[]), Exit::Failed);
        assert!(!t.output().contains("is on"), "{}", t.output());
        assert!(t.output().contains("System Settings"), "{}", t.output());
        // The person turns it on by hand after this, and undo must keep that.
        assert_eq!(state::steps(&t.ctx(), NAME).unwrap(), []);
    }

    #[test]
    fn linux_that_refuses_leaves_no_step() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner.with_path(&["grdctl"]);
        t.runner.answer("grdctl", &["status"], Output::ok(""));
        t.runner.answer("grdctl", &["rdp"], Output::fail(1, "no"));
        assert_eq!(odd(&mut t, &[]), Exit::Failed);
        assert_eq!(state::steps(&t.ctx(), NAME).unwrap(), []);
    }

    #[test]
    fn vnc_does_not_count_as_rdp() {
        assert!(!rdp_is_on(
            "RDP:\n\tStatus: disabled\nVNC:\n\tStatus: enabled\n"
        ));
        assert!(!rdp_is_on("VNC:\n\tStatus: enabled\n"));
        assert!(!rdp_is_on(""));
    }

    #[test]
    fn linux_without_grdctl_fails() {
        let mut t = TestCtx::new(Os::Linux);
        assert_eq!(odd(&mut t, &[]), Exit::Failed);
        assert!(t.output().contains("GNOME"), "{}", t.output());
    }

    #[test]
    fn linux_under_sudo_changes_nothing() {
        let mut t = TestCtx::new(Os::Linux);
        t.env.insert("SUDO_USER".into(), "you".into());
        t.runner.with_path(&["grdctl"]);
        t.runner.answer("grdctl", &[], Output::ok(""));
        assert_eq!(odd(&mut t, &[]), Exit::Usage);
        assert!(t.runner.calls().is_empty());
        assert!(t.output().contains("without sudo"), "{}", t.output());
    }

    #[test]
    fn linux_undo_under_sudo_keeps_the_record() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner.with_path(&["grdctl"]);
        t.runner.answer("grdctl", &[], Output::ok(""));
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        let calls = t.runner.calls().len();
        t.env.insert("SUDO_USER".into(), "you".into());
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Usage);
        assert_eq!(t.runner.calls().len(), calls);
        assert_eq!(state::steps(&t.ctx(), NAME).unwrap().len(), 1);
    }

    #[test]
    fn macos_works_under_sudo() {
        let mut t = TestCtx::new(Os::MacOs);
        t.env.insert("SUDO_USER".into(), "you".into());
        t.runner.answer("chown", &[], Output::ok(""));
        t.runner.answer("launchctl", &[], Output::ok(""));
        t.runner
            .answer_once("launchctl", &["print"], Output::fail(113, "not found"));
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
    }

    #[test]
    fn linux_enables_rdp_and_says_to_set_the_credentials() {
        let mut t = TestCtx::new(Os::Linux);
        t.is_admin = false;
        t.runner.with_path(&["grdctl"]);
        t.runner.answer("grdctl", &[], Output::ok(""));
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        assert_eq!(t.runner.calls()[1], ["grdctl", "rdp", "enable"]);
        assert!(t.output().contains("Settings"), "{}", t.output());
    }

    #[test]
    fn undo_turns_it_off() {
        let mut t = windows("Professional");
        odd(&mut t, &[]);
        odd(&mut t, &["--undo"]);
        let calls = t.runner.calls();
        assert!(
            calls
                .iter()
                .any(|c| c.iter().any(|a| a.contains("Disable-NetFirewallRule")))
        );
        assert_eq!(calls.iter().rfind(|c| c[1] == "add").unwrap()[8], "0x1");
    }
}
