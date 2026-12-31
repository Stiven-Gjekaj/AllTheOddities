//! `odd firewall`: open or close a port in the firewall of the host.

use anyhow::{Result, bail};
use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;
use crate::state::{self, Undo};

const NAME: &str = "firewall";
/// The exit code of `firewall-cmd` for a zone that does not exist.
const NO_SUCH_ZONE: i32 = 112;

/// `odd firewall`.
pub struct Firewall;

fn port_args(name: &'static str, about: &'static str) -> Command {
    Command::new(name)
        .about(about)
        .arg(
            Arg::new("port")
                .required(true)
                .value_parser(value_parser!(u16).range(1..)),
        )
        .arg(
            Arg::new("udp")
                .long("udp")
                .action(ArgAction::SetTrue)
                .help("UDP in place of TCP"),
        )
}

impl Oddity for Firewall {
    fn name(&self) -> &'static str {
        NAME
    }
    fn summary(&self) -> &'static str {
        "Open or close a port in the firewall of the host."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd.subcommand(port_args("open", "Let connections in on a port"))
            .subcommand(port_args("close", "Stop connections on a port"))
            .subcommand(Command::new("list").about("List the ports that odd opened"))
    }
    fn needs_admin(&self, m: &ArgMatches, _ctx: &Ctx<'_>) -> bool {
        matches!(m.subcommand_name(), Some("open" | "close"))
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        let (open, a) = match m.subcommand() {
            Some(("open", a)) => (true, a),
            Some(("close", a)) => (false, a),
            _ => {
                list(ctx)?;
                return Ok(Exit::Done);
            }
        };
        let port = a.get_one::<u16>("port").copied().unwrap_or_default();
        let proto = if a.get_flag("udp") { "udp" } else { "tcp" };
        let spec = format!("{port}/{proto}");
        let places = places(ctx)?;
        if places.is_empty() {
            ctx.say("odd found no ufw and no firewalld that runs. It changed nothing.");
            ctx.say("Another firewall, such as nftables or iptables, can still close the port.");
            return Ok(Exit::Done);
        }
        if open {
            if open_port(ctx, &places, &spec)? {
                ctx.done(&format!("Port {spec} is open."));
            } else {
                ctx.say(&format!(
                    "Port {spec} is open already. odd changed nothing."
                ));
            }
        } else {
            if close_port(ctx, places, &spec)? {
                ctx.done(&format!("Port {spec} is closed."));
            } else {
                ctx.say(&format!(
                    "The firewall has no rule for exactly {spec}, so odd changed nothing."
                ));
                ctx.say("Another rule, such as a service or a range, can still open the port.");
            }
        }
        Ok(Exit::Done)
    }
    fn undo_call(&self, action: &str, arg: &str, ctx: &mut Ctx<'_>) -> Result<()> {
        let Some((spec, place)) = arg
            .split_once(" in ")
            .and_then(|(spec, word)| Some((spec, Place::from_word(word)?)))
            .filter(|_| action == "close")
        else {
            bail!("odd firewall has no undo step {action} {arg}");
        };
        // The person can delete the rule before.
        if place.rules(ctx, spec)?.is_empty() {
            return Ok(());
        }
        warn_ssh(ctx, spec);
        run_ok(ctx, place.program(), &place.close(spec))
    }
}

/// Warns before a step that closes the port of the present SSH session.
fn warn_ssh(ctx: &mut Ctx<'_>, spec: &str) {
    let Some(session) = crate::session::ssh(ctx) else {
        return;
    };
    let same = match session.port {
        Some(port) => format!("{port}/tcp") == spec,
        None => spec.ends_with("/tcp"),
    };
    if same {
        let which = match session.port {
            Some(_) => "This SSH session uses the port",
            None => "You are in an SSH session, and it can use the port",
        };
        ctx.say(&format!("Warning: {which} {spec}. odd closes it now."));
        ctx.say("Keep this session open until a new SSH connection works.");
    }
}

fn run_ok(ctx: &mut Ctx<'_>, program: &str, args: &[String]) -> Result<()> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = ctx.change(program, &refs)?;
    if !out.success() {
        bail!("{program} failed: {}", out.reason());
    }
    Ok(())
}

