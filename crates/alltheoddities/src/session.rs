//! The connection that the person uses to run `odd`.

use crate::ctx::Ctx;
use crate::host::Os;

/// True when the person is connected to this computer with SSH, and each
/// command goes over that connection. A change to the SSH server, the network
/// or the firewall can then end it.
pub fn over_ssh(ctx: &Ctx<'_>) -> bool {
    if ctx.env.contains_key("SSH_CONNECTION") {
        return true;
    }
    // sudo does not give the variable to odd. So look for the SSH server in
    // the programs that started odd.
    if ctx.host.os == Os::Windows || !ctx.env.contains_key("SUDO_USER") {
        return false;
    }
    ctx.query("ps", &["-A", "-o", "pid=", "-o", "ppid=", "-o", "comm="])
        .is_ok_and(|o| from_server(&o.stdout, std::process::id()))
}

/// True when a server for SSH started the process `pid`, itself or through
/// other programs. `ps` has a line for each process: its number, the number of
/// its parent, and its program.
fn from_server(ps: &str, pid: u32) -> bool {
    let parent_of = |pid: u32| {
        ps.lines().find_map(|line| {
            let mut words = line.split_whitespace();
            (words.next()?.parse() == Ok(pid)).then_some(())?;
            Some((words.next()?.parse::<u32>().ok()?, words.next()?))
        })
    };
    let mut pid = pid;
    // The limit stops a loop in the text.
    for _ in 0..64 {
        let Some((parent, program)) = parent_of(pid) else {
            return false;
        };
        let name = program.rsplit('/').next().unwrap_or(program);
        // tailscaled is the server of Tailscale SSH.
        if name.starts_with("sshd") || name.starts_with("tailscaled") {
            return true;
        }
        pid = parent;
    }
    false
}

/// Says that the next step can end the SSH connection of the person, if there
/// is one. `what` names the step.
pub fn warn(ctx: &mut Ctx<'_>, what: &str) {
    if over_ssh(ctx) {
        ctx.say(&format!(
            "Warning: you are connected with SSH, and {what} can end this connection. \
             Make sure that you can reach this computer in another way."
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::Output;
    use crate::testing::TestCtx;

    #[test]
    fn the_variable_of_ssh_shows_the_connection() {
        for os in [Os::MacOs, Os::Linux, Os::Windows] {
            let mut t = TestCtx::new(os);
            assert!(!over_ssh(&t.ctx()));
            t.env.insert("SSH_CONNECTION".into(), "a 1 b 22".into());
            assert!(over_ssh(&t.ctx()));
        }
    }

    #[test]
    fn under_sudo_the_parents_show_the_connection() {
        let me = std::process::id();
        for (server, want) in [
            ("/usr/libexec/sshd-session", true),
            ("sshd", true),
            ("sshd: you@pts/0", true),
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
            assert_eq!(over_ssh(&t.ctx()), want, "{server}");
        }
        assert!(!from_server("5 6 a\n6 5 b\n", 5));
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
