# Changelog

Each release of `odd`. [docs/releasing.md](docs/releasing.md) gives the rules
of the versions, the codenames and the labels.

## 2026.12.2 "Barometer" (2026-12-31)

### New

- `odd path remove <dir>` takes one directory out of PATH.
- `odd env unset <NAME>` takes one variable out.
- `odd carry receive` reads the archive from Downloads on macOS and Windows.
- `odd cache-purge` finds a cache that `npm_config_cache`, `CARGO_HOME`,
  `GRADLE_USER_HOME` or `XDG_CACHE_HOME` moves.
- After a run that installs nothing, the installers print a line that runs
  `odd` again as an administrator. The line of `install.ps1` keeps
  `ODD_VERSION`.

### Fixed

Undo and the files of `odd`:

- Undo keeps the text that you write in a file between two changes of `odd`,
  and removes the block of `odd` also from a new file that you changed later.
- Undo stops before the first step when it needs an administrator, and tells
  you the command to run.
- Undo keeps a computer name, a Git setting or a Windows variable that you set
  later.
- Undo does not stay stuck on a step that has nothing to do, and it works
  after a later change to the same file failed.
- `odd` does not change a file that it cannot read as UTF-8 text, and keeps
  the lines below a block that lost its end marker.
- `odd` keeps the old text of a file when a write fails. A settings file that
  is a link stays a link.
- Two runs of `odd` at the same time do not lose a change.
- Under `sudo`, new files in your home and the state folder belong to you, and
  `odd` uses your shell. The record of `odd` is for your account only.

All commands:

- The line "Run again with" has the full path of `odd` and your options.
- A dry run does not say that the work is done.
- `odd` asks again after an answer that is not yes or no.
- `odd` runs also when a variable is not Unicode text, and stops with a clear
  message when there is no home directory.
- `odd` finds the firewall also when the computer uses another language.
- When wget is too small, `odd` tells you to install curl.

`odd ssh`:

- `odd ssh --in` reads the keys of GitHub before it turns on the server, and
  exits 1 when it cannot.
- `odd ssh --in` turns off passwords only when the server takes the keys and a
  key can log in. It works also when the config of the server has a password
  line first, and with the OpenSSH of winget.
- `odd ssh --in` corrects the modes of `~/.ssh` and `authorized_keys`.
- `odd ssh --in` restarts the SSH server when the run before could not.
- On Windows, `odd ssh --in` adds no second firewall rule when OpenSSH has
  one.
- `odd ssh --undo` restarts the SSH server, so password login works again at
  once. It keeps your keys while the server takes no password.
- `odd ssh --undo` keeps a Tailscale login, a start at boot and a service
  setting that were there before `odd`.
- `odd ssh --out` works with a key path that has a space, and `--key` does not
  change the mode of a folder that was there.
- `odd ssh --out` gives Git the ssh of Windows, and says when a step failed.
- `odd ssh --tailscale` uses the static binaries when it cannot get the
  install script, and deletes the file of the auth key also after Ctrl+C.
- `odd ssh` warns you before a step that can end your SSH connection.

Network and system:

- `odd firewall` keeps a port that was open before, and undo puts back a rule
  that `odd firewall close` deleted.
- `odd firewall` opens a firewalld port in the zone of the interface in use,
  and no longer loads firewalld again, so its other rules stay.
- `odd firewall` says so when it finds no firewall that it knows.
- `odd firewall` and `odd dns` give a warning before a step that can cut your
  SSH session.
- `odd dns` keeps the Linux network up, and undo puts back the exact servers.
- `odd dns` finds a macOS service with a changed name, and the Windows adapter
  in use.
- `odd remote --undo` keeps remote access that was on before.
- `odd remote` on Linux stops under `sudo`, and tells you to run it without
  `sudo`. It turned on the remote desktop of root before.
- `odd remote` and `odd ssh --in` leave no undo step when the system refuses
  the change.
- `odd hostname` keeps the pretty name of a Linux computer, and says when undo
  cannot take a name away.
- `odd hosts` ignores the letter case of a name, and tells you when a line of
  yours wins.
- `odd wifi-pass` shows a password with a space, a colon or a backslash
  correctly. It says "open" only for a network with no security.
- `odd wifi-pass` finds a Linux network whose connection has another name, and
  asks for the name when macOS hides it.
- `odd dualboot-clock` no longer moves the system clock on Linux, and undo
  keeps a setting that was there before.
- `odd tweaks` keeps a value that is better than its own, and undo puts back
  the kernel value on Linux. On macOS, `odd tweaks --undo` with `sudo` stops,
  and keeps its record.
- `odd share` gives a warning when a folder has hidden files, and when the
  link works only on this computer. It closes a connection that sends too much
  or takes too long.
- `odd devcert` works on Arch and openSUSE, and keeps its files in a folder
  that only you can open. Undo removes the exact authority from macOS.

`odd path` and `odd env`:

- `odd path` writes a directory name as plain text, also when it has special
  characters.