/// Opens a port, and records how to close it. A rule that is there already
/// belongs to the person, so it gets no step. Gives false when each place has
/// such a rule.
fn open_port(ctx: &mut Ctx<'_>, places: &[Place], spec: &str) -> Result<bool> {
    let mut changed = false;
    for place in places {
        let rules = place.rules(ctx, spec)?;
        if rules.iter().any(|r| !denies(r)) {
            continue;
        }
        let before = state::steps(ctx, NAME)?;
        // ufw puts the new rule in the place of a rule that denies the port.
        for args in rules {
            let program = place.program().to_owned();
            state::record(ctx, NAME, Undo::Run { program, args })?;
        }
        let close = Undo::Call {
            action: "close".into(),
            arg: format!("{spec} in {}", place.word()),
        };
        state::record(ctx, NAME, close)?;
        if let Err(why) = run_ok(ctx, place.program(), &place.open(spec)) {
            // The rule is not there, so undo has nothing to close.
            state::forget(ctx, NAME, &|s| !before.contains(s))?;
            return Err(why);
        }
        changed = true;
    }
    Ok(changed)
}

/// Closes a port, and takes the steps that close it out of the record. For a
/// rule that odd did not make, it records how to put the rule back. Gives false
/// when there is no rule to delete.
fn close_port(ctx: &mut Ctx<'_>, mut places: Vec<Place>, spec: &str) -> Result<bool> {
    // The network can have another zone now than when odd opened the port.
    let program = places.first().map(Place::program);
    let mut opened = Vec::new();
    for step in state::steps(ctx, NAME)? {
        if port_of(&step).as_deref() == Some(spec) {
            opened.extend(places_of(ctx, &step)?);
        }
    }
    for place in &opened {
        if Some(place.program()) == program && !places.contains(place) {
            places.push(place.clone());
        }
    }
    let mut changed = false;
    for place in &places {
        let mut rules = place.rules(ctx, spec)?;
        rules.retain(|r| !denies(r));
        let before = state::steps(ctx, NAME)?;
        let ours = opened.contains(place);
        for rule in rules {
            warn_ssh(ctx, spec);
            let close = place.close_rule(&rule, spec);
            if !ours {
                let step = Undo::Run {
                    program: place.program().to_owned(),
                    args: rule,
                };
                state::record(ctx, NAME, step)?;
            }
            if let Err(why) = run_ok(ctx, place.program(), &close) {
                state::forget(ctx, NAME, &|s| !before.contains(s))?;
                return Err(why);
            }
            changed = true;
        }
    }
    // Each place that odd opened with this firewall has no rule now.
    state::forget(ctx, NAME, &|s| {
        port_of(s).as_deref() == Some(spec) && program_of(s).as_deref() == program
    })?;
    // Version 2026.12.1 recorded one reload of firewalld for all its ports.
    if !state::steps(ctx, NAME)?
        .iter()
        .any(|s| port_of(s).is_some())
    {
        state::forget(ctx, NAME, &is_reload)?;
    }
    Ok(changed)
}

fn is_reload(step: &Undo) -> bool {
    matches!(step, Undo::Run { args, .. } if args[..] == ["--reload"])
}

/// True for a rule of ufw that stops connections.
fn denies(rule: &[String]) -> bool {
    matches!(
        rule.first().map(String::as_str),
        Some("deny") | Some("reject")
    )
}

/// The places that a step of [`port_of`] closes. Version 2026.12.1 named no
/// zone, so firewalld took the default one, for now and for each later start.
fn places_of(ctx: &Ctx<'_>, step: &Undo) -> Result<Vec<Place>> {
    Ok(match step {
        Undo::Call { arg, .. } => arg
            .split_once(" in ")
            .and_then(|(_, word)| Place::from_word(word))
            .into_iter()
            .collect(),
        Undo::Run { program, .. } if program == "netsh" => vec![Place::Windows],
        Undo::Run { program, .. } if program == "ufw" => vec![Place::Ufw],
        Undo::Run { .. } => firewalld(default_zone(ctx)?),
        _ => Vec::new(),
    })
}

/// The program that runs for a step.
fn program_of(step: &Undo) -> Option<String> {
    match step {
        Undo::Call { arg, .. } => {
            let (_, word) = arg.split_once(" in ")?;
            Some(Place::from_word(word)?.program().to_owned())
        }
        Undo::Run { program, .. } => Some(program.clone()),
        _ => None,
    }
}

fn firewalld(zone: String) -> Vec<Place> {
    vec![Place::Permanent(zone.clone()), Place::Runtime(zone)]
}

/// The zone of firewalld for an interface that has none of its own.
fn default_zone(ctx: &Ctx<'_>) -> Result<String> {
    let out = ctx.query("firewall-cmd", &["--get-default-zone"])?;
    let zone = out.stdout.trim();
    if !out.success() || zone.is_empty() {
        bail!(
            "odd could not read the default zone of firewalld: {}",
            out.reason()
        );
    }
    Ok(zone.to_owned())
}

