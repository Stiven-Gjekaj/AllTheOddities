//! `odd dns`: set the DNS servers of the network in use.

use anyhow::{Result, bail};
use clap::{Arg, ArgAction, ArgMatches, Command};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;
use crate::state::{self, Undo};

const NAME: &str = "dns";
/// The undo step that makes a Linux connection use its servers.
const USE: &str = "use the servers of";

const PRESETS: &[(&str, &[&str])] = &[
    ("cloudflare", &["1.1.1.1", "1.0.0.1"]),
    ("google", &["8.8.8.8", "8.8.4.4"]),
    ("quad9", &["9.9.9.9", "149.112.112.112"]),
];

/// The index and the GUID of the interface of the default route. Windows adds
/// the metric of the interface to the metric of the route, and takes the
/// lowest sum.
const WINDOWS_ROUTE: &str = "$r = Get-NetRoute -DestinationPrefix 0.0.0.0/0 | Sort-Object { $_.RouteMetric + $_.InterfaceMetric } | Select-Object -First 1; \
$g = (Get-NetAdapter -IncludeHidden -InterfaceIndex $r.InterfaceIndex).InterfaceGuid; \
\"$($r.InterfaceIndex)|$g\"";

/// Prints the static name servers of an interface from the registry, for IPv4
/// and then for IPv6. An empty list means the servers of DHCP.
fn windows_read(guid: &str) -> String {
    let read = |family: &str| {
        format!(
            "(Get-ItemProperty 'HKLM:\\SYSTEM\\CurrentControlSet\\Services\\{family}\\Parameters\\Interfaces\\{guid}' -ErrorAction SilentlyContinue).NameServer"
        )
    };
    format!("\"$({}),$({})\"", read("Tcpip"), read("Tcpip6"))
}

/// Puts back the servers of an interface. Its index can change at a restart,
/// so this finds the interface by its GUID. A reset clears both families, and
/// a set changes only the families of its addresses, so it does both.
fn windows_undo(guid: &str, servers: &[String]) -> String {
    let mut command = format!(
        "$ErrorActionPreference = 'Stop'; \
$i = (Get-NetAdapter -IncludeHidden | Where-Object InterfaceGuid -eq '{guid}').InterfaceIndex; \
Set-DnsClientServerAddress -InterfaceIndex $i -ResetServerAddresses"
    );
    if !servers.is_empty() {
        command.push_str(&format!(
            "; Set-DnsClientServerAddress -InterfaceIndex $i -ServerAddresses ({})",
            quoted(servers)
        ));
    }
    command
}

fn quoted(list: &[String]) -> String {
    let quoted: Vec<String> = list.iter().map(|ip| format!("'{ip}'")).collect();
    quoted.join(",")
}

/// `odd dns`.
pub struct Dns;

