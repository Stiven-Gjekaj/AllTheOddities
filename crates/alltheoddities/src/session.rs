//! The SSH session that this run is in, for a warning before a step that can
//! cut it.

use crate::ctx::Ctx;
use crate::host::Os;

/// An SSH session, and its port on this computer when `odd` knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ssh {
    pub port: Option<u16>,
}

/// The SSH session of this run. None when the person sits at the computer.
pub fn ssh(ctx: &Ctx<'_>) -> Option<Ssh> {
    // The address and port of the client, then those of this computer.
    if let Some(line) = ctx.env.get("SSH_CONNECTION").filter(|l| !l.is_empty()) {
        let port = line.split_whitespace().nth(3);
        return Some(Ssh {
            port: port.and_then(|p| p.parse().ok()),
        });
    }
    // sudo removes the variable, so look for the server above this process.
    if ctx.host.os == Os::Windows || !ctx.env.contains_key("SUDO_USER") {
        return None;
    }
    let args = ["-A", "-o", "pid=", "-o", "ppid=", "-o", "comm="];
    let table = ctx.query("ps", &args).ok()?;
    below_server(&table.stdout, std::process::id()).then_some(Ssh { port: None })
}

/// Says that the next step can end the SSH connection of the person, if there
/// is one. `what` names the step.
pub fn warn(ctx: &mut Ctx<'_>, what: &str) {
    if ssh(ctx).is_some() {
        ctx.say(&format!(
            "Warning: you are connected with SSH, and {what} can end this connection. \
             Make sure that you can reach this computer in another way."
        ));
    }
}

/// True when the process `pid` has an SSH server above it, in a table with the
/// number, the parent and the program of each process.
fn below_server(table: &str, mut pid: u32) -> bool {
    let rows: std::collections::HashMap<u32, (u32, &str)> = table
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let pid = words.next()?.parse().ok()?;
            Some((pid, (words.next()?.parse().ok()?, words.next()?)))
        })
        .collect();
    // A table can have a loop, because the host changes while `ps` reads it.
    for _ in 0..rows.len() {
        let Some((parent, program)) = rows.get(&pid) else {
            return false;
        };
        let name = program.rsplit('/').next().unwrap_or(program);
        // The server of OpenSSH, of small computers, and of Tailscale SSH.
        if ["sshd", "dropbear", "tailscaled"]
            .iter()
            .any(|server| name.starts_with(server))
        {
            return true;
        }
        pid = *parent;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::Output;
    use crate::testing::TestCtx;

    #[test]
    fn the_variable_gives_the_port() {
        for os in [Os::MacOs, Os::Linux, Os::Windows] {
            let mut t = TestCtx::new(os);
            assert_eq!(ssh(&t.ctx()), None);
            let line = "10.0.0.5 50000 10.0.0.2 2222";
            t.env.insert("SSH_CONNECTION".into(), line.into());
            assert_eq!(ssh(&t.ctx()), Some(Ssh { port: Some(2222) }));
        }
    }

    #[test]
    fn under_sudo_the_parents_show_the_session() {
        let me = std::process::id();
        for (server, want) in [
            ("/usr/libexec/sshd-session", true),
            ("sshd", true),
            ("sshd: you@pts/0", true),
            ("dropbear", true),
            ("/usr/sbin/tailscaled", true),
            ("/usr/bin/login", false),
            ("ssh-agent", false),
        ] {
            let mut t = TestCtx::new(Os::Linux);
            t.env.insert("SUDO_USER".into(), "you".into());
            let ps = format!(
                "    1     0 /sbin/init\n   70     1 {server}\n   80    70 -bash\n\
                 {me}    80 odd\n   90     1 sshd\n"
            );
            t.runner.answer("ps", &[], Output::ok(&ps));
            assert_eq!(ssh(&t.ctx()).is_some(), want, "{server}");
        }
    }

    #[test]
    fn a_loop_in_the_table_ends() {
        assert!(!below_server("5 6 a\n6 5 b\n", 5));
    }

    #[test]
    fn without_a_connection_there_is_no_warning() {
        let mut t = TestCtx::new(Os::Linux);
        warn(&mut t.ctx(), "this step");
        assert_eq!(t.output(), "");
        t.env.insert("SSH_CONNECTION".into(), "a 1 b 22".into());
        warn(&mut t.ctx(), "this step");
        assert!(t.output().contains("this step can end this connection"));
    }
}
