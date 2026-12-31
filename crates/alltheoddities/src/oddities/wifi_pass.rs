//! `odd wifi-pass`: the password of a saved Wi-Fi network, and its QR code.

use anyhow::{Result, bail};
use clap::{Arg, ArgAction, ArgMatches, Command};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;

/// `odd wifi-pass`.
pub struct WifiPass;

impl Oddity for WifiPass {
    fn name(&self) -> &'static str {
        "wifi-pass"
    }
    fn summary(&self) -> &'static str {
        "Show the password of the current or a named Wi-Fi network, and a QR code for a phone."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::MacOs, Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd.arg(
            Arg::new("network").help("The name of a saved network. The default is the current one"),
        )
        .arg(
            Arg::new("qr")
                .long("qr")
                .action(ArgAction::SetTrue)
                .help("Also print a QR code that a phone can scan"),
        )
    }
    fn can_undo(&self) -> bool {
        false
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        let ssid = match m.get_one::<String>("network") {
            Some(n) => n.clone(),
            None => match current(ctx)? {
                Some(n) => n,
                None => bail!(
                    "this computer is on no Wi-Fi network. Name a saved network: odd wifi-pass <network>"
                ),
            },
        };
        let (ssid, password) = match ctx.host.os {
            Os::Linux => linux(ctx, &ssid)?,
            _ => {
                let password = password(ctx, &ssid)?;
                (ssid, password)
            }
        };
        ctx.say(&format!("Network:  {ssid}"));
        ctx.say(&format!(
            "Password: {}",
            password.as_deref().unwrap_or("(none, an open network)")
        ));
        if m.get_flag("qr") {
            ctx.say("");
            ctx.say(crate::qr::render(&wifi_qr_text(&ssid, password.as_deref())).trim_end());
        }
        Ok(Exit::Done)
    }
}

/// The text of a Wi-Fi QR code, as phones read it. `\ ; , : "` get a `\`.
pub fn wifi_qr_text(ssid: &str, password: Option<&str>) -> String {
    let esc = |s: &str| {
        let mut out = String::new();
        for c in s.chars() {
            if matches!(c, '\\' | ';' | ',' | ':' | '"') {
                out.push('\\');
            }
            out.push(c);
        }
        out
    };
    match password {
        Some(p) => format!("WIFI:T:WPA;S:{};P:{};;", esc(ssid), esc(p)),
        None => format!("WIFI:T:nopass;S:{};;", esc(ssid)),
    }
}

/// The value after `<label> :` on a line of `netsh` or `ipconfig`. A name and a
/// password can start or end with a space, so each other space stays.
fn field(text: &str, label: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        (k.trim() == label)
            .then(|| v.strip_prefix(' ').unwrap_or(v).to_owned())
            .filter(|v| !v.is_empty())
    })
}

fn current(ctx: &Ctx<'_>) -> Result<Option<String>> {
    Ok(match ctx.host.os {
        Os::MacOs => {
            let ports = ctx.query("networksetup", &["-listallhardwareports"])?;
            let mut device = None;
            let mut wifi = false;
            for line in ports.stdout.lines() {
                if let Some(p) = line.strip_prefix("Hardware Port: ") {
                    wifi = p.trim() == "Wi-Fi" || p.trim() == "AirPort";
                } else if let Some(d) = line.strip_prefix("Device: ")
                    && wifi
                {
                    device = Some(d.trim().to_owned());
                }
            }
            let Some(device) = device else {
                return Ok(None);
            };
            let summary = ctx.query("ipconfig", &["getsummary", &device])?;
            let name = field(&summary.stdout, "SSID");
            if name.as_deref().map(str::trim) == Some("<redacted>") {
                bail!(
                    "macOS hides the name of the current network. Name it: odd wifi-pass <network>"
                );
            }
            name
        }
        Os::Linux => {
            let out = ctx.query(
                "nmcli",
                &["-t", "-e", "no", "-f", "active,ssid", "dev", "wifi"],
            )?;
            out.stdout
                .lines()
                .find_map(|l| l.strip_prefix("yes:").map(str::to_owned))
        }
        Os::Windows => {
            let out = ctx.query("netsh", &["wlan", "show", "interfaces"])?;
            field(&out.stdout, "SSID")
        }
    })
}

