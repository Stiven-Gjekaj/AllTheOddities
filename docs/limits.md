<div align="center">
  <a href="../README.md"><b>AllTheOddities</b></a>
</div>

# Limits

What each oddity cannot do on each host, and what the tests do not cover.

## All oddities

- No unit test touches the real system. The tests give a fake host. So the
  first run on a real computer of each host is the real test, and the label
  stays experimental until that run.
- `odd` reads the network with the `curl` of the host, or `wget`. A Linux
  host with neither cannot read the network. The small `wget` of BusyBox, as
  on Alpine, is not enough, because some builds of it do not check the
  certificate. Install `curl` there.
- Two runs of `odd` at the same time do not mix their changes: the second one
  waits for the first. On a home directory that has no locks, such as some
  network drives, it does not wait.

## odd path

- On macOS and Linux, a new PATH reaches each new login shell. A shell that
  is open already does not see it.
- On Windows, a new `Path` reaches each new window. A window that is open
  already does not see it.
- After `odd path remove`, the open shell still has the directory. There,
  `odd path add` says that it is on PATH already. Open a new shell first.
- `odd` sees `ZDOTDIR` only when you export it.
- With fish, run `odd path` and `odd env` without `sudo`. fish keeps its
  variables for each person, so with `sudo` `odd` changes nothing and says so.

## odd ssh

- **macOS, in:** `systemsetup` can ask for Full Disk Access for the terminal.
  Then `odd` gives the steps in System Settings.
- **macOS, Tailscale:** the first run of Tailscale asks you to allow its VPN
  configuration. `tailscale up` can fail until you allow it. Run
  `odd ssh --tailscale` again after.
- **Linux, in:** `odd` knows the package managers of the Debian, Fedora,
  Arch and openSUSE families. On another distribution, install the SSH
  server first, then run `odd ssh --in`.
- **Linux, keys only:** `odd` checks the config with `/usr/sbin/sshd -t`. A
  distribution that keeps `sshd` elsewhere fails the check, and `odd` puts
  back the config.
- **Keys only:** `odd` writes `ChallengeResponseAuthentication no` and not
  `KbdInteractiveAuthentication no`. Windows 10 has OpenSSH 8.1, which does
  not know the new name. Each later OpenSSH takes the old name.
- **Keys only, for other people:** `odd` asks the server about the account
  that ran `sudo`, from this computer. A `Match` block for another person or
  another address can still let a password in, or refuse a key. On Windows,
  the check does not read the `Match` blocks for a person.
- **Keys with letters that are not UTF-8:** `odd` does not change such an
  `authorized_keys`. Save the file as UTF-8 first.
- **Out, the key path:** the config of SSH cannot hold a path with a double
  quote, a line end or `${`, and on macOS and Linux a backslash. `odd` then
  changes nothing.
- **The warning about your SSH connection:** in `tmux` or `screen` under
  `sudo`, `odd` cannot see the connection, and gives no warning.
- **Undo of the Tailscale part from odd 2026.12.1 or older:** the record does
  not say if the computer was on a tailnet before, so undo logs out.
- **Linux, Tailscale with no service:** when `odd` starts `tailscaled`
  itself, it uses userspace networking. Other computers on the tailnet reach
  the SSH server of this computer. Programs on this computer do not reach
  the tailnet, because the host has no tailnet routes. The state stays in
  memory, so `tailscaled` and the tailnet login stop at the next restart.
  The log is `~/.local/state/odd/tailscaled.log`.
- **Windows, Tailscale:** Tailscale SSH has no server on Windows, so
  `--tailscale-ssh` does nothing there.
- **Windows, out:** the `ssh-agent` service is off by default. Without an
  administrator, `odd` does not turn it on, and says how.
- **Under sudo:** the out part stops, because the key would belong to root.
  Run it without `sudo`.

## Facts that wait for a real computer

- That `systemsetup -setremotelogin on` works on the current macOS from a
  terminal with Full Disk Access.
- That a file that `curl` or `Invoke-WebRequest` downloads gets no download
  mark, so macOS and SmartScreen do not block `odd`.
- The whole of `odd ssh` on a new Windows 10, Windows 11, macOS and Linux
  computer.

## odd git

- A folder that you move or rename keeps its old path in `~/.gitconfig`. Run
  `odd git add` again for the new path.

## odd tweaks

- On Windows, `odd` writes a DWORD in the form that `reg query` prints, such
  as `0x1`. This waits for a test on a real Windows computer.
- macOS key repeat changes at the next login.
- On Linux, a file that the host reads after `90-odd.conf`, such as
  `99-sysctl.conf`, wins at the next start. `odd` sees only the value now.

## odd hostname

- On macOS, a name that was not set before (`HostName` often is not) stays
  set after undo. `odd` says so before the change.
- On Windows, the new name comes after a restart. Undo before that restart
  waits for a test on a real computer.

## odd dns