/// The zone of the interface of the default route. An interface with no zone,
/// and a computer with no default route, use the default zone.
fn zone(ctx: &Ctx<'_>) -> Result<String> {
    let route = ctx.query("ip", &["route", "show", "default"]).ok();
    if let Some(dev) = route.and_then(|o| super::dns::route_device(&o.stdout)) {
        let ask = format!("--get-zone-of-interface={dev}");
        // The answer is `no zone`, with the exit code 2, when it has none.
        let out = ctx.query("firewall-cmd", &[&ask])?;
        let zone = out.stdout.trim();
        if out.success() && !zone.is_empty() {
            return Ok(zone.to_owned());
        }
    }
    default_zone(ctx)
}

/// One set of rules of a firewall.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Place {
    Windows,
    Ufw,
    /// The rules of a zone of firewalld that stay after a restart. The rules of
    /// now and the permanent rules are two sets. A reload would copy one to the
    /// other, and drop each rule that is only for now.
    Permanent(String),
    /// The rules of a zone of firewalld that work now.
    Runtime(String),
}

impl Place {
    /// The name in the record.
    fn word(&self) -> String {
        match self {
            Place::Windows => "the Windows firewall".into(),
            Place::Ufw => "ufw".into(),
            Place::Permanent(zone) => format!("the permanent zone {zone}"),
            Place::Runtime(zone) => format!("the zone {zone}"),
        }
    }

    fn from_word(word: &str) -> Option<Place> {
        if let Some(zone) = word.strip_prefix("the permanent zone ") {
            return Some(Place::Permanent(zone.to_owned()));
        }
        if let Some(zone) = word.strip_prefix("the zone ") {
            return Some(Place::Runtime(zone.to_owned()));
        }
        [Place::Windows, Place::Ufw]
            .into_iter()
            .find(|p| p.word() == word)
    }

    fn program(&self) -> &'static str {
        match self {
            Place::Windows => "netsh",
            Place::Ufw => "ufw",
            Place::Permanent(_) | Place::Runtime(_) => "firewall-cmd",
        }
    }

    /// The arguments of `firewall-cmd` for the rules of a zone.
    fn in_zone(&self, option: &str) -> Vec<String> {
        match self {
            Place::Permanent(zone) => words(&["--permanent", option, &format!("--zone={zone}")]),
            Place::Runtime(zone) => words(&[option, &format!("--zone={zone}")]),
            _ => Vec::new(),
        }
    }

    /// The arguments that open a port, such as `22/tcp`.
    fn open(&self, spec: &str) -> Vec<String> {
        let (port, proto) = spec.split_once('/').unwrap_or((spec, "tcp"));
        match self {
            Place::Windows => words(&[
                "advfirewall",
                "firewall",
                "add",
                "rule",
                &format!("name=odd-{port}-{proto}"),
                "dir=in",
                "action=allow",
                &format!("protocol={}", proto.to_uppercase()),
                &format!("localport={port}"),
            ]),
            Place::Ufw => words(&["allow", spec]),
            _ => self.in_zone(&format!("--add-port={spec}")),
        }
    }

    /// The arguments that delete one rule of [`Place::rules`].
    fn close_rule(&self, rule: &[String], spec: &str) -> Vec<String> {
        if *self != Place::Ufw {
            return self.close(spec);
        }
        // ufw finds a rule by its action and its port, with no comment.
        let rule = rule.iter().take_while(|w| *w != "comment").cloned();
        std::iter::once("delete".to_owned()).chain(rule).collect()
    }

    /// The arguments that close a port that odd opened.
    fn close(&self, spec: &str) -> Vec<String> {
        match self {
            Place::Windows => {
                let name = format!("name=odd-{}", spec.replace('/', "-"));
                words(&["advfirewall", "firewall", "delete", "rule", &name])
            }
            Place::Ufw => words(&["delete", "allow", spec]),
            _ => self.in_zone(&format!("--remove-port={spec}")),
        }
    }

    /// The rules for exactly this port, as the arguments that make them.
    fn rules(&self, ctx: &Ctx<'_>, spec: &str) -> Result<Vec<Vec<String>>> {
        let there = match self {
            Place::Windows => {
                let name = format!("name=odd-{}", spec.replace('/', "-"));
                let show = ["advfirewall", "firewall", "show", "rule", &name];
                ctx.query("netsh", &show)?.success()
            }
            Place::Ufw => {
                let out = ctx.query("ufw", &["show", "added"])?;
                if !out.success() {
                    bail!("odd could not read the rules of ufw: {}", out.reason());
                }
                return Ok(out
                    .stdout
                    .lines()
                    .filter_map(|l| ufw_rule(l, spec))
                    .collect());
            }
            Place::Permanent(_) | Place::Runtime(_) => {
                let args = self.in_zone(&format!("--query-port={spec}"));
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                let out = ctx.query("firewall-cmd", &args)?;
                match out.stdout.trim() {
                    "yes" => true,
                    "no" => false,
                    // The person can delete the zone, with its rules.
                    _ if out.status == NO_SUCH_ZONE => false,
                    _ => bail!(
                        "odd could not read the rules of firewalld: {}",
                        out.reason()
                    ),
                }
            }
        };
        Ok(if there {
            vec![self.open(spec)]
        } else {
            Vec::new()
        })
    }
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