/// The password of a saved network. None only for an open network: a password
/// that `odd` cannot read is an error.
fn password(ctx: &Ctx<'_>, ssid: &str) -> Result<Option<String>> {
    let out = match ctx.host.os {
        Os::MacOs => ctx.query(
            "security",
            &[
                "find-generic-password",
                "-D",
                "AirPort network password",
                "-a",
                ssid,
                "-w",
            ],
        )?,
        _ => {
            let name = format!("name={ssid}");
            let out = ctx.query("netsh", &["wlan", "show", "profile", &name, "key=clear"])?;
            if !out.success() {
                bail!("Windows has no saved network named {ssid}");
            }
            if let Some(p) = field(&out.stdout, "Key Content") {
                return Ok(Some(p));
            }
            let says = |label: &str, value: &str| {
                field(&out.stdout, label).is_some_and(|v| v.trim() == value)
            };
            if says("Authentication", "Open") && says("Security key", "Absent") {
                return Ok(None);
            }
            bail!(
                "odd found no password of {ssid} in the answer of Windows. odd reads the answer in English only. See it with: netsh wlan show profile name=\"{ssid}\" key=clear"
            );
        }
    };
    if !out.success() {
        bail!("could not read the password of {ssid}: {}", out.reason());
    }
    // Only the line end is not a part of the password.
    let p = out.stdout.lines().next().unwrap_or_default().to_owned();
    if p.is_empty() {
        bail!("the keychain has an empty password for {ssid}");
    }
    Ok(Some(p))
}

/// The settings of a connection of NetworkManager, with its password when
/// `secrets` is true. None when there is no such connection.
fn connection(ctx: &Ctx<'_>, name: &str, secrets: bool) -> Result<Option<String>> {
    let show = [
        "-s",
        "-t",
        // Else nmcli puts a backslash before each `:` and `\`.
        "-e",
        "no",
        "-f",
        "802-11-wireless,802-11-wireless-security",
        "connection",
        "show",
        name,
    ];
    let out = ctx.query("nmcli", &show[usize::from(!secrets)..])?;
    match out.status {
        0 => Ok(Some(out.stdout)),
        // The connection does not exist.
        10 => Ok(None),
        _ => bail!("could not read the password of {name}: {}", out.reason()),
    }
}

/// The name and the password of a saved network. The name of a connection is
/// often the name of its network, but netplan, for example, gives another one.
fn linux(ctx: &Ctx<'_>, name: &str) -> Result<(String, Option<String>)> {
    const SSID: &str = "802-11-wireless.ssid";
    let named = connection(ctx, name, true)?;
    let ssid = named.as_deref().and_then(|text| nmcli_value(text, SSID));
    let found = if ssid.as_deref() == Some(name) {
        named
    } else {
        let all = ["-t", "-e", "no", "-f", "UUID,TYPE", "connection", "show"];
        let all = ctx.query("nmcli", &all)?.stdout;
        let mut other = None;
        for id in all
            .lines()
            .filter_map(|l| l.strip_suffix(":802-11-wireless"))
        {
            let text = connection(ctx, id, false)?.unwrap_or_default();
            if nmcli_value(&text, SSID).as_deref() == Some(name) {
                other = connection(ctx, id, true)?;
                break;
            }
        }
        // Else the person gave the name of a connection.
        other.or(named.filter(|_| ssid.is_some()))
    };
    let Some(text) = found else {
        bail!("NetworkManager has no saved Wi-Fi network named {name}");
    };
    let ssid = nmcli_value(&text, SSID).unwrap_or_else(|| name.to_owned());
    // An open network has no security part at all.
    let Some(kind) = nmcli_value(&text, "802-11-wireless-security.key-mgmt") else {
        return Ok((ssid, None));
    };
    match nmcli_value(&text, "802-11-wireless-security.psk") {
        Some(p) => Ok((ssid, Some(p))),
        None => bail!(
            "{ssid} has the security {kind}, and NetworkManager gave no password. Reading it can need sudo"
        ),
    }
}