impl Oddity for Dns {
    fn name(&self) -> &'static str {
        NAME
    }
    fn summary(&self) -> &'static str {
        "Set the DNS servers of the network in use, with presets such as cloudflare and quad9."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::MacOs, Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd.subcommand(
            Command::new("set")
                .about("Set the servers: cloudflare, google, quad9, or addresses")
                .arg(Arg::new("servers").required(true).action(ArgAction::Append)),
        )
        .subcommand(Command::new("reset").about("Go back to the servers of DHCP"))
        .subcommand(Command::new("show").about("Show the network in use and its servers"))
    }
    fn needs_admin(&self, m: &ArgMatches, _ctx: &Ctx<'_>) -> bool {
        matches!(m.subcommand_name(), Some("set" | "reset"))
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        let want: Option<Vec<String>> = match m.subcommand() {
            Some(("set", a)) => {
                let words: Vec<String> = a
                    .get_many::<String>("servers")
                    .map(|v| v.cloned().collect())
                    .unwrap_or_default();
                match servers(&words) {
                    Ok(list) => Some(list),
                    Err(why) => {
                        ctx.say(&why);
                        return Ok(Exit::Usage);
                    }
                }
            }
            Some(("reset", _)) => Some(Vec::new()),
            _ => None,
        };
        if ctx.host.os == Os::Linux
            && let Some(list) = &want
            && list.iter().any(|ip| ip.contains(':'))
        {
            ctx.say("On Linux, odd dns sets IPv4 servers only.");
            return Ok(Exit::Usage);
        }
        let net = network(ctx)?;
        match want {
            None => {
                let shown = words(&net, &net.servers);
                ctx.say(&format!("{}: {shown}", net.label));
            }
            Some(list) if list.is_empty() && !net.dhcp => bail!(
                "{} has a static address and no DHCP, so odd changed nothing. Use odd dns set <address>",
                net.label
            ),
            Some(list) => {
                set(ctx, &net, &list)?;
                let shown = words(&net, &list);
                ctx.done(&format!("{} uses {shown}.", net.label));
            }
        }
        Ok(Exit::Done)
    }
    fn undo_call(&self, action: &str, arg: &str, ctx: &mut Ctx<'_>) -> Result<()> {
        if action != USE {
            bail!("odd dns has no undo step named {action}");
        }
        use_servers(ctx, arg)
    }
}

/// The addresses of presets and of addresses. An error names the word that
/// is neither.
pub fn servers(words: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for w in words {
        if let Some((_, ips)) = PRESETS.iter().find(|(n, _)| *n == w.as_str()) {
            out.extend(ips.iter().map(|s| (*s).to_owned()));
        } else if w.parse::<std::net::IpAddr>().is_ok() {
            out.push(w.clone());
        } else {
            return Err(format!(
                "{w} is not an address or a preset (cloudflare, google, quad9)."
            ));
        }
    }
    Ok(out)
}

/// The servers, for the person.
fn words(net: &Network, servers: &[String]) -> String {
    if !servers.is_empty() {
        servers.join(" ")
    } else if net.dhcp {
        "the servers of DHCP".to_owned()
    } else {
        "no server".to_owned()
    }
}

