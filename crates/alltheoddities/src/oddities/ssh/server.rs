//! The SSH server of `odd ssh --in`: turn it on, by host.

use std::path::PathBuf;

use anyhow::{Result, bail};

use crate::ctx::Ctx;
use crate::host::Os;
use crate::state::{self, Undo};

use super::NAME;

/// The PowerShell line that gives the state of the OpenSSH server feature.
pub const CAPABILITY_STATE: &str = "(Get-WindowsCapability -Online -Name 'OpenSSH.Server*').State";
const CAPABILITY_ADD: &str = "Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0";
const FIREWALL_RULE: &str = "OpenSSH-Server-In-TCP";
/// The PowerShell line that counts the rules that let SSH in. `netsh` compares
/// the display name only, so it does not find the rule that OpenSSH adds.
const FIREWALL_RULES: &str = "@(Get-NetFirewallRule -Enabled True -Direction Inbound -Action Allow \
| Where-Object { $_.Name -like 'OpenSSH-Server-In-TCP*' -or $_.DisplayName -like 'OpenSSH*Server*' }).Count";

/// The config file of the SSH server.
pub fn config_path(ctx: &Ctx<'_>) -> PathBuf {
    match ctx.host.os {
        Os::Windows => ctx.sys_path(r"C:\ProgramData\ssh\sshd_config"),
        _ => ctx.sys_path("/etc/ssh/sshd_config"),
    }
}

pub(super) fn run_ok(ctx: &mut Ctx<'_>, program: &str, args: &[&str]) -> Result<()> {
    let out = ctx.change(program, args)?;
    if !out.success() {
        bail!("{program} {} failed: {}", args.join(" "), out.reason());
    }
    Ok(())
}

fn undo_run(ctx: &mut Ctx<'_>, program: &str, args: &[&str]) -> Result<()> {
    let step = Undo::Run {
        program: program.into(),
        args: args.iter().map(|s| (*s).to_owned()).collect(),
    };
    state::record(ctx, NAME, step)
}

/// Turns on the SSH server. Records an undo step for each part that `odd`
/// turned on, and none for a part that was on.
pub fn enable(ctx: &mut Ctx<'_>) -> Result<()> {
    match ctx.host.os {
        Os::MacOs => macos(ctx),
        Os::Linux => linux(ctx),
        Os::Windows => windows(ctx),
    }
}

const FDA_STEPS: &str = "macOS asks for Full Disk Access to change Remote Login from a terminal. \
Turn it on in System Settings > General > Sharing > Remote Login, then run odd ssh --in again.";

fn macos(ctx: &mut Ctx<'_>) -> Result<()> {
    let now = ctx.query("systemsetup", &["-getremotelogin"])?;
    let text = format!("{}{}", now.stdout, now.stderr);
    if text.contains("Full Disk Access") {
        bail!("{FDA_STEPS}");
    }
    if now.success() && text.contains(": On") {
        ctx.say("Remote Login is on already.");
        return Ok(());
    }
    let before = state::steps(ctx, NAME)?;
    undo_run(ctx, "systemsetup", &["-f", "-setremotelogin", "off"])?;
    let out = ctx.change("systemsetup", &["-setremotelogin", "on"])?;
    let needs_access = format!("{}{}", out.stdout, out.stderr).contains("Full Disk Access");
    if needs_access || !out.success() {
        // The person can turn it on by hand now, and undo must keep that.
        state::forget(ctx, NAME, &|s| !before.contains(s))?;
    }
    if needs_access {
        bail!("{FDA_STEPS}");
    }
    if !out.success() {
        bail!("systemsetup failed: {}", out.reason());
    }
    ctx.done("Remote Login is on.");
    Ok(())
}

/// The command that installs the SSH server on a distribution.
fn install_command(distro: &str) -> Option<&'static [&'static str]> {
    let apt = &["apt-get", "install", "-y", "openssh-server"][..];
    let dnf = &["dnf", "install", "-y", "openssh-server"][..];
    let pacman = &["pacman", "-S", "--noconfirm", "openssh"][..];
    let zypper = &["zypper", "install", "-y", "openssh"][..];
    match distro {
        "debian" | "ubuntu" | "linuxmint" | "pop" | "raspbian" | "kali" | "elementary"
        | "zorin" | "neon" => Some(apt),
        "fedora" | "rhel" | "centos" | "rocky" | "almalinux" | "ol" | "amzn" => Some(dnf),
        "arch" | "manjaro" | "endeavouros" | "garuda" | "cachyos" => Some(pacman),
        d if d.starts_with("opensuse") || d == "sles" => Some(zypper),
        _ => None,
    }
}