/// The arguments of a line of `ufw show added`, such as
/// `ufw limit 22/tcp comment 'my ssh'`, when it is for exactly this port.
fn ufw_rule(line: &str, spec: &str) -> Option<Vec<String>> {
    let (rule, comment) = match line.split_once(" comment '") {
        Some((rule, comment)) => (rule, Some(comment.trim_end().trim_end_matches('\''))),
        None => (line, None),
    };
    let mut args: Vec<&str> = rule
        .trim()
        .strip_prefix("ufw ")?
        .split_whitespace()
        .collect();
    match args[..] {
        [_, port] if port == spec => {}
        [_, "log" | "log-all", port] if port == spec => {}
        _ => return None,
    }
    if let Some(comment) = comment {
        args.extend(["comment", comment]);
    }
    Some(words(&args))
}

/// The firewall that runs. Empty on a Linux with no firewall.
fn places(ctx: &Ctx<'_>) -> Result<Vec<Place>> {
    if ctx.host.os == Os::Windows {
        return Ok(vec![Place::Windows]);
    }
    if ctx.runner.on_path("ufw") {
        let out = ctx.query("ufw", &["status"])?;
        if !out.success() {
            bail!("odd could not read the state of ufw: {}", out.reason());
        }
        if out.stdout.contains("Status: active") {
            return Ok(vec![Place::Ufw]);
        }
    }
    if ctx.runner.on_path("firewall-cmd")
        && ctx.query("firewall-cmd", &["--state"])?.stdout.trim() == "running"
    {
        return Ok(firewalld(zone(ctx)?));
    }
    Ok(Vec::new())
}

/// The port that a step closes, as `22/tcp`. None for another step.
fn port_of(step: &Undo) -> Option<String> {
    match step {
        Undo::Call { action, arg } if action == "close" => {
            arg.split_once(" in ").map(|(spec, _)| spec.to_owned())
        }
        // The form of version 2026.12.1.
        Undo::Run { args, .. } => args.iter().find_map(|a| {
            a.strip_prefix("name=odd-")
                .map(|r| r.replacen('-', "/", 1))
                .or_else(|| a.strip_prefix("--remove-port=").map(str::to_owned))
                .or_else(|| {
                    (args.first().map(String::as_str) == Some("delete") && a.contains('/'))
                        .then(|| a.clone())
                })
        }),
        _ => None,
    }
}