/// A program and its arguments.
type Line = (&'static str, Vec<String>);

fn cmd(program: &'static str, args: &[&str]) -> Line {
    (program, args.iter().map(|a| (*a).to_owned()).collect())
}

/// The network in use, and its static servers. No servers means DHCP, when the
/// network has it.
struct Network {
    /// The macOS service, the Linux connection, or the Windows interface index.
    id: String,
    label: String,
    servers: Vec<String>,
    /// False for a connection with a static address.
    dhcp: bool,
    /// The command that reads the servers.
    query: Line,
    /// The command that puts back the servers of now.
    undo: Line,
}

fn network(ctx: &Ctx<'_>) -> Result<Network> {
    match ctx.host.os {
        Os::MacOs => {
            let route = ctx.query("route", &["-n", "get", "default"])?;
            let Some(dev) = route.stdout.lines().find_map(|l| {
                l.trim()
                    .strip_prefix("interface:")
                    .map(|v| v.trim().to_owned())
            }) else {
                bail!("this Mac has no default route, so odd cannot find the network in use");
            };
            let order = ctx.query("networksetup", &["-listnetworkserviceorder"])?;
            let Some(service) = service_of(&order.stdout, &dev) else {
                bail!("odd cannot find the network service of {dev}");
            };
            let now = ctx.query("networksetup", &["-getdnsservers", &service])?;
            if !now.success() {
                bail!(
                    "odd could not read the servers of {service}: {}",
                    now.reason()
                );
            }
            let servers: Vec<String> = now
                .stdout
                .lines()
                .map(str::trim)
                .filter(|l| l.parse::<std::net::IpAddr>().is_ok())
                .map(str::to_owned)
                .collect();
            Ok(Network {
                query: cmd("networksetup", &["-getdnsservers", &service]),
                undo: set_line(ctx.host.os, &service, &servers),
                id: service.clone(),
                label: service,
                servers,
                dhcp: true,
            })
        }
        Os::Linux => {
            if !ctx.runner.on_path("nmcli") {
                bail!(
                    "odd dns needs NetworkManager on Linux, and this host has no nmcli. It changed nothing"
                );
            }
            let route = ctx.query("ip", &["route", "show", "default"])?;
            let Some(dev) = route_device(&route.stdout) else {
                bail!("this host has no default route, so odd cannot find the network in use");
            };
            let active = ctx.query(
                "nmcli",
                &["-t", "-f", "NAME,DEVICE", "connection", "show", "--active"],
            )?;
            let conn = active.stdout.lines().find_map(|l| {
                let (name, d) = l.rsplit_once(':')?;
                (d == dev).then(|| name.replace("\\:", ":"))
            });
            let Some(conn) = conn else {
                bail!("NetworkManager does not manage {dev}");
            };
            let query = cmd(
                "nmcli",
                &[
                    "-g",
                    "ipv4.method,ipv4.dns,ipv4.ignore-auto-dns",
                    "connection",
                    "show",
                    &conn,
                ],
            );
            let now = run(ctx, &query)?;
            let mut lines = now.lines().map(str::trim);
            let mut next = || lines.next().unwrap_or_default();
            let (method, dns, ignore) = (next(), next(), next());
            // Only DHCP gives servers that `ignore-auto-dns` can ignore. A
            // connection with a static address uses `ipv4.dns` alone.
            let dhcp = method == "auto";
            let servers = if dhcp && ignore != "yes" {
                Vec::new()
            } else {
                dns.split([',', ' '])
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            };
            let ignore = if ignore == "yes" { "yes" } else { "no" };
            Ok(Network {
                undo: nmcli_modify(&conn, dns, ignore),
                query,
                id: conn.clone(),
                label: conn,
                servers,
                dhcp,
            })
        }
        Os::Windows => {
            let out = ctx.query("powershell", &["-NoProfile", "-Command", WINDOWS_ROUTE])?;
            let line = out.stdout.lines().next().unwrap_or("").trim().to_owned();
            let Some((index, guid)) = line.split_once('|') else {
                bail!("odd cannot find the network in use: {}", out.reason());
            };
            // With no default route, the answer is only the separator.
            if index.parse::<u32>().is_err() {
                bail!("this computer has no default route, so odd cannot find the network in use");
            }
            let is_guid = |c: char| c.is_ascii_hexdigit() || "{-}".contains(c);
            if guid.is_empty() || !guid.chars().all(is_guid) {
                bail!("odd cannot find the adapter of the interface {index}");
            }
            let query = cmd(
                "powershell",
                &["-NoProfile", "-Command", &windows_read(guid)],
            );
            let servers: Vec<String> = run(ctx, &query)?
                .split([',', ' '])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            let undo = windows_undo(guid, &servers);
            Ok(Network {
                query,
                undo: cmd("powershell", &["-NoProfile", "-Command", &undo]),
                id: index.to_owned(),
                label: format!("The interface {index}"),
                servers,
                dhcp: true,
            })
        }
    }
}

/// The interface in the answer of `ip route show default`.
pub(super) fn route_device(route: &str) -> Option<String> {
    let mut words = route.split_whitespace().skip_while(|w| *w != "dev");
    words.nth(1).map(str::to_owned)
}

/// The service of a device, in the answer of `-listnetworkserviceorder`. The
/// person can give a service another name than its hardware port.
fn service_of(order: &str, dev: &str) -> Option<String> {
    let end = format!(", Device: {dev})");
    let mut service = None;
    for line in order.lines().map(str::trim) {
        if line.starts_with("(Hardware Port: ") {
            if line.ends_with(&end) {
                return service;
            }
        } else {
            // A line such as `(1) Wi-Fi`, or `(*) Wi-Fi` for one that is off.
            service = line.split_once(") ").map(|(_, name)| name.to_owned());
        }
    }
    None
}

/// The answer of a command that only reads.
fn run(ctx: &Ctx<'_>, (program, args): &Line) -> Result<String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = ctx.query(program, &args)?;
    if !out.success() {
        bail!("{program} failed: {}", out.reason());
    }
    Ok(out.stdout)
}

/// Runs a command that changes the host.
fn change(ctx: &mut Ctx<'_>, (program, args): &Line) -> Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = ctx.change(program, &args)?;
    if !out.success() {
        bail!("{program} failed: {}", out.reason());
    }
    Ok(())
}

fn nmcli_modify(conn: &str, dns: &str, ignore: &str) -> Line {
    cmd(
        "nmcli",
        &[
            "connection",
            "modify",
            conn,
            "ipv4.dns",
            dns,
            "ipv4.ignore-auto-dns",
            ignore,
        ],
    )
}

/// The command that sets the servers of a network, or DHCP when `list` is
/// empty.
fn set_line(os: Os, id: &str, list: &[String]) -> Line {
    match os {
        Os::MacOs => {
            let mut args = vec!["-setdnsservers", id];
            if list.is_empty() {
                args.push("Empty");
            } else {
                args.extend(list.iter().map(String::as_str));
            }
            cmd("networksetup", &args)
        }
        Os::Linux => {
            let ignore = if list.is_empty() { "no" } else { "yes" };
            nmcli_modify(id, &list.join(" "), ignore)
        }
        Os::Windows => {
            let tail = if list.is_empty() {
                "-ResetServerAddresses".to_owned()
            } else {
                format!("-ServerAddresses ({})", quoted(list))
            };
            let command = format!("Set-DnsClientServerAddress -InterfaceIndex {id} {tail}");
            cmd("powershell", &["-NoProfile", "-Command", &command])
        }
    }
}

fn set(ctx: &mut Ctx<'_>, net: &Network, list: &[String]) -> Result<()> {
    if net.servers == list {
        return Ok(());
    }
    let mut query = vec![net.query.0];
    query.extend(net.query.1.iter().map(String::as_str));
    let new = set_line(ctx.host.os, &net.id, list);
    if ctx.host.os != Os::Linux {
        return state::change_value(ctx, NAME, &query, net.undo.clone(), &mut |ctx| {
            change(ctx, &new)
        });
    }
    let before = state::steps(ctx, NAME)?;
    // Undo runs newest first, so it uses the old servers after it wrote them.
    let step = Undo::Call {
        action: USE.into(),
        arg: net.id.clone(),
    };
    state::record(ctx, NAME, step)?;
    let mut failed = None;
    state::change_value(ctx, NAME, &query, net.undo.clone(), &mut |ctx| {
        change(ctx, &new)?;
        if let Err(why) = use_servers(ctx, &net.id) {
            // The network can be down now, so go back at once.
            change(ctx, &net.undo)?;
            failed = Some((why, use_servers(ctx, &net.id)));
        }
        Ok(())
    })?;
    match failed {
        None => Ok(()),
        Some((why, back)) => {
            state::forget(ctx, NAME, &|s| !before.contains(s))?;
            match back {
                Ok(()) => bail!("{why:#}. odd put the old servers back"),
                Err(_) => bail!(
                    "{why:#}. odd wrote the old servers back, but {0} does not start. Start it with: nmcli connection up {1}",
                    net.label,
                    crate::profile::sh_quote(&net.id)
                ),
            }
        }
    }
}

/// Makes NetworkManager use the servers that a connection has now. It does
/// nothing for a connection that is not active.
fn use_servers(ctx: &mut Ctx<'_>, conn: &str) -> Result<()> {
    let devices = cmd(
        "nmcli",
        &["-g", "GENERAL.DEVICES", "connection", "show", conn],
    );
    let devices = run(ctx, &devices)?;
    let Some(device) = devices.trim().split(',').next().filter(|d| !d.is_empty()) else {
        return Ok(());
    };
    // A reapply keeps the connection up. Not each change and not each device
    // can do it, and then the connection must start again.
    if change(ctx, &cmd("nmcli", &["device", "reapply", device])).is_ok() {
        return Ok(());
    }
    if crate::session::ssh(ctx).is_some() {
        ctx.say(&format!(
            "Warning: odd starts {conn} again now. This can cut your SSH session."
        ));
    }
    change(ctx, &cmd("nmcli", &["connection", "up", conn]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::oddity::dispatch;
    use crate::run::Output;
    use crate::testing::TestCtx;

    fn odd(t: &mut TestCtx, args: &[&str]) -> Exit {
        let argv = ["odd", "dns"].iter().chain(args).map(Into::into).collect();
        dispatch(argv, &mut t.ctx(), &[&Dns])
    }

    #[test]
    fn preset_names_give_the_addresses() {
        assert_eq!(
            servers(&["cloudflare".into()]).unwrap(),
            ["1.1.1.1", "1.0.0.1"]
        );
        assert_eq!(
            servers(&["quad9".into()]).unwrap(),
            ["9.9.9.9", "149.112.112.112"]
        );
        assert_eq!(servers(&["8.8.8.8".into()]).unwrap(), ["8.8.8.8"]);
    }

    #[test]
    fn a_bad_address_exits_2() {
        let mut t = TestCtx::new(Os::MacOs);
        assert_eq!(odd(&mut t, &["set", "1.2.3"]), Exit::Usage);
        assert!(t.runner.calls().is_empty());
    }

    const SERVICES: &str = "An asterisk (*) denotes that a network service is disabled.\n(1) Ethernet\n(Hardware Port: Ethernet, Device: en1)\n\n(2) Wi-Fi\n(Hardware Port: Wi-Fi, Device: en0)\n\n(*) Office (2) Cable\n(Hardware Port: USB LAN, Device: en7)\n";

    fn macos(before: &str) -> TestCtx {
        let t = TestCtx::new(Os::MacOs);
        t.runner.answer(
            "route",
            &[],
            Output::ok("   route to: default\ndestination: default\n  interface: en0\n"),
        );
        t.runner.answer(
            "networksetup",
            &["-listnetworkserviceorder"],
            Output::ok(SERVICES),
        );
        t.runner
            .answer("networksetup", &["-getdnsservers"], Output::ok(before));
        t.runner
            .answer("networksetup", &["-setdnsservers"], Output::ok(""));
        t
    }

    #[test]
    fn macos_sets_the_service_of_the_default_route() {
        let mut t = macos("There aren't any DNS Servers set on Wi-Fi.\n");
        assert_eq!(odd(&mut t, &["set", "cloudflare"]), Exit::Done);
        let set = t
            .runner
            .calls()
            .into_iter()
            .find(|c| c[1] == "-setdnsservers")
            .unwrap();
        assert_eq!(set[2..], ["Wi-Fi", "1.1.1.1", "1.0.0.1"]);
    }

    #[test]
    fn macos_finds_a_service_with_another_name() {
        assert_eq!(service_of(SERVICES, "en7").unwrap(), "Office (2) Cable");
        assert_eq!(service_of(SERVICES, "en0").unwrap(), "Wi-Fi");
        assert_eq!(service_of(SERVICES, "utun3"), None);
    }

    #[test]
    fn macos_that_does_not_give_the_servers_is_an_error() {
        let mut t = macos("");
        let why = Output::fail(4, "Wi-Fi is not a recognized network service.");
        t.runner.answer("networksetup", &["-getdnsservers"], why);
        assert_eq!(odd(&mut t, &["show"]), Exit::Failed);
        assert!(!t.output().contains("DHCP"), "{}", t.output());
    }

    #[test]
    fn undo_goes_back_to_dhcp() {
        let mut t = macos("There aren't any DNS Servers set on Wi-Fi.\n");
        odd(&mut t, &["set", "google"]);
        odd(&mut t, &["--undo"]);
        let last = t.runner.calls().pop().unwrap();
        assert_eq!(last[1..], ["-setdnsservers", "Wi-Fi", "Empty"]);
    }

    #[test]
    fn undo_puts_back_the_servers_before() {
        let mut t = macos("192.168.1.1\n");
        odd(&mut t, &["set", "google"]);
        odd(&mut t, &["--undo"]);
        let last = t.runner.calls().pop().unwrap();
        assert_eq!(last[1..], ["-setdnsservers", "Wi-Fi", "192.168.1.1"]);
    }

    #[test]
    fn linux_without_nmcli_changes_nothing() {
        let mut t = TestCtx::new(Os::Linux);
        assert_eq!(odd(&mut t, &["set", "cloudflare"]), Exit::Failed);
        assert!(t.output().contains("NetworkManager"), "{}", t.output());
        assert!(t.runner.calls().is_empty());
    }

    fn linux() -> TestCtx {
        let t = TestCtx::new(Os::Linux);
        t.runner.with_path(&["nmcli"]);
        t.runner.answer(
            "ip",
            &[],
            Output::ok("default via 192.168.1.1 dev wlan0 proto dhcp metric 600\n"),
        );
        t.runner.answer(
            "nmcli",
            &["-t"],
            Output::ok("Wired:eth0\nHome\\:5G:wlan0\n"),
        );
        t.runner
            .answer("nmcli", &["-g"], Output::ok("auto\n\nno\n"));
        t.runner
            .answer("nmcli", &["-g", "GENERAL.DEVICES"], Output::ok("wlan0\n"));
        t.runner
            .answer("nmcli", &["device", "reapply"], Output::ok(""));
        t.runner
            .answer("nmcli", &["connection", "modify"], Output::ok(""));
        t.runner
            .answer("nmcli", &["connection", "up"], Output::ok(""));
        t
    }

    #[test]
    fn linux_sets_the_active_connection() {
        let mut t = linux();
        assert_eq!(odd(&mut t, &["set", "quad9"]), Exit::Done);
        let modify = t
            .runner
            .calls()
            .into_iter()
            .find(|c| c.get(2).is_some_and(|a| a == "modify"))
            .unwrap();
        assert_eq!(
            modify[3..],
            [
                "Home:5G",
                "ipv4.dns",
                "9.9.9.9 149.112.112.112",
                "ipv4.ignore-auto-dns",
                "yes"
            ]
        );
    }

    /// A connection with a static address and one server.
    fn linux_static() -> TestCtx {
        let t = linux();
        let answer = Output::ok("manual\n192.168.1.1\nno\n");
        t.runner.answer("nmcli", &["-g"], answer);
        t
    }

    fn last_modify(t: &TestCtx) -> Vec<String> {
        let calls = t.runner.calls();
        let modify = |c: &&Vec<String>| c.get(2).is_some_and(|a| a == "modify");
        calls.iter().rfind(modify).unwrap()[4..].to_vec()
    }

    #[test]
    fn undo_puts_back_the_servers_of_a_static_connection() {
        let mut t = linux_static();
        assert_eq!(odd(&mut t, &["set", "quad9"]), Exit::Done);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert_eq!(
            last_modify(&t),
            ["ipv4.dns", "192.168.1.1", "ipv4.ignore-auto-dns", "no"]
        );
    }

    #[test]
    fn undo_puts_back_a_server_beside_those_of_dhcp() {
        let mut t = linux();
        let answer = Output::ok("auto\n10.0.0.1,10.0.0.2\nno\n");
        t.runner.answer("nmcli", &["-g"], answer);
        odd(&mut t, &["show"]);
        assert!(t.output().contains("DHCP"), "{}", t.output());
        odd(&mut t, &["set", "quad9"]);
        odd(&mut t, &["--undo"]);
        assert_eq!(last_modify(&t)[1], "10.0.0.1,10.0.0.2");
    }

    fn ran(t: &TestCtx, words: &[&str]) -> usize {
        t.runner
            .calls()
            .iter()
            .filter(|c| {
                c[1..].starts_with(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>())
            })
            .count()
    }

    #[test]
    fn linux_keeps_the_connection_up() {
        let mut t = linux();
        odd(&mut t, &["set", "quad9"]);
        odd(&mut t, &["--undo"]);
        assert_eq!(ran(&t, &["device", "reapply", "wlan0"]), 2);
        assert_eq!(ran(&t, &["connection", "up"]), 0);
        let calls = t.runner.calls();
        assert_eq!(calls.last().unwrap()[2], "reapply");
    }

    #[test]
    fn linux_starts_the_connection_again_when_it_must() {
        let mut t = linux();
        t.runner.answer(
            "nmcli",
            &["device", "reapply"],
            Output::fail(1, "not possible"),
        );
        assert_eq!(odd(&mut t, &["set", "quad9"]), Exit::Done);
        assert_eq!(ran(&t, &["connection", "up", "Home:5G"]), 1);
        assert!(!t.output().contains("Warning"), "{}", t.output());
        let line = "10.0.0.5 50000 10.0.0.2 22";
        t.env.insert("SSH_CONNECTION".into(), line.into());
        odd(&mut t, &["set", "google"]);
        assert!(
            t.output().contains("cut your SSH session"),
            "{}",
            t.output()
        );
    }

    #[test]
    fn linux_puts_the_old_servers_back_when_the_connection_does_not_start() {
        let mut t = linux_static();
        let secrets = Output::fail(4, "Secrets were required, but not provided");
        t.runner.answer(
            "nmcli",
            &["device", "reapply"],
            Output::fail(1, "not possible"),
        );
        t.runner.answer("nmcli", &["connection", "up"], secrets);
        assert_eq!(odd(&mut t, &["set", "quad9"]), Exit::Failed);
        assert_eq!(ran(&t, &["connection", "modify"]), 2);
        assert_eq!(last_modify(&t)[1], "192.168.1.1");
        assert!(
            t.output().contains("Secrets were required"),
            "{}",
            t.output()
        );
        assert!(
            t.output().contains("nmcli connection up 'Home:5G'"),
            "{}",
            t.output()
        );
        assert_eq!(state::steps(&t.ctx(), NAME).unwrap(), []);
    }

    #[test]
    fn a_failed_change_keeps_the_step_of_the_first_change() {
        let mut t = linux_static();
        assert_eq!(odd(&mut t, &["set", "quad9"]), Exit::Done);
        let first = state::steps(&t.ctx(), NAME).unwrap();
        t.runner.answer(
            "nmcli",
            &["device", "reapply"],
            Output::fail(1, "not possible"),
        );
        t.runner
            .answer("nmcli", &["connection", "up"], Output::fail(4, "no"));
        assert_eq!(odd(&mut t, &["set", "google"]), Exit::Failed);
        assert_eq!(state::steps(&t.ctx(), NAME).unwrap(), first);
    }

    #[test]
    fn a_static_connection_has_no_dhcp() {
        let mut t = linux_static();
        assert_eq!(odd(&mut t, &["show"]), Exit::Done);
        assert_eq!(t.output(), "Home:5G: 192.168.1.1\n");
        assert_eq!(odd(&mut t, &["reset"]), Exit::Failed);
        assert!(!t.output().contains("servers of DHCP"), "{}", t.output());
        assert!(
            !t.runner
                .calls()
                .iter()
                .any(|c| c.contains(&"modify".into()))
        );
    }

    #[test]
    fn undo_keeps_servers_that_the_person_set_later() {
        let mut t = macos("192.168.1.1\n");
        odd(&mut t, &["set", "google"]);
        t.runner
            .answer("networksetup", &["-getdnsservers"], Output::ok("9.9.9.9\n"));
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Failed);
        let sets = t.runner.calls();
        assert_eq!(sets.iter().filter(|c| c[1] == "-setdnsservers").count(), 1);
    }

    #[test]
    fn undo_reads_the_record_of_the_last_release() {
        let mut t = linux();
        for args in [
            vec!["connection", "up", "Home:5G"],
            vec![
                "connection",
                "modify",
                "Home:5G",
                "ipv4.dns",
                "10.0.0.1",
                "ipv4.ignore-auto-dns",
                "yes",
            ],
        ] {
            let (program, args) = cmd("nmcli", &args);
            let program = program.into();
            state::record(&mut t.ctx(), NAME, Undo::Run { program, args }).unwrap();
        }
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert_eq!(last_modify(&t)[1], "10.0.0.1");
        assert_eq!(t.runner.calls().last().unwrap()[2], "up");
    }

    #[test]
    fn linux_refuses_ipv6() {
        let mut t = linux();
        assert_eq!(odd(&mut t, &["set", "2606:4700:4700::1111"]), Exit::Usage);
    }

    const GUID: &str = "{0A1B2C3D-0000-4000-8000-00AA00BB00CC}";

    /// A Windows whose default interface has these static servers.
    fn windows(servers: &str) -> TestCtx {
        let t = TestCtx::new(Os::Windows);
        t.runner.answer("powershell", &[], Output::ok(""));
        let route = ["-NoProfile", "-Command", WINDOWS_ROUTE];
        let answer = Output::ok(&format!("12|{GUID}\r\n"));
        t.runner.answer("powershell", &route, answer);
        let read = windows_read(GUID);
        let read = ["-NoProfile", "-Command", &read];
        t.runner.answer("powershell", &read, Output::ok(servers));
        t
    }

    #[test]
    fn windows_sets_the_default_interface() {
        let mut t = windows(",\r\n");
        assert_eq!(odd(&mut t, &["set", "cloudflare"]), Exit::Done);
        let set = t
            .runner
            .calls()
            .into_iter()
            .find(|c| c[3].starts_with("Set-Dns"))
            .unwrap();
        assert_eq!(
            set[3],
            "Set-DnsClientServerAddress -InterfaceIndex 12 -ServerAddresses ('1.1.1.1','1.0.0.1')"
        );
        odd(&mut t, &["--undo"]);
        let last = t.runner.calls().pop().unwrap();
        assert!(last[3].ends_with("-ResetServerAddresses"), "{last:?}");
    }

    #[test]
    fn windows_undo_finds_the_adapter_and_keeps_both_families() {
        let mut t = windows("10.0.0.1 10.0.0.2,fd00::1\r\n");
        odd(&mut t, &["show"]);
        assert!(
            t.output().contains("10.0.0.1 10.0.0.2 fd00::1"),
            "{}",
            t.output()
        );
        odd(&mut t, &["set", "quad9"]);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        let last = t.runner.calls().pop().unwrap();
        assert!(last[3].contains(GUID), "{last:?}");
        assert!(
            last[3].ends_with("-ServerAddresses ('10.0.0.1','10.0.0.2','fd00::1')"),
            "{last:?}"
        );
        assert!(!last[3].contains("-InterfaceIndex 12"), "{last:?}");
    }

    #[test]
    fn windows_with_no_network_records_nothing() {
        let mut t = TestCtx::new(Os::Windows);
        t.runner.answer("powershell", &[], Output::ok("|\r\n"));
        assert_eq!(odd(&mut t, &["set", "quad9"]), Exit::Failed);
        assert_eq!(t.runner.calls().len(), 1);
        assert_eq!(state::steps(&t.ctx(), NAME).unwrap(), []);
    }

    #[test]
    fn show_needs_no_admin() {
        let mut t = macos("1.1.1.1\n");
        t.is_admin = false;
        assert_eq!(odd(&mut t, &["show"]), Exit::Done);
        assert!(
            t.output().contains("Wi-Fi") && t.output().contains("1.1.1.1"),
            "{}",
            t.output()
        );
    }
}