/// The name of the systemd unit of the server: `ssh` on Debian and its
/// family, `sshd` elsewhere. None when neither exists.
fn unit(ctx: &Ctx<'_>) -> Option<&'static str> {
    ["ssh", "sshd"].into_iter().find(|u| {
        ctx.query("systemctl", &["cat", u])
            .is_ok_and(|o| o.success())
    })
}

fn linux(ctx: &mut Ctx<'_>) -> Result<()> {
    let unit = match unit(ctx) {
        Some(u) => u,
        None => {
            let distro = ctx.host.distro.clone().unwrap_or_default();
            let Some(cmd) = install_command(&distro) else {
                bail!(
                    "odd does not know the package manager of {distro}. Install the openssh \
                     server with it, then run odd ssh --in again."
                );
            };
            run_ok(ctx, cmd[0], &cmd[1..])?;
            if ctx.dry_run {
                "ssh"
            } else {
                unit(ctx).unwrap_or("sshd")
            }
        }
    };
    let active = ctx
        .query("systemctl", &["is-active", unit])
        .is_ok_and(|o| o.success());
    if active {
        ctx.say(&format!("The SSH server ({unit}) runs already."));
        return Ok(());
    }
    let at_boot = ctx
        .query("systemctl", &["is-enabled", unit])
        .is_ok_and(|o| o.success());
    if at_boot {
        undo_run(ctx, "systemctl", &["stop", unit])?;
    } else {
        undo_run(ctx, "systemctl", &["disable", "--now", unit])?;
    }
    run_ok(ctx, "systemctl", &["enable", "--now", unit])?;
    ctx.done(&format!(
        "The SSH server ({unit}) runs, and starts with the computer."
    ));
    Ok(())
}

/// The program of a service, from the text of `sc qc`.
fn service_binary(qc: &str) -> Option<&str> {
    qc.lines()
        .find_map(|l| l.trim().strip_prefix("BINARY_PATH_NAME"))
        .and_then(|rest| rest.split_once(':'))
        .map(|(_, path)| path.trim().trim_matches('"'))
        .filter(|path| !path.is_empty())
}

/// The number of `START_TYPE` in the text of `sc qc`: 2 starts with Windows, 3
/// starts by hand, and 4 is off.
fn start_type(qc: &str) -> Option<char> {
    let line = qc
        .lines()
        .find_map(|l| l.trim().strip_prefix("START_TYPE"))?;
    line.split_once(':')?.1.trim().chars().next()
}

/// The program of the sshd service of Windows, if the service is there.
pub fn service_program(ctx: &Ctx<'_>) -> Option<String> {
    let qc = ctx.query("sc", &["qc", "sshd"]).ok()?;
    service_binary(&qc.stdout).map(str::to_owned)
}

/// Adds the OpenSSH server of Windows. When Windows cannot add it, as on a
/// Windows where the feature was removed, winget installs Win32-OpenSSH.
fn windows_install(ctx: &mut Ctx<'_>) -> Result<()> {
    let state = ctx.query("powershell", &["-NoProfile", "-Command", CAPABILITY_STATE])?;
    if state.stdout.contains("Installed") {
        return Ok(());
    }
    ctx.done("Windows adds the OpenSSH server. This can take a few minutes.");
    let args = ["-NoProfile", "-Command", CAPABILITY_ADD];
    let out = ctx.change("powershell", &args)?;
    if out.success() {
        return Ok(());
    }
    let failed = format!("powershell {} failed: {}", args.join(" "), out.reason());
    if !ctx.runner.on_path("winget") {
        bail!("{failed}");
    }
    ctx.say(&format!(
        "Windows could not add the OpenSSH server ({}). winget installs \
         Win32-OpenSSH (Microsoft.OpenSSH.Preview) instead.",
        out.reason()
    ));
    let out = ctx.change(
        "winget",
        &[
            "install",
            "--id",
            "Microsoft.OpenSSH.Preview",
            "-e",
            "--accept-source-agreements",
            "--accept-package-agreements",
        ],
    )?;
    if !out.success() {
        bail!(
            "{failed}, and winget could not install Win32-OpenSSH: {}",
            out.reason()
        );
    }
    ctx.say(r"winget installed Win32-OpenSSH in C:\Program Files\OpenSSH.");
    Ok(())
}

fn windows(ctx: &mut Ctx<'_>) -> Result<()> {
    // An sshd service may be there without the Windows feature, as with
    // Win32-OpenSSH from winget or its MSI. Then odd uses that one.
    let has_service = ctx
        .query("sc", &["query", "sshd"])
        .is_ok_and(|o| o.success());
    if has_service {
        match service_program(ctx) {
            Some(binary) => ctx.say(&format!("The SSH server is there already: {binary}.")),
            None => ctx.say("The SSH server (the sshd service) is there already."),
        }
    } else {
        windows_install(ctx)?;
    }
    let running = ctx
        .query("sc", &["query", "sshd"])
        .is_ok_and(|o| o.stdout.contains("RUNNING"));
    if running {
        ctx.say("The SSH server runs already.");
    } else {
        // Undo runs newest first: it stops the service, then sets back how it
        // starts. Windows installs it to start by hand.
        let qc = ctx.query("sc", &["qc", "sshd"]);
        let before = match qc.as_ref().ok().and_then(|o| start_type(&o.stdout)) {
            Some('2') => None,
            Some('4') => Some("disabled"),
            _ => Some("demand"),
        };
        if let Some(before) = before {
            undo_run(ctx, "sc", &["config", "sshd", "start=", before])?;
        }
        undo_run(ctx, "sc", &["stop", "sshd"])?;
        if before.is_some() {
            run_ok(ctx, "sc", &["config", "sshd", "start=", "auto"])?;
        }
        run_ok(ctx, "sc", &["start", "sshd"])?;
        ctx.done("The SSH server runs, and starts with Windows.");
    }
    let rule = format!("name={FIREWALL_RULE}");
    let has_rule = ctx
        .query("netsh", &["advfirewall", "firewall", "show", "rule", &rule])
        .is_ok_and(|o| o.success())
        || ctx
            .query("powershell", &["-NoProfile", "-Command", FIREWALL_RULES])
            .is_ok_and(|o| o.stdout.trim().parse().is_ok_and(|n: u32| n > 0));
    if !has_rule {
        undo_run(
            ctx,
            "netsh",
            &["advfirewall", "firewall", "delete", "rule", &rule],
        )?;
        run_ok(
            ctx,
            "netsh",
            &[
                "advfirewall",
                "firewall",
                "add",
                "rule",
                &rule,
                "dir=in",
                "action=allow",
                "protocol=TCP",
                "localport=22",
            ],
        )?;
        ctx.done("The firewall lets SSH in on port 22.");
    }
    Ok(())
}

/// Makes the SSH server read its config again in undo. A server that is off
/// stays off, and reads the config when it starts. macOS starts a server for
/// each connection, so there each new one reads the config.
pub fn reload(ctx: &mut Ctx<'_>) -> Result<()> {
    let runs = match ctx.host.os {
        Os::MacOs => false,
        Os::Linux => {
            let unit = unit(ctx).unwrap_or("sshd");
            ctx.query("systemctl", &["is-active", unit])?.success()
        }
        Os::Windows => ctx
            .query("sc", &["query", "sshd"])?
            .stdout
            .contains("RUNNING"),
    };
    if runs { restart(ctx) } else { Ok(()) }
}

/// Restarts the SSH server, so it reads its config again.
pub fn restart(ctx: &mut Ctx<'_>) -> Result<()> {
    match ctx.host.os {
        Os::MacOs => run_ok(
            ctx,
            "launchctl",
            &["kickstart", "-k", "system/com.openssh.sshd"],
        ),
        Os::Linux => {
            let unit = unit(ctx).unwrap_or("sshd");
            run_ok(ctx, "systemctl", &["restart", unit])
        }
        Os::Windows => run_ok(
            ctx,
            "powershell",
            &["-NoProfile", "-Command", "Restart-Service sshd"],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::run::Output;
    use crate::state::Undo;
    use crate::testing::TestCtx;

    fn ran(t: &TestCtx, words: &[&str]) -> bool {
        t.runner
            .calls()
            .iter()
            .any(|c| c.len() >= words.len() && c.iter().zip(words).all(|(a, b)| a == b))
    }

    fn undo_steps(t: &mut TestCtx) -> Vec<Undo> {
        crate::state::steps(&t.ctx(), "ssh").unwrap()
    }

    #[test]
    fn macos_turns_on_remote_login() {
        let mut t = TestCtx::new(Os::MacOs);
        t.runner.answer(
            "systemsetup",
            &["-getremotelogin"],
            Output::ok("Remote Login: Off\n"),
        );
        t.runner
            .answer("systemsetup", &["-setremotelogin"], Output::ok(""));
        enable(&mut t.ctx()).unwrap();
        assert!(ran(&t, &["systemsetup", "-setremotelogin", "on"]));
        assert_eq!(undo_steps(&mut t).len(), 1);
    }

    #[test]
    fn macos_full_disk_access_gives_the_settings_steps() {
        let mut t = TestCtx::new(Os::MacOs);
        t.runner.answer(
            "systemsetup",
            &[],
            Output::fail(
                1,
                "Turning Remote Login on or off requires Full Disk Access privileges.",
            ),
        );
        let err = enable(&mut t.ctx()).unwrap_err().to_string();
        assert!(
            err.contains("System Settings > General > Sharing > Remote Login"),
            "{err}"
        );
    }

    #[test]
    fn macos_that_refuses_leaves_no_undo_step() {
        for refused in [
            Output::ok("Turning Remote Login on or off requires Full Disk Access privileges."),
            Output::fail(1, "no"),
        ] {
            let mut t = TestCtx::new(Os::MacOs);
            let off = Output::ok("Remote Login: Off\n");
            t.runner.answer("systemsetup", &["-getremotelogin"], off);
            t.runner
                .answer("systemsetup", &["-setremotelogin"], refused);
            enable(&mut t.ctx()).unwrap_err();
            // The person turns it on by hand after this, and undo keeps it.
            assert_eq!(undo_steps(&mut t), []);
        }
    }

    fn linux(distro: &str) -> TestCtx {
        let mut t = TestCtx::new(Os::Linux);
        t.distro = Some(distro.into());
        t.runner.answer(
            "systemctl",
            &["cat", "ssh"],
            Output::fail(1, "No files found"),
        );
        t.runner.answer(
            "systemctl",
            &["cat", "sshd"],
            Output::fail(1, "No files found"),
        );
        t.runner
            .answer("systemctl", &["is-active"], Output::fail(3, "inactive"));
        t.runner
            .answer("systemctl", &["is-enabled"], Output::fail(1, "disabled"));
        t.runner.answer("systemctl", &["enable"], Output::ok(""));
        for p in ["apt-get", "dnf", "pacman", "zypper"] {
            t.runner.answer(p, &[], Output::ok(""));
        }
        t
    }

    #[test]
    fn linux_picks_the_package_manager() {
        for (distro, words) in [
            (
                "ubuntu",
                &["apt-get", "install", "-y", "openssh-server"][..],
            ),
            ("debian", &["apt-get", "install", "-y", "openssh-server"]),
            ("fedora", &["dnf", "install", "-y", "openssh-server"]),
            ("arch", &["pacman", "-S", "--noconfirm", "openssh"]),
            (
                "opensuse-tumbleweed",
                &["zypper", "install", "-y", "openssh"],
            ),
        ] {
            let mut t = linux(distro);
            let _ = enable(&mut t.ctx());
            assert!(ran(&t, words), "{distro}: {:?}", t.runner.calls());
        }
    }

    #[test]
    fn linux_with_an_unknown_distro_stops() {
        let mut t = linux("plan9");
        let err = enable(&mut t.ctx()).unwrap_err().to_string();
        assert!(err.contains("openssh"), "{err}");
    }

    #[test]
    fn linux_uses_sshd_when_ssh_is_not_a_unit() {
        let mut t = linux("fedora");
        t.runner
            .answer("systemctl", &["cat", "sshd"], Output::ok("[Unit]\n"));
        enable(&mut t.ctx()).unwrap();
        assert!(ran(&t, &["systemctl", "enable", "--now", "sshd"]));
        assert!(!ran(&t, &["dnf"]), "the server is there, so no install");
    }

    #[test]
    fn linux_undo_keeps_a_start_at_boot_that_was_on() {
        for (enabled, want) in [
            (Output::ok("enabled\n"), &["stop", "ssh"][..]),
            (Output::fail(1, "disabled"), &["disable", "--now", "ssh"]),
        ] {
            let mut t = linux("ubuntu");
            t.runner
                .answer("systemctl", &["cat", "ssh"], Output::ok("[Unit]\n"));
            t.runner.answer("systemctl", &["is-enabled"], enabled);
            enable(&mut t.ctx()).unwrap();
            assert_eq!(undo_steps(&mut t), [undo_of("systemctl", want)]);
        }
    }

    fn undo_of(program: &str, args: &[&str]) -> Undo {
        Undo::Run {
            program: program.into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
        }
    }

    #[test]
    fn windows_undo_gives_back_the_start_type() {
        for (kind, want) in [
            ("2   AUTO_START", None),
            ("2   AUTO_START  (DELAYED)", None),
            ("3   DEMAND_START", Some("demand")),
            ("4   DISABLED", Some("disabled")),
        ] {
            let mut t = windows();
            let qc = format!("        START_TYPE         : {kind}\r\n");
            t.runner.answer("sc", &["qc", "sshd"], Output::ok(&qc));
            enable(&mut t.ctx()).unwrap();
            let config = ran(&t, &["sc", "config"]);
            assert_eq!(config, want.is_some(), "{kind}");
            let steps = undo_steps(&mut t);
            assert!(steps.contains(&undo_of("sc", &["stop", "sshd"])));
            for start in ["demand", "disabled", "auto"] {
                let step = undo_of("sc", &["config", "sshd", "start=", start]);
                assert_eq!(steps.contains(&step), want == Some(start), "{kind}");
            }
        }
    }

    #[test]
    fn a_server_that_runs_already_records_no_undo() {
        let mut t = linux("ubuntu");
        t.runner
            .answer("systemctl", &["cat", "ssh"], Output::ok("[Unit]\n"));
        t.runner
            .answer("systemctl", &["is-active"], Output::ok("active\n"));
        enable(&mut t.ctx()).unwrap();
        assert!(!ran(&t, &["systemctl", "enable"]));
        assert!(undo_steps(&mut t).is_empty());
    }

    fn windows() -> TestCtx {
        let t = TestCtx::new(Os::Windows);
        t.runner
            .answer("powershell", &[], Output::ok("Installed\r\n"));
        t.runner.answer(
            "sc",
            &["query", "sshd"],
            Output::ok("        STATE              : 1  STOPPED\r\n"),
        );
        t.runner.answer(
            "sc",
            &["qc", "sshd"],
            Output::ok("        BINARY_PATH_NAME   : C:\\Windows\\System32\\OpenSSH\\sshd.exe\r\n"),
        );
        t.runner.answer("sc", &["config"], Output::ok(""));
        t.runner.answer("sc", &["start"], Output::ok(""));
        t.runner.answer(
            "netsh",
            &["advfirewall", "firewall", "show"],
            Output::fail(1, "No rules match"),
        );
        t.runner.answer(
            "netsh",
            &["advfirewall", "firewall", "add"],
            Output::ok("Ok."),
        );
        t
    }

    #[test]
    fn windows_starts_the_service_and_adds_the_firewall_rule() {
        let mut t = windows();
        enable(&mut t.ctx()).unwrap();
        assert!(ran(&t, &["sc", "config", "sshd", "start=", "auto"]));
        assert!(ran(&t, &["sc", "start", "sshd"]));
        assert!(ran(
            &t,
            &["netsh", "advfirewall", "firewall", "add", "rule"]
        ));
    }

    #[test]
    fn windows_adds_the_firewall_rule_only_when_missing() {
        let mut t = windows();
        t.runner.answer(
            "netsh",
            &["advfirewall", "firewall", "show"],
            Output::ok("Rule Name: x\r\n"),
        );
        enable(&mut t.ctx()).unwrap();
        assert!(!ran(&t, &["netsh", "advfirewall", "firewall", "add"]));
    }

    #[test]
    fn windows_keeps_the_firewall_rule_of_openssh() {
        for (count, adds) in [("1\r\n", false), ("0\r\n", true), ("", true)] {
            let mut t = windows();
            t.runner.answer(
                "powershell",
                &["-NoProfile", "-Command", FIREWALL_RULES],
                Output::ok(count),
            );
            enable(&mut t.ctx()).unwrap();
            let added = ran(&t, &["netsh", "advfirewall", "firewall", "add"]);
            assert_eq!(added, adds, "{count:?}");
        }
    }

    #[test]
    fn a_dry_run_does_not_say_that_the_server_runs() {
        let mac = TestCtx::new(Os::MacOs);
        mac.runner
            .answer("systemsetup", &[], Output::ok("Remote Login: Off\n"));
        for mut t in [mac, linux("ubuntu"), windows()] {
            t.dry_run = true;
            enable(&mut t.ctx()).unwrap();
            let out = t.output();
            assert!(out.contains("would run:"), "{out}");
            for claim in ["is on.", "runs, and", "lets SSH in"] {
                assert!(!out.contains(claim), "{out}");
            }
        }
    }

    #[test]
    fn windows_a_failed_start_says_why() {
        let mut t = windows();
        // sc.exe writes its errors to stdout, and nothing to stderr.
        t.runner.answer(
            "sc",
            &["start"],
            Output {
                status: 1067,
                stdout:
                    "[SC] StartService FAILED 1067:\r\n\r\nThe process terminated unexpectedly.\r\n"
                        .into(),
                stderr: String::new(),
            },
        );
        let err = enable(&mut t.ctx()).unwrap_err().to_string();
        assert!(err.contains("FAILED 1067"), "{err}");
    }

    /// No sshd service for the first query. After the install the service is
    /// there, and the next query gets the answer of `windows()`.
    fn no_sshd_service(t: &TestCtx) {
        // sc.exe writes its errors to stdout.
        t.runner.answer_once(
            "sc",
            &["query", "sshd"],
            Output {
                status: 1060,
                stdout: "[SC] EnumQueryServicesStatus:OpenService FAILED 1060:\r\n\r\n\
                         The specified service does not exist as an installed service.\r\n"
                    .into(),
                stderr: String::new(),
            },
        );
    }

    fn not_present(t: &TestCtx) {
        t.runner.answer(
            "powershell",
            &["-NoProfile", "-Command", CAPABILITY_STATE],
            Output::ok("NotPresent\r\n"),
        );
    }

    fn element_not_found(t: &TestCtx) {
        t.runner.answer(
            "powershell",
            &["-NoProfile", "-Command", CAPABILITY_ADD],
            Output::fail(1, "Add-WindowsCapability : Element not found."),
        );
    }

    fn added_capability(t: &TestCtx) -> bool {
        t.runner
            .calls()
            .iter()
            .any(|c| c.iter().any(|a| a.contains("Add-WindowsCapability")))
    }

    #[test]
    fn windows_installs_the_server_when_it_is_not_present() {
        let mut t = windows();
        no_sshd_service(&t);
        not_present(&t);
        enable(&mut t.ctx()).unwrap();
        assert!(added_capability(&t));
    }

    #[test]
    fn windows_uses_an_sshd_service_that_is_there_already() {
        let mut t = windows();
        not_present(&t);
        t.runner.answer(
            "sc",
            &["qc", "sshd"],
            Output::ok("        BINARY_PATH_NAME   : \"C:\\Program Files\\OpenSSH\\sshd.exe\"\r\n"),
        );
        enable(&mut t.ctx()).unwrap();
        assert!(!added_capability(&t), "{:?}", t.runner.calls());
        assert!(ran(&t, &["sc", "start", "sshd"]));
        let out = t.output();
        assert!(out.contains(r"C:\Program Files\OpenSSH\sshd.exe"), "{out}");
    }

    #[test]
    fn windows_installs_win32_openssh_with_winget_when_the_feature_fails() {
        let mut t = windows();
        no_sshd_service(&t);
        not_present(&t);
        element_not_found(&t);
        t.runner.with_path(&["winget"]);
        t.runner.answer("winget", &["install"], Output::ok(""));
        enable(&mut t.ctx()).unwrap();
        assert!(ran(
            &t,
            &[
                "winget",
                "install",
                "--id",
                "Microsoft.OpenSSH.Preview",
                "-e",
                "--accept-source-agreements",
                "--accept-package-agreements",
            ]
        ));
        assert!(ran(&t, &["sc", "start", "sshd"]));
        let out = t.output();
        assert!(out.contains("Element not found"), "{out}");
    }

    #[test]
    fn windows_without_winget_says_why_the_feature_failed() {
        let mut t = windows();
        no_sshd_service(&t);
        not_present(&t);
        element_not_found(&t);
        let err = enable(&mut t.ctx()).unwrap_err().to_string();
        assert!(err.contains("Element not found"), "{err}");
        assert!(!ran(&t, &["winget"]));
    }

    #[test]
    fn windows_says_when_winget_fails_too() {
        let mut t = windows();
        no_sshd_service(&t);
        not_present(&t);
        element_not_found(&t);
        t.runner.with_path(&["winget"]);
        t.runner.answer(
            "winget",
            &["install"],
            Output::fail(1, "No package found matching input criteria."),
        );
        let err = enable(&mut t.ctx()).unwrap_err().to_string();
        assert!(err.contains("Element not found"), "{err}");
        assert!(err.contains("No package found"), "{err}");
    }
}