- On Windows, both keep each letter of a value, also letters with an accent.
  `odd path` finds the Path in each letter case, and changes nothing when it
  cannot read it.
- Both use `ZDOTDIR` of zsh and `.bash_login` of bash.
- With fish, undo of `odd path` removes the exact directory, and keeps one
  that you added yourself. `odd env list` shows the variables, and undo puts
  back the value before. Under `sudo`, both stop and tell you to run them
  without it.
- `odd env` refuses a value with a line break for sh, bash and zsh.

Tools and programs:

- Two folders with the same last name each keep their own email in `odd git`
  (issue 5).
- `odd git` keeps a file of yours that has the name of its profile file, and
  works with a Windows share and with special characters in a folder name.
- `odd carry` keeps newer files, the mode of each file and a private key that
  is there, and says which files it did not copy.
- `odd carry` sends the text of a settings file that is a link, and one
  damaged archive does not stop the others.
- `odd autostart` starts the new command when you add a name again, and keeps
  an entry that it did not make.
- `odd autostart remove` says when it did not work, and leaves nothing for
  `--undo`. Undo works after the file of a command is gone.
- `odd cache-purge` refuses `--all` with `--only`, and one cache that fails
  does not stop the others. It keeps the pnpm packages that something uses.
- `odd apps` installs a Debian package again after `apt remove`, and exits 1
  for an unknown name.
- `odd font` works with `--dry-run`, with a `.zip` on Linux, and after a run
  that stopped.
- `odd update` does not replace a newer version with an older one, and puts
  the old program back when the update fails on Windows.
- The installers keep the old `odd` when the new one does not run, and
  `install.sh` does nothing when its download is cut.

## 2026.12.1 "Barometer" (2026-12-28)

### New

- `odd break` (experimental): a ZIP, PNG or JSON file with one exact, named
  fault.
- `odd changed` (experimental): what an installer changed in the application
  folders, the startup items, the services and PATH.

### Fixed

- On Windows, `odd ssh --in` uses an `sshd` service that is there already,
  such as Win32-OpenSSH from winget or its MSI, and does not add the OpenSSH
  feature of Windows. It said only
  `Add-WindowsCapability : Element not found.` on a Windows where the feature
  was removed. When Windows cannot add the feature, `odd` installs
  Win32-OpenSSH with winget, if winget is there.
- `odd ssh --in` works on a new SSH server that has no host keys yet, as on a
  fresh Windows 11. `odd` makes the missing host keys before it checks the
  config. When the keys-only step fails, the Tailscale part still runs, and
  `odd` exits 1.
- `--undo` of an oddity no longer fails when a file that `odd` made is gone
  already. It also says "delete" for such a file, and not "put back".

## 2026.12.0 "Barometer" (2026-12-02)

### Fixed

- When a command fails, `odd` says why, also for a program that writes its
  errors to stdout. On Windows, `odd ssh --in` said only
  `sc start sshd failed:`, as `sc.exe` writes nothing to stderr.

## 2026.11.1 "Astrolabe" (2026-11-21)

### Fixed

- `odd ssh --tailscale` works on a Linux that the install script of Tailscale
  does not know, such as the SystemRescue live system. `odd` uses the static
  binaries of Tailscale, and starts `tailscaled` when no `tailscaled` runs.

## 2026.11.0 "Astrolabe" (2026-11-19)

The first release: 20 oddities, each one experimental.

### New

- `odd ssh` (experimental): makes SSH ready. It connects out to GitHub, lets
  other computers connect in with keys only, and joins Tailscale with an
  ephemeral key.
- `odd path` (experimental): adds a directory to the PATH of the user for
  good, and lists the PATH.
- `odd git` (experimental): a commit name and email for each folder, and
  signed commits.
- `odd env` (experimental): an environment variable of the user, for good.
- `odd tweaks` (experimental): the developer settings of a fresh computer.
- `odd hostname` (experimental): the name of the computer, in each place.
- `odd hosts` (experimental): entries of the hosts file, in a block of odd.
- `odd dns` (experimental): the DNS servers of the network in use.
- `odd wifi-pass` (experimental): the password of a saved Wi-Fi network, and
  a QR code.
- `odd firewall` (experimental): open or close a port.
- `odd share` (experimental): serve a file or a folder with a secret link.
- `odd expose` (experimental): share a local port on the tailnet or in public.
- `odd carry` (experimental): settings files to another computer, over
  Taildrop.
- `odd remote` (experimental): remote desktop.
- `odd font` (experimental): a font for the user only, or a Nerd Font by
  name.
- `odd devcert` (experimental): a trusted HTTPS certificate for localhost.
- `odd autostart` (experimental): a command at each login.
- `odd cache-purge` (experimental): the caches of developer tools.
- `odd apps` (experimental): the apps of one list.
- `odd dualboot-clock` (experimental): one clock for Windows and Linux.
- `odd list`, `odd update` and `odd --version`.
- The one-line installers `install.sh` and `install.ps1`.

### Removed

- `ssh/new-machine.sh` and `ssh/new-machine.ps1`. `odd ssh --out` does their
  steps.