/// The value of a line `<key>:<value>` of `nmcli -t`. None when it is empty.
fn nmcli_value(text: &str, key: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::oddity::dispatch;
    use crate::run::Output;
    use crate::testing::TestCtx;

    fn odd(t: &mut TestCtx, args: &[&str]) -> Exit {
        let argv = ["odd", "wifi-pass"]
            .iter()
            .chain(args)
            .map(Into::into)
            .collect();
        dispatch(argv, &mut t.ctx(), &[&WifiPass])
    }

    /// The answer of nmcli for a saved network with a WPA password.
    fn saved(ssid: &str, psk: &str) -> Output {
        Output::ok(&format!(
            "802-11-wireless.ssid:{ssid}\n802-11-wireless.mode:infrastructure\n802-11-wireless-security.key-mgmt:wpa-psk\n802-11-wireless-security.psk:{psk}\n802-11-wireless-security.psk-flags:0\n"
        ))
    }

    #[test]
    fn a_password_that_odd_cannot_read_is_not_an_open_network() {
        let netsh = |text: &str| (Os::Windows, "netsh", Output::ok(text));
        for (os, program, answer) in [
            (Os::Linux, "nmcli", saved("Home", "")),
            (
                Os::Linux,
                "nmcli",
                Output::ok(
                    "802-11-wireless.ssid:Home\n802-11-wireless-security.key-mgmt:wpa-eap\n",
                ),
            ),
            netsh(
                "    Authentifizierung      : WPA2-Personal\r\n    Schl\u{fc}sselinhalt       : x\r\n",
            ),
            netsh(
                "    Authentication         : WPA2-Enterprise\r\n    Security key           : Absent\r\n",
            ),
            netsh("    Authentication         : Open\r\n    Security key           : Present\r\n"),
        ] {
            let mut t = TestCtx::new(os);
            t.runner.answer(program, &[], answer.clone());
            assert_eq!(odd(&mut t, &["Home", "--qr"]), Exit::Failed, "{answer:?}");
            assert!(!t.output().contains("open network"), "{}", t.output());
        }
    }

    #[test]
    fn an_open_network_has_no_password() {
        for (os, program, answer) in [
            (Os::Linux, "nmcli", "802-11-wireless.ssid:Home\n"),
            (
                Os::Windows,
                "netsh",
                "    Authentication         : Open\r\n    Security key           : Absent\r\n",
            ),
        ] {
            let mut t = TestCtx::new(os);
            t.runner.answer(program, &[], Output::ok(answer));
            assert_eq!(odd(&mut t, &["Home"]), Exit::Done);
            assert!(t.output().contains("open network"), "{}", t.output());
        }
    }

    #[test]
    fn escapes_special_characters() {
        assert_eq!(
            wifi_qr_text(r#"a;b,c:d\e"f"#, Some("p;w")),
            r#"WIFI:T:WPA;S:a\;b\,c\:d\\e\"f;P:p\;w;;"#
        );
    }

    #[test]
    fn an_open_network_has_nopass() {
        assert_eq!(wifi_qr_text("cafe", None), "WIFI:T:nopass;S:cafe;;");
    }

    #[test]
    fn macos_reads_the_ssid_of_the_wifi_device() {
        let mut t = TestCtx::new(Os::MacOs);
        t.runner.answer(
            "networksetup",
            &["-listallhardwareports"],
            Output::ok("Hardware Port: Wi-Fi\nDevice: en0\n"),
        );
        t.runner.answer(
            "ipconfig",
            &["getsummary", "en0"],
            Output::ok("  BSSID : x\n  SSID : Home Net\n"),
        );
        t.runner.answer("security", &[], Output::ok("hunter2\n"));
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        assert!(
            t.output().contains("Home Net") && t.output().contains("hunter2"),
            "{}",
            t.output()
        );
        let sec = t
            .runner
            .calls()
            .into_iter()
            .find(|c| c[0] == "security")
            .unwrap();
        assert!(sec.windows(2).any(|w| w == ["-a", "Home Net"]), "{sec:?}");
    }

    #[test]
    fn macos_that_hides_the_name_asks_for_it() {
        let mut t = TestCtx::new(Os::MacOs);
        let ports = Output::ok("Hardware Port: Wi-Fi\nDevice: en0\n");
        t.runner.answer("networksetup", &[], ports);
        t.runner
            .answer("ipconfig", &[], Output::ok("  SSID : <redacted>\n"));
        assert_eq!(odd(&mut t, &[]), Exit::Failed);
        assert!(t.output().contains("macOS hides"), "{}", t.output());
        assert!(!t.runner.calls().iter().any(|c| c[0] == "security"));
    }

    #[test]
    fn linux_reads_the_active_network() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner
            .answer("nmcli", &["-t"], Output::ok("no:Other\nyes:Home\n"));
        t.runner.answer("nmcli", &["-s"], saved("Home", "hunter2"));
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        assert!(t.output().contains("hunter2"));
    }

    #[test]
    fn nmcli_gives_the_name_and_the_password_with_no_escapes() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner
            .answer("nmcli", &["-t"], Output::ok("yes:a:b\\c\n"));
        t.runner.answer("nmcli", &["-s"], saved("a:b\\c", "d:e\\f"));
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        for call in t.runner.calls() {
            assert!(call.windows(2).any(|w| w == ["-e", "no"]), "{call:?}");
        }
        assert!(t.output().contains("a:b\\c\n"), "{}", t.output());
        assert!(t.output().contains("d:e\\f\n"), "{}", t.output());
    }

    #[test]
    fn windows_reads_the_key_content() {
        let mut t = TestCtx::new(Os::Windows);
        t.runner.answer("netsh", &["wlan", "show", "interfaces"], Output::ok("    Name                   : Wi-Fi\r\n    SSID                   : Home\r\n    BSSID                  : aa\r\n"));
        t.runner.answer("netsh", &["wlan", "show", "profile"], Output::ok("    Authentication         : WPA2-Personal\r\n    Key Content            : hunter2\r\n"));
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        assert!(t.output().contains("hunter2"), "{}", t.output());
        let call = t
            .runner
            .calls()
            .into_iter()
            .find(|c| c.get(3).is_some_and(|a| a == "profile"))
            .unwrap();
        assert!(
            call.contains(&"name=Home".to_owned()) && call.contains(&"key=clear".to_owned()),
            "{call:?}"
        );
    }

    #[test]
    fn a_space_at_the_end_of_a_password_stays() {
        for os in [Os::MacOs, Os::Windows] {
            let mut t = TestCtx::new(os);
            t.runner.answer("security", &[], Output::ok(" hunter2 \n"));
            t.runner.answer(
                "netsh",
                &[],
                Output::ok("    Key Content            :  hunter2 \r\n"),
            );
            odd(&mut t, &["Home"]);
            assert!(
                t.output().contains("Password:  hunter2 \n"),
                "{:?}",
                t.output()
            );
        }
    }

    /// A Linux with one Wi-Fi connection that netplan made for `Home`.
    fn netplan() -> TestCtx {
        let t = TestCtx::new(Os::Linux);
        t.runner.answer("nmcli", &["-s"], saved("Home", "hunter2"));
        t.runner.answer("nmcli", &["-t"], saved("Home", ""));
        let list = ["-t", "-e", "no", "-f", "UUID,TYPE"];
        let answer = Output::ok("aa-1:802-3-ethernet\nbb-2:802-11-wireless\n");
        t.runner.answer("nmcli", &list, answer);
        let show = "802-11-wireless,802-11-wireless-security";
        let named = [
            "-s",
            "-t",
            "-e",
            "no",
            "-f",
            show,
            "connection",
            "show",
            "Home",
        ];
        t.runner.answer(
            "nmcli",
            &named,
            Output::fail(10, "Home - no such connection profile."),
        );
        t
    }

    #[test]
    fn linux_finds_a_connection_with_another_name() {
        let mut t = netplan();
        assert_eq!(odd(&mut t, &["Home"]), Exit::Done);
        assert!(t.output().contains("Password: hunter2"), "{}", t.output());
        let last = t.runner.calls().pop().unwrap();
        assert_eq!(last.last().unwrap(), "bb-2");
    }

    #[test]
    fn linux_gives_the_name_of_the_network_and_not_of_the_connection() {
        let mut t = netplan();
        assert_eq!(odd(&mut t, &["netplan-wlan0-Home"]), Exit::Done);
        assert!(t.output().contains("Network:  Home\n"), "{}", t.output());
    }

    #[test]
    fn linux_with_no_such_network_fails() {
        let mut t = netplan();
        let show = "802-11-wireless,802-11-wireless-security";
        let named = [
            "-s",
            "-t",
            "-e",
            "no",
            "-f",
            show,
            "connection",
            "show",
            "Cafe",
        ];
        t.runner.answer("nmcli", &named, Output::fail(10, "no"));
        assert_eq!(odd(&mut t, &["Cafe"]), Exit::Failed);
        assert!(
            t.output().contains("no saved Wi-Fi network"),
            "{}",
            t.output()
        );
    }

    #[test]
    fn a_named_network_skips_the_lookup() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner.answer("nmcli", &["-s"], saved("Cafe", "pw"));
        assert_eq!(odd(&mut t, &["Cafe"]), Exit::Done);
        assert!(
            !t.runner
                .calls()
                .iter()
                .any(|c| c.get(1).is_some_and(|a| a == "-t"))
        );
    }

    #[test]
    fn no_wifi_fails_with_a_message() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner.answer("nmcli", &["-t"], Output::ok("no:Other\n"));
        assert_eq!(odd(&mut t, &[]), Exit::Failed);
        assert!(t.output().contains("Wi-Fi"), "{}", t.output());
    }

    #[test]
    fn qr_prints_a_code() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner.answer("nmcli", &["-s"], saved("Cafe", "pw"));
        odd(&mut t, &["Cafe", "--qr"]);
        assert!(t.output().contains('\u{2588}'), "{}", t.output());
    }
}