- On Linux, `odd dns` needs NetworkManager, and sets IPv4 servers only.
- On Windows, `odd` reads the static servers from the registry key of the
  interface. A VPN that sets its own servers can hide them.
- On Windows, undo with both IPv4 and IPv6 servers waits for a test on a real
  computer.
- The warning about an SSH session does not see each session. Under `sudo` in
  `tmux` or `screen`, `odd` cannot find it. This is the same for
  `odd firewall`.

## odd firewall

- `odd` sees only a rule for exactly the port. A service or a range, such as
  `OpenSSH` in ufw, can keep the port open after `close`.
- firewalld has one set of rules for now and one for each later start. `odd`
  changes both, in the zone of the interface of the default route. A zone that
  firewalld selects by the address of the sender is not the zone that `odd`
  changes.
- A port that version 2026.12.1 opened is in the default zone of firewalld.
  Undo closes it there.

## odd wifi-pass

- On Windows, `odd` reads the English labels of `netsh` (`SSID`,
  `Key Content`). On Windows in another language, it does not find them, and
  says so.
- On macOS, the system can hide the name of the current network. Then give the
  name: `odd wifi-pass <network>`.
- On Linux, reading a password can need `sudo`.
- On Windows, a network name with a space waits for a test: `odd` gives
  `netsh` the argument `name=<network>` in one piece.

## odd share

- One file at a time goes in memory before it goes out, so a very large file
  needs as much free memory.
- It answers 64 connections at the same time, and closes the others.
- The warning about hidden files looks at the first 10,000 names of the folder.
- With no default route, `odd` finds no address for the link, and says so.
- The link uses HTTP, not HTTPS. The token keeps strangers out, but a device
  on the same network can read the traffic.

## odd carry

- Both computers need Tailscale on the same tailnet. On Linux,
  `tailscale file get` needs `sudo`, or `tailscale set --operator=$USER`.
- `odd` packs the target of a link. A folder with a link that has no target, or
  with a link to a folder above it, can make `tar` fail on Linux. Then name
  the files, and not the folder.
- After a receive with no `--apply`, the unpacked files stay in the staging
  folder, which only you can read. So do the files in `earlier` and
  `not-copied`. Delete them when you do not need them.
- On macOS and Windows, `odd` looks in the usual Downloads folder only. macOS
  can ask to let the terminal read it.
- The receive from Downloads waits for a test with a real Taildrop.
- The record of undo holds the old text of a settings file. A token in a file
  such as `.zshrc` is in the record too, which only you can read.

## odd remote

- macOS can refuse to turn on Screen Sharing from a terminal. Then turn it on
  in System Settings.

## odd font

- An app that is open sees a new font after a restart of the app. On Windows,
  some apps see it after the next login.
- Two different fonts with one file name: the one that is there stays.

## odd devcert

- Firefox does not read the store of the system. Import `ca.pem` in Firefox,
  or turn on `security.enterprise_roots.enabled`.
- Chrome on Linux has its own store too. Import `ca.pem` in its settings.
- The key of the authority is in your home directory. Anybody who reads it
  can make a certificate that this computer trusts. Run `odd devcert --undo`
  when you no longer need it.

## odd apps

- The catalog is short. Add other apps with `[custom.<name>]`.
- Linux needs `sudo`, and knows the Debian, Fedora and Arch families.
- Debian stable has `firefox-esr` and no `firefox`. Add
  `[custom.firefox]` with `apt = "firefox-esr"` there.
- On Arch, run `pacman -Syu` first on a new computer. `odd` does not update
  the system for you.

## odd dualboot-clock

- The change on Windows takes effect at the next restart.

## odd autostart

- On Linux, systemd wants the full path of the program, such as
  `/usr/local/bin/sync`. A shell turns `~/bin/sync` into a full path before
  `odd` sees it.
- On Windows, only the record tells which entry is from `odd`. With no record,
  `odd` keeps the entry.

## odd cache-purge

- The size of the pnpm store counts files that a project also has, so the disk
  can gain less.
- `odd` does not read `GOCACHE`, or a cache folder in the settings file of a
  tool.

## odd break

- A program can accept a file with a fault. `jq` 1.7 reads the `bad-utf8`
  file, and puts another character in place of the bad byte.
- `odd` makes its own small file. It does not put a fault in a file of yours.

## odd changed

- `odd` cannot tell which program made a change.
- It covers application folders, startup items, services and PATH, and no
  other file. An app in another folder, such as `%LOCALAPPDATA%\Slack`, does
  not show.
- `~` for a shell file says that the file changed. The change can have nothing
  to do with PATH.
- On Windows and in `/opt`, `odd` sees a new folder, and not an update of an
  app in a folder that was there.
- On macOS, it does not read the login items of System Settings. On Windows,
  it does not read the scheduled tasks.
- Run `start` and `show` with the same rights. An administrator can read more
  files. `show` names a place that only one of the two runs could read.
- The read of the services of Windows waits for a test on a real Windows
  computer.
