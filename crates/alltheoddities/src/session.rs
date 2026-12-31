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
    let table = ctx.query("ps", &["-A", "-o", "pid=,ppid=,comm="]).ok()?;
    below_sshd(&table.stdout, std::process::id()).then_some(Ssh { port: None })
}

/// True when the process `pid` has an SSH server above it, in a table with the
/// number, the parent and the name of each process.
fn below_sshd(table: &str, mut pid: u32) -> bool {
    let rows: std::collections::HashMap<u32, (u32, &str)> = table
        .lines()
        .filter_map(|line| {
            let (pid, rest) = line.trim_start().split_once(' ')?;
            let (parent, name) = rest.trim_start().split_once(' ')?;
            Some((pid.parse().ok()?, (parent.parse().ok()?, name.trim())))
        })
        .collect();
    // A table can have a loop, because the host changes while `ps` reads it.
    for _ in 0..rows.len() {
        let Some((parent, name)) = rows.get(&pid) else {
            return false;
        };
        // The server of OpenSSH, of small computers, and of Tailscale SSH.
        if ["sshd", "dropbear", "tailscaled"]
            .iter()
            .any(|server| name.contains(server))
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
        let mut t = TestCtx::new(Os::Linux);
        assert_eq!(ssh(&t.ctx()), None);
        let line = "10.0.0.5 50000 10.0.0.2 2222";
        t.env.insert("SSH_CONNECTION".into(), line.into());
        assert_eq!(ssh(&t.ctx()), Some(Ssh { port: Some(2222) }));
    }

    #[test]
    fn under_sudo_the_processes_give_the_session() {
        let me = std::process::id();
        for (server, found) in [("sshd-session", true), ("login", false)] {
            let mut t = TestCtx::new(Os::Linux);
            t.env.insert("SUDO_USER".into(), "you".into());
            let table = format!(
                "    1     0 init\n   40     1 {server}\n   41    40 bash\n   42    41 sudo\n {me}    42 odd\n"
            );
            t.runner.answer("ps", &[], Output::ok(&table));
            assert_eq!(ssh(&t.ctx()).is_some(), found, "{server}");
        }
    }

    #[test]
    fn a_loop_in_the_table_ends() {
        assert!(!below_sshd("5 6 a\n6 5 b\n", 5));
    }
}