fn list(ctx: &mut Ctx<'_>) -> Result<()> {
    let mut ports: Vec<String> = state::steps(ctx, NAME)?
        .iter()
        .filter_map(port_of)
        .collect();
    ports.dedup();
    if ports.is_empty() {
        ctx.say("odd firewall has opened no port.");
    }
    for p in ports {
        ctx.say(&p);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::oddity::dispatch;
    use crate::run::Output;
    use crate::testing::TestCtx;

    fn odd(t: &mut TestCtx, args: &[&str]) -> Exit {
        let argv = ["odd", "firewall"]
            .iter()
            .chain(args)
            .map(Into::into)
            .collect();
        dispatch(argv, &mut t.ctx(), &[&Firewall])
    }

    fn ran(t: &TestCtx, words: &[&str]) -> bool {
        t.runner
            .calls()
            .iter()
            .any(|c| c.len() >= words.len() && c.iter().zip(words).all(|(a, b)| a == b))
    }

    #[test]
    fn a_bad_port_exits_2() {
        let mut t = TestCtx::new(Os::Linux);
        assert_eq!(odd(&mut t, &["open", "0"]), Exit::Usage);
        assert_eq!(odd(&mut t, &["open", "70000"]), Exit::Usage);
        assert!(t.runner.calls().is_empty());
    }

    #[test]
    fn windows_adds_a_named_rule() {
        let mut t = windows();
        assert_eq!(odd(&mut t, &["open", "3000"]), Exit::Done);
        assert!(ran(
            &t,
            &[
                "netsh",
                "advfirewall",
                "firewall",
                "add",
                "rule",
                "name=odd-3000-tcp",
                "dir=in",
                "action=allow",
                "protocol=TCP",
                "localport=3000"
            ]
        ));
    }

    fn linux(ufw: bool, firewalld: bool) -> TestCtx {
        let t = TestCtx::new(Os::Linux);
        if ufw {
            t.runner.with_path(&["ufw"]);
        }
        if firewalld {
            t.runner.with_path(&["firewall-cmd"]);
        }
        t.runner
            .answer("ufw", &["status"], Output::ok("Status: active\n"));
        t.runner.answer("ufw", &["allow"], Output::ok(""));
        t.runner.answer("ufw", &["delete"], Output::ok(""));
        t.runner.answer("ufw", &["show"], Output::ok("(None)\n"));
        t.runner.answer("firewall-cmd", &[], Output::ok("no\n"));
        t.runner
            .answer("firewall-cmd", &["--state"], Output::ok("running\n"));
        in_zone(&t, Output::ok("public\n"));
        t.runner.answer(
            "firewall-cmd",
            &["--get-default-zone"],
            Output::ok("public\n"),
        );
        t
    }

    /// The answer of firewalld for the zone of the interface in use.
    fn in_zone(t: &TestCtx, zone: Output) {
        let route = Output::ok("default via 192.168.1.1 dev wlan0 proto dhcp metric 600\n");
        t.runner.answer("ip", &["route", "show", "default"], route);
        t.runner
            .answer("firewall-cmd", &["--get-zone-of-interface=wlan0"], zone);
    }

    /// The rules for port 80 that firewalld has in each zone from now on.
    fn port_80_is_open_in(t: &TestCtx, open: &str) {
        for zone in ["home", "public"] {
            let zone_arg = format!("--zone={zone}");
            let ask = ["--permanent", "--query-port=80/tcp", &zone_arg];
            let answer = if zone == open { "yes\n" } else { "no\n" };
            for args in [&ask[..], &ask[1..]] {
                t.runner.answer("firewall-cmd", args, Output::ok(answer));
            }
        }
    }

    #[test]
    fn firewalld_opens_and_closes_the_port_in_the_zone_of_the_interface() {
        let mut t = linux(false, true);
        in_zone(&t, Output::ok("home\n"));
        assert_eq!(odd(&mut t, &["open", "80"]), Exit::Done);
        port_80_is_open_in(&t, "home");
        // The computer goes to another network before undo.
        in_zone(&t, Output::ok("public\n"));
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        for verb in ["add", "remove"] {
            let port = format!("--{verb}-port=80/tcp");
            let change = ["firewall-cmd", "--permanent", &port, "--zone=home"];
            assert!(ran(&t, &change), "{verb}");
            assert!(ran(&t, &["firewall-cmd", &port, "--zone=home"]), "{verb}");
        }
    }

    #[test]
    fn firewalld_puts_an_interface_with_no_zone_in_the_default_one() {
        let mut t = linux(false, true);
        in_zone(&t, Output::fail(2, "no zone"));
        odd(&mut t, &["open", "80"]);
        assert!(ran(
            &t,
            &["firewall-cmd", "--add-port=80/tcp", "--zone=public"]
        ));
    }

    #[test]
    fn close_finds_the_port_that_odd_opened_in_another_zone() {
        let mut t = linux(false, true);
        in_zone(&t, Output::ok("home\n"));
        odd(&mut t, &["open", "80"]);
        port_80_is_open_in(&t, "home");
        in_zone(&t, Output::ok("public\n"));
        assert_eq!(odd(&mut t, &["close", "80"]), Exit::Done);
        assert!(t.output().contains("is closed"), "{}", t.output());
        assert!(ran(
            &t,
            &["firewall-cmd", "--remove-port=80/tcp", "--zone=home"]
        ));
        assert_eq!(state::steps(&t.ctx(), NAME).unwrap(), []);
    }

    #[test]
    fn close_finds_the_port_of_the_last_release_in_the_default_zone() {
        let mut t = linux(false, true);
        in_zone(&t, Output::ok("home\n"));
        for args in [
            vec!["--reload"],
            vec!["--permanent", "--remove-port=80/tcp"],
        ] {
            let step = Undo::Run {
                program: "firewall-cmd".into(),
                args: words(&args),
            };
            state::record(&mut t.ctx(), NAME, step).unwrap();
        }
        port_80_is_open_in(&t, "public");
        odd(&mut t, &["close", "80"]);
        assert!(ran(
            &t,
            &["firewall-cmd", "--remove-port=80/tcp", "--zone=public"]
        ));
        assert_eq!(state::steps(&t.ctx(), NAME).unwrap(), []);
    }

    #[test]
    fn undo_is_done_when_the_zone_is_gone() {
        let mut t = linux(false, true);
        in_zone(&t, Output::ok("home\n"));
        odd(&mut t, &["open", "80"]);
        let gone = || Output::fail(112, "Error: INVALID_ZONE: home");
        let ask = ["--permanent", "--query-port=80/tcp", "--zone=home"];
        t.runner.answer("firewall-cmd", &ask, gone());
        t.runner.answer("firewall-cmd", &ask[1..], gone());
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
    }

    /// A Windows with no rule of odd.
    fn windows() -> TestCtx {
        let t = TestCtx::new(Os::Windows);
        t.runner.answer("netsh", &[], Output::ok("Ok."));
        t.runner.answer(
            "netsh",
            &["advfirewall", "firewall", "show"],
            Output::fail(1, "No rules match the specified criteria."),
        );
        t
    }

    /// A host with a firewall whose rules open this port.
    fn has_rule(t: &TestCtx, spec: &str) {
        ufw_has(t, &format!("ufw allow {spec}\n"));
        let ask = format!("--query-port={spec}");
        for args in [vec!["--permanent", &ask], vec![ask.as_str()]] {
            t.runner.answer("firewall-cmd", &args, Output::ok("yes\n"));
        }
        let name = format!("name=odd-{}", spec.replace('/', "-"));
        let show = ["advfirewall", "firewall", "show", "rule", &name];
        t.runner.answer("netsh", &show, Output::ok("Rule Name: x"));
    }

    /// The rules that ufw shows from now on.
    fn ufw_has(t: &TestCtx, rules: &str) {
        t.runner.answer("ufw", &["show"], Output::ok(rules));
    }

    #[test]
    fn undo_keeps_a_port_that_was_open_before() {
        for rule in [
            "ufw allow 22/tcp",
            "ufw limit 22/tcp",
            "ufw allow log 22/tcp comment 'my ssh'",
        ] {
            let mut t = linux(true, false);
            ufw_has(
                &t,
                &format!("Added user rules (see 'ufw status' for running firewall):\n{rule}\n"),
            );
            assert_eq!(odd(&mut t, &["open", "22"]), Exit::Done);
            assert!(t.output().contains("open already"), "{}", t.output());
            odd(&mut t, &["--undo"]);
            assert!(!ran(&t, &["ufw", "allow"]), "{rule}");
            assert!(!ran(&t, &["ufw", "delete"]), "{rule}");
        }
    }

    #[test]
    fn undo_keeps_a_firewalld_port_that_was_open_only_for_now() {
        let mut t = linux(false, true);
        t.runner.answer(
            "firewall-cmd",
            &["--query-port=22/tcp"],
            Output::ok("yes\n"),
        );
        odd(&mut t, &["open", "22"]);
        let ask = ["--permanent", "--query-port=22/tcp"];
        t.runner.answer("firewall-cmd", &ask, Output::ok("yes\n"));
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert!(ran(
            &t,
            &["firewall-cmd", "--permanent", "--remove-port=22/tcp"]
        ));
        assert!(!ran(&t, &["firewall-cmd", "--remove-port=22/tcp"]));
    }

    #[test]
    fn undo_puts_back_a_ufw_rule_that_denied_the_port() {
        let mut t = linux(true, false);
        ufw_has(&t, "ufw deny 22/tcp comment 'not here'\n");
        t.runner.answer("ufw", &["deny"], Output::ok(""));
        odd(&mut t, &["open", "22"]);
        ufw_has(&t, "ufw allow 22/tcp\n");
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        let calls = t.runner.calls();
        assert_eq!(
            calls.last().unwrap()[..],
            ["ufw", "deny", "22/tcp", "comment", "not here"]
        );
        assert!(ran(&t, &["ufw", "delete", "allow", "22/tcp"]));
    }

    #[test]
    fn a_closed_port_leaves_the_record() {
        for (os, ufw) in [(Os::Windows, false), (Os::Linux, true), (Os::Linux, false)] {
            let mut t = if os == Os::Windows {
                windows()
            } else {
                linux(ufw, !ufw)
            };
            odd(&mut t, &["open", "3000"]);
            odd(&mut t, &["open", "3001"]);
            has_rule(&t, "3000/tcp");
            assert_eq!(odd(&mut t, &["close", "3000"]), Exit::Done);
            t.out.clear();
            odd(&mut t, &["list"]);
            assert_eq!(t.output(), "3001/tcp\n", "{os:?} ufw={ufw}");
            odd(&mut t, &["close", "3001"]);
            assert_eq!(state::steps(&t.ctx(), NAME).unwrap(), []);
        }
    }

    #[test]
    fn undo_puts_back_a_rule_of_the_person_that_close_deleted() {
        let mut t = linux(true, false);
        ufw_has(&t, "ufw limit 22/tcp comment 'my ssh'\n");
        t.runner.answer("ufw", &["limit"], Output::ok(""));
        assert_eq!(odd(&mut t, &["close", "22"]), Exit::Done);
        assert!(ran(&t, &["ufw", "delete", "limit", "22/tcp"]));
        t.out.clear();
        odd(&mut t, &["list"]);
        assert!(!t.output().contains("22"), "{}", t.output());
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        let last = t.runner.calls().pop().unwrap();
        assert_eq!(last, ["ufw", "limit", "22/tcp", "comment", "my ssh"]);
    }

    #[test]
    fn close_with_no_rule_says_that_the_port_can_be_open() {
        let mut t = linux(false, true);
        assert_eq!(odd(&mut t, &["close", "22"]), Exit::Done);
        assert!(!t.output().contains("is closed"), "{}", t.output());
        assert!(!ran(&t, &["firewall-cmd", "--remove-port=22/tcp"]));
        assert_eq!(state::steps(&t.ctx(), NAME).unwrap(), []);
    }

    #[test]
    fn a_warning_comes_before_the_port_of_this_ssh_session_closes() {
        for (session, port, warns) in [
            ("10.0.0.5 50000 10.0.0.2 22", "22", true),
            ("10.0.0.5 50000 10.0.0.2 2222", "22", false),
            ("", "22", false),
        ] {
            for args in [vec!["close", port], vec!["--undo"]] {
                let mut t = linux(true, false);
                odd(&mut t, &["open", port]);
                ufw_has(&t, "ufw allow 22/tcp\n");
                t.env.insert("SSH_CONNECTION".into(), session.into());
                t.out.clear();
                odd(&mut t, &args);
                assert_eq!(t.output().contains("Warning"), warns, "{session} {args:?}");
            }
        }
    }

    #[test]
    fn close_takes_out_the_steps_of_the_last_release() {
        let mut t = linux(false, true);
        for args in [
            vec!["--reload"],
            vec!["--permanent", "--remove-port=80/tcp"],
        ] {
            let step = Undo::Run {
                program: "firewall-cmd".into(),
                args: words(&args),
            };
            state::record(&mut t.ctx(), NAME, step).unwrap();
        }
        odd(&mut t, &["close", "80"]);
        assert_eq!(state::steps(&t.ctx(), NAME).unwrap(), []);
    }

    #[test]
    fn an_open_that_failed_leaves_no_step() {
        let mut t = windows();
        t.runner.answer(
            "netsh",
            &["advfirewall", "firewall", "add"],
            Output::fail(1, "The service has not been started."),
        );
        assert_eq!(odd(&mut t, &["open", "3000"]), Exit::Failed);
        assert_eq!(state::steps(&t.ctx(), NAME).unwrap(), []);
    }

    #[test]
    fn undo_after_the_person_deleted_the_rule_is_done() {
        let mut t = windows();
        odd(&mut t, &["open", "3000"]);
        let delete = ["advfirewall", "firewall", "delete"];
        t.runner
            .answer("netsh", &delete, Output::fail(1, "No rules match."));
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
    }

    #[test]
    fn a_rule_for_another_port_does_not_count() {
        for other in [
            "ufw allow 2222/tcp",
            "ufw allow 22/udp",
            "ufw allow from 10.0.0.5 to any port 22 proto tcp",
        ] {
            assert_eq!(ufw_rule(other, "22/tcp"), None, "{other}");
        }
    }

    #[test]
    fn a_firewall_that_does_not_answer_is_an_error() {
        let mut t = linux(true, false);
        t.runner.answer(
            "ufw",
            &["status"],
            Output::fail(1, "ERROR: You need to be root"),
        );
        assert_eq!(odd(&mut t, &["open", "22"]), Exit::Failed);
        assert!(t.output().contains("You need to be root"), "{}", t.output());
    }

    #[test]
    fn undo_reads_the_record_of_the_last_release() {
        let mut t = linux(true, false);
        for program in ["ufw", "firewall-cmd"] {
            let args = match program {
                "ufw" => words(&["delete", "allow", "80/tcp"]),
                _ => words(&["--permanent", "--remove-port=81/tcp"]),
            };
            let step = Undo::Run {
                program: program.into(),
                args,
            };
            state::record(&mut t.ctx(), NAME, step).unwrap();
        }
        odd(&mut t, &["list"]);
        assert_eq!(t.output(), "80/tcp\n81/tcp\n");
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert!(ran(&t, &["ufw", "delete", "allow", "80/tcp"]));
        assert!(ran(
            &t,
            &["firewall-cmd", "--permanent", "--remove-port=81/tcp"]
        ));
    }

    #[test]
    fn linux_uses_ufw_when_it_is_active() {
        let mut t = linux(true, true);
        odd(&mut t, &["open", "8080", "--udp"]);
        assert!(ran(&t, &["ufw", "allow", "8080/udp"]));
        assert!(!ran(&t, &["firewall-cmd", "--permanent"]));
    }

    #[test]
    fn linux_uses_firewalld_else() {
        let mut t = linux(false, true);
        odd(&mut t, &["open", "8080"]);
        assert!(ran(
            &t,
            &["firewall-cmd", "--permanent", "--add-port=8080/tcp"]
        ));
        assert!(ran(&t, &["firewall-cmd", "--add-port=8080/tcp"]));
    }

    #[test]
    fn firewalld_keeps_the_rules_that_are_only_for_now() {
        let mut t = linux(false, true);
        odd(&mut t, &["open", "8080"]);
        t.runner.answer(
            "firewall-cmd",
            &["--permanent", "--query-port=8080/tcp"],
            Output::ok("yes\n"),
        );
        t.runner.answer(
            "firewall-cmd",
            &["--query-port=8080/tcp"],
            Output::ok("yes\n"),
        );
        odd(&mut t, &["--undo"]);
        assert!(ran(
            &t,
            &["firewall-cmd", "--permanent", "--remove-port=8080/tcp"]
        ));
        assert!(ran(&t, &["firewall-cmd", "--remove-port=8080/tcp"]));
        assert!(!ran(&t, &["firewall-cmd", "--reload"]));
    }

    #[test]
    fn linux_with_no_firewall_changes_nothing() {
        let mut t = linux(false, false);
        assert_eq!(odd(&mut t, &["open", "8080"]), Exit::Done);
        assert!(t.output().contains("nftables"), "{}", t.output());
        assert!(!t.output().contains("open already"), "{}", t.output());
        assert!(t.runner.calls().is_empty());
    }

    #[test]
    fn undo_closes_the_port() {
        let mut t = linux(true, false);
        odd(&mut t, &["open", "8080"]);
        ufw_has(&t, "ufw allow 8080/tcp\n");
        odd(&mut t, &["--undo"]);
        assert!(ran(&t, &["ufw", "delete", "allow", "8080/tcp"]));
    }

    #[test]
    fn close_removes_the_rule() {
        let mut t = windows();
        has_rule(&t, "3000/tcp");
        odd(&mut t, &["close", "3000"]);
        assert!(ran(
            &t,
            &[
                "netsh",
                "advfirewall",
                "firewall",
                "delete",
                "rule",
                "name=odd-3000-tcp"
            ]
        ));
    }

    #[test]
    fn list_shows_the_open_ports() {
        for (os, ufw) in [(Os::Windows, false), (Os::Linux, true), (Os::Linux, false)] {
            let mut t = if os == Os::Windows {
                windows()
            } else {
                linux(ufw, !ufw)
            };
            odd(&mut t, &["open", "3000"]);
            t.out.clear();
            odd(&mut t, &["list"]);
            assert_eq!(t.output().trim(), "3000/tcp", "{os:?} ufw={ufw}");
        }
    }

    #[test]
    fn macos_is_not_a_host() {
        let mut t = TestCtx::new(Os::MacOs);
        assert_eq!(odd(&mut t, &["open", "80"]), Exit::Usage);
    }
}
