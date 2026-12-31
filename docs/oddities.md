<div align="center">
  <a href="../README.md"><b>AllTheOddities</b></a>
</div>

# The oddities

This document says what each oddity changes on each host, and what `--undo`
does. Each oddity is **experimental**: [releasing.md](releasing.md) says when
one becomes stable.

Each change goes into a record before `odd` makes it:
`~/.local/state/odd/<oddity>.json` on macOS and Linux, and
`%LOCALAPPDATA%\odd\state\<oddity>.json` on Windows. `--undo` reads the record
and reverts the changes, newest first. It keeps a file that changed again
after `odd` wrote it, and names that file. It also keeps a computer name and a
Git setting that you set after `odd`.

The record can hold the old text of a file that `odd` changed, and the old
value of a setting. On macOS and Linux, only you can read the record. On
Windows, it is in your private folder.

When a run changed the system, its undo needs an administrator too. `odd`
checks it before the first step, changes nothing, and exits 3. The record of
version 2026.12.1 still works.

## odd path

Adds a directory to the PATH of the user for good.

| Host | What `odd path add <dir>` changes | What undo does |
| :-- | :-- | :-- |
| macOS, Linux | A block of lines `export PATH="<dir>:$PATH"` in `~/.profile`, in `.zprofile` of `ZDOTDIR` or of the home directory when the shell is zsh, and in `~/.bash_profile`, or else `~/.bash_login`, when the shell is bash and that file exists | Removes the block. Deletes a file that `odd` made. |
| macOS, Linux with fish | Runs `fish_add_path -U <dir>`. The directory must exist. | Takes the directory out of `fish_user_paths` |
| Windows | Adds the directory to the user `Path` in the registry, keeps each `%VARIABLE%` in it, and tells open programs that the environment changed | Removes that entry, and only that entry |

A directory that PATH has already, with or without a trailing slash, or in
other letter case on Windows, changes nothing. The shell reads the name of the
directory as plain text, also when it has a `$`. `odd` refuses a name with a
`:`, or a `;` on Windows, because PATH cannot hold it.

`odd path remove <dir>` takes out one directory that `odd` added, and keeps the
others. It does not change a directory that you added yourself.

`odd path list` prints each entry of the PATH, and marks an entry that does
not exist (`missing`) or that comes again (`repeat`).

## odd ssh

Makes SSH ready, in three parts. With no part flag, `odd ssh` asks about each
part. `--out`, `--in` and `--tailscale` select the parts with no question.

### Out: connect from this computer to GitHub

| Step | What it changes | When it skips the step |
| :-- | :-- | :-- |
| 1 | Makes `~/.ssh`, and sets it to `700` on macOS and Linux. With `--key`, it makes the directory of the key if it is missing, and keeps the mode of one that is there. | Never. The step is safe to do again. |
| 2 | Makes an ed25519 key with `ssh-keygen`. `ssh-keygen` asks for the passphrase itself, so `odd` never sees it. `--no-passphrase` makes a key with none. | The key exists. `odd` keeps it. |
| 3 | Adds a block for `github.com` to `~/.ssh/config`, with `UseKeychain yes` on macOS | The block is there. |
| 4 | Gives the key to the agent: the keychain on macOS, the agent of `SSH_AUTH_SOCK` on Linux, the `ssh-agent` service on Windows. As an administrator on Windows, it sets the service to start with Windows. | No agent runs on Linux, or the service is off on Windows and `odd` is not an administrator. `odd` says how to fix it. |
| 5 | Windows only: sets `core.sshCommand` of Git to the ssh of Windows, because the ssh of Git for Windows does not use the agent of Windows | Git is not installed, you set `core.sshCommand` already, or the only ssh is the one of Git. |
| 6 | Sends the public key to GitHub with `gh ssh-key add` | `gh` has no signed-in account. `odd` prints the key and the link. |
| 7 | Tests the key with `ssh -T git@github.com` | `--dry-run` |

When step 4 or 5 fails, `odd` says why, does the other steps, and exits 1.

Under `sudo`, the out part stops before a change, because the key would
belong to root.

Undo removes the config block and the Git setting. It never deletes a key: a
deleted key cannot come back.

### In: let other computers connect to this one

This part needs an administrator.

First `odd` asks for a GitHub user, or takes `--github-user`, and reads
`https://github.com/<user>.keys`. When it cannot read the keys, or cannot read
the file of keys on this computer, the in part changes nothing, and `odd`
exits 1. Then it turns on the server:

| Host | What it changes |
| :-- | :-- |
| macOS | Turns on Remote Login with `systemsetup`. macOS can ask for Full Disk Access for this. Then `odd` gives the steps in System Settings. |
| Linux | Installs the SSH server with the package manager of the distribution, if neither the `ssh` nor the `sshd` unit exists, and starts it with `systemctl enable --now` |
| Windows | Adds the OpenSSH server feature if Windows does not have it, starts the `sshd` service and sets it to start with Windows, and adds the firewall rule `OpenSSH-Server-In-TCP` for port 22 when no rule of OpenSSH is on |

Then `odd` adds each key that is not there. On macOS and Linux, it sets
`~/.ssh` to `700` and `authorized_keys` to `600`, because the server refuses
the keys with other modes. On
Windows, the SSH server reads the keys of a member of Administrators from
`C:\ProgramData\ssh\administrators_authorized_keys`. `odd` writes that file,
and gives it to Administrators and SYSTEM only, by their SIDs, so it works on
Windows in each language.

**Keys only.** Then `odd` turns off password login:

1. It does so only when at least one key can log in. Otherwise passwords stay
   on, and `odd` says why. A line in `authorized_keys` that runs one command,
   that has a last date, or that is for a certificate does not count. Keys for
   root only do not count, because each other account then needs its password.
2. It writes `PasswordAuthentication no` and
   `ChallengeResponseAuthentication no` to
   `/etc/ssh/sshd_config.d/00-odd.conf` when the main config includes that
   directory before each line about passwords and before each `Match` line.
   Otherwise it adds them in a block at the top of `sshd_config`. The server
   keeps the first value that it reads.
3. It checks the config with `sshd -t`. A new server can have no host keys, so
   `odd` then makes them with `ssh-keygen -A`, and checks again. With
   `sshd -T`, it makes sure that passwords are off, that the server takes
   keys, and that it reads them from the file that `odd` wrote. If a check
   fails, it puts back the old config, and restarts nothing. The Tailscale
   part still runs, and `odd` exits 1.
4. It restarts the server, and asks you to test a key login from a second
   window before you close the first one.

`--keep-passwords` skips the keys-only step.

Undo puts back the config and restarts a server that runs, so it takes
passwords again. Then it removes the keys that `odd` added. When the config or
the restart fails, the keys stay. Undo also turns off the server and the
firewall rule that `odd` turned on. A server that started with the computer
before still does so. The SSH server program stays on the disk.

### Tailscale: reach this computer from anywhere

This part needs an administrator.

1. If the host has no Tailscale, `odd` asks, then installs it: the install
   script of Tailscale on Linux, the package of `pkgs.tailscale.com` on macOS,
   and `winget` on Windows. On macOS, allow the VPN configuration of Tailscale
   when macOS asks.
   On a Linux that the install script does not know, such as the SystemRescue
   live system, and when the script fails or does not come, `odd` downloads the static
   binaries of `pkgs.tailscale.com`. It unpacks them into its state
   directory, `~/.local/state/odd/tailscale`.
2. On Linux, it makes sure that `tailscaled` runs. It starts the systemd unit
   `tailscaled` when the host has one. Otherwise it starts `tailscaled` in
   the background with `--tun=userspace-networking --state=mem:`. It waits
   until `tailscaled` answers.
3. It reads the auth key from `TS_AUTHKEY`, or asks for it with hidden input.
   Make the key **ephemeral** and single-use at
   <https://login.tailscale.com/admin/settings/keys>. An ephemeral computer
   leaves the tailnet soon after it goes offline.
4. It writes the key to a file that only you can read, runs
   `tailscale up --auth-key=file:<path>`, and deletes the file at once, also
   after Ctrl+C. The key never goes on a command line, where the list of
   processes shows it.
5. It prints the tailnet name and address of the computer, and the command
   to connect: `ssh <user>@<name>`.

`--tailscale-ssh` lets Tailscale SSH serve the connections, on macOS and
Linux. Tailscale SSH has no server on Windows.

Undo gives back the state that was there. It runs `tailscale logout` when the
computer had no login, `tailscale down` when Tailscale was stopped, and
nothing when the computer was on a tailnet. It turns off Tailscale SSH when
`odd` turned it on.

### When you are connected with SSH

`odd` prints a warning before a step that can end your connection: keys-only
login, the Tailscale part, and undo of these. It does not wait for an answer.

## odd git

`odd git add <folder> --name <name> --email <email> [--sign]`

| What it changes | What undo does |
| :-- | :-- |
| Writes `~/.gitconfig-<folder>` with the name and the email. When another folder or a file of yours has that name, it takes `~/.gitconfig-<folder>-2`, and so on. | Deletes the file, or puts back the text before |
| Adds `[includeIf "gitdir/i:<folder>/"]` with the path of that file to a block of `~/.gitconfig` (`gitdir:` on Linux, which has case-sensitive paths) | Removes the block |
| With `--sign`: signs commits and tags with `~/.ssh/id_ed25519.pub`, and adds the key to `~/.ssh/allowed_signers` | Puts back `allowed_signers` |

The folder must exist. `odd` resolves its links, because git compares the
resolved path. `odd git list` prints each folder with its name and email.

## odd env

`odd env set <NAME> <value>`, `odd env unset <NAME>`, `odd env list`.

| Host | What it changes |
| :-- | :-- |
| macOS, Linux | A line `export NAME='value'` in a block of the same profiles as `odd path` |
| macOS, Linux with fish | `set -Ux NAME value` |
| Windows | The value `NAME` of `HKCU\Environment`, as `REG_SZ`, so a `%` stays as it is |

Undo removes the line. On Windows and with fish, it puts back the value before,
or deletes a value that did not exist. It keeps a value that you set later.

`odd env unset <NAME>` does the same for one variable, and keeps the others.
Except with fish and on Windows, a value cannot have a line break.

## odd tweaks

`odd tweaks` lists the tweaks of the host, on or off. `odd tweaks apply`
turns on the ones that are off. `--only <name>` selects tweaks, and
`--user-only` skips the ones that need an administrator.

| Host | Tweak | Administrator | What it sets |
| :-- | :-- | :-- | :-- |
| Windows | file-extensions | no | `HideFileExt` = 0 |
| Windows | hidden-files | no | `Hidden` = 1 |
| Windows | long-paths | yes | `LongPathsEnabled` = 1 |
| Windows | developer-mode | yes | `AllowDevelopmentWithoutDevLicense` = 1 |
| macOS | hidden-files | no | `com.apple.finder AppleShowAllFiles` = true, then restarts Finder. Undo restarts it too. |
| macOS | key-repeat | no | `KeyRepeat` = 2, `InitialKeyRepeat` = 15, from the next login |
| Linux | inotify-watches | yes | `fs.inotify.max_user_watches = 524288` in `/etc/sysctl.d/90-odd.conf`, then `sysctl -p` for that file |

A higher number of watches and a faster key repeat stay as they are. On macOS,
run `apply` and `--undo` without `sudo`, because `sudo` changes the settings of
root. With `sudo`, `odd` changes nothing and exits 2.

Undo puts back each value before, or deletes a value that did not exist. It
keeps a value that changed again after `odd` set it.

## odd hostname

`odd hostname <name>` needs an administrator. `odd hostname` prints the names.

| Host | What it changes |
| :-- | :-- |
| macOS | `ComputerName`, `LocalHostName` and `HostName` with `scutil` |
| Linux | `hostnamectl set-hostname --static --transient`, and the old name on the `127.0.1.1` line of `/etc/hosts` |
| Windows | `Rename-Computer`. The new name comes after the next restart. |

The name has 1 to 63 letters, digits and hyphens, and at most 15 characters
on Windows. Undo sets the old names back. On Linux, the pretty name, such as
`Ann's Laptop`, stays as it is.

## odd hosts

`odd hosts add <ip> <name>...`, `odd hosts remove <name>`, `odd hosts list`.
`add` and `remove` need an administrator. Each entry goes in a block of
`/etc/hosts`, or of `C:\Windows\System32\drivers\etc\hosts`. A name that
the block has already moves to the new address. The letter case of a name does
not count. When a line above the block has the name, that line wins, and `odd`
says so. Undo removes the block, and keeps each line that the person wrote.

## odd dns

`odd dns set <cloudflare | google | quad9 | address...>`, `odd dns reset`,
`odd dns show`. `set` and `reset` need an administrator.

| Host | The network in use | What it changes |
| :-- | :-- | :-- |
| macOS | The service of the interface of the default route | `networksetup -setdnsservers` |
| Linux | The NetworkManager connection of the device of the default route | `ipv4.dns` and `ipv4.ignore-auto-dns` with `nmcli`, then `nmcli device reapply` |
| Windows | The interface of the default route with the lowest sum of the two metrics | `Set-DnsClientServerAddress` |

Undo puts back the servers before, or the servers of DHCP when there were
none. On a Linux connection with a static address, there are no servers of
DHCP, so `reset` changes nothing and says so.

On Linux, the network stays up. When NetworkManager cannot take the servers
in that way, `odd` starts the connection again. In an SSH session, `odd`
gives a warning first. When the start fails, `odd` puts back the old servers.

## odd wifi-pass

`odd wifi-pass [<network>] [--qr]` changes nothing. With no network, it reads
the current one.

| Host | The current network | The password |
| :-- | :-- | :-- |
| macOS | `ipconfig getsummary` of the Wi-Fi device | The keychain, with `security`. macOS asks for your password. |
| Linux | `nmcli dev wifi`, the active line | `nmcli -s` of the connection for that network |
| Windows | `netsh wlan show interfaces` | `netsh wlan show profile ... key=clear` |

`--qr` prints a code in the format `WIFI:T:WPA;S:<name>;P:<password>;;`,
which the camera of a phone reads to join the network.

## odd firewall

`odd firewall open <port> [--udp]`, `close`, `list`. Windows and Linux.

| Host | What it changes |
| :-- | :-- |
| Windows | A rule `odd-<port>-<tcp|udp>` of `netsh advfirewall` |
| Linux with ufw active | `ufw allow <port>/<proto>` |
| Linux with firewalld running | `firewall-cmd --add-port` for now, and `--permanent --add-port` for each later start, in the zone of the interface in use |

On a Linux with no ufw and no firewalld that runs, `odd` changes nothing and
says so. Another firewall can still close the port.

Undo closes each port that `odd` opened, and puts back each rule that
`odd firewall close` deleted. A port that was open before `odd` stays open.
When the port is the one of your SSH session, `odd` gives a warning before it
closes the port.

## odd share

`odd share <path> [--port <n>]` serves a file or a folder until Ctrl+C, at
`http://<address>:<port>/<token>/`, and prints a QR code of the link. The
token is 16 random bytes. A request without it, or for a path outside the
shared folder, gets 404. It answers GET only. It changes nothing on the
computer. When a folder has hidden files, such as `.env`, `odd` gives a
warning, because the link shows them too. On the first run, the firewall of macOS or Windows can ask to let
`odd` take connections.

## odd expose

`odd expose <port> [--public]` runs `tailscale serve <port>`, or
`tailscale funnel <port>` with `--public`. Tailscale prints the URL, and
Ctrl+C stops the share. It needs Tailscale (`odd ssh --tailscale`).

## odd carry

`odd carry send <computer> [<file>...]` packs files of your home directory in
one `tar`, and sends it with Taildrop. With no file, it sends the settings
files that exist: `.ssh/config`, `.gitconfig`, `.gitconfig-*`, `.profile`,
`.zprofile`, `.bashrc`, `.zshrc`. It sends a private key only when you name
it.

When a settings file is a link, `odd` sends the text of its target.

`odd carry receive` gets the files, unpacks them into
`~/.local/state/odd/carry/files` (`%LOCALAPPDATA%\odd\state\carry\files` on
Windows), and lists them. On Linux, it waits for them with
`tailscale file get`. On macOS and Windows, Tailscale puts them in Downloads,
so `odd` looks there, and asks before it takes an archive. `odd`
does not touch the other files that Taildrop gives it, and names them.

`--apply` copies the files into your home directory:

- It uses the files of the last receive only. The files of an older receive
  that you did not apply go to `carry/earlier`.
- When you run `receive` first and `--apply` later, a file in your home
  directory that is newer than the one that came stays.
- A new program can still run, and a file that was for you only stays so. A
  file that is there keeps its own mode. A file in `.ssh` is for you only.
- A private key that is there stays. The one that came goes to
  `carry/not-copied`, and `odd` names it. So the record holds no private key.
- When `odd` did not copy each file, it names each one, keeps it in
  `carry/not-copied`, and exits 1. After a full copy it deletes the folder.

An archive that is damaged stops no other one. It stays with `.bad` after its
name. Undo puts back the files before.

## odd remote

| Host | What it turns on | Administrator |
| :-- | :-- | :-- |
| macOS | Screen Sharing (`launchctl load -w` of its daemon) | yes |
| Windows | Remote Desktop (`fDenyTSConnections` = 0) and its firewall rule | yes |
| Linux | GNOME Remote Desktop (`grdctl rdp enable`) | no, and not with `sudo` |

Windows Home has no Remote Desktop server, and `odd` says so. On Linux, set
the user name and the password in Settings, because `grdctl` takes them only
on the command line. GNOME Remote Desktop belongs to one person, so `odd`
stops under `sudo` there and changes nothing. Undo turns off only what `odd`
turned on. Remote access that was on before stays on.

## odd font

`odd font <file | folder | archive | name>` installs each `.ttf` and `.otf`
that it finds, for the user only, with no administrator. A name such as
`JetBrainsMono` downloads that Nerd Font from its latest release (`.zip` on
macOS and Windows, `.tar.xz` on Linux), and `tar` unpacks it. On Linux, a
`.zip` of your own needs `unzip`. A file or a folder with that name wins over
the Nerd Font.

| Host | Where the fonts go | Then |
| :-- | :-- | :-- |
| macOS | `~/Library/Fonts` | |
| Linux | `~/.local/share/fonts` | `fc-cache -f` |
| Windows | `%LOCALAPPDATA%\Microsoft\Windows\Fonts` | a value `<name> (TrueType)` in `HKCU\...\Fonts` |

A font file that is there already stays. On Windows, `odd` still adds its
registry value when it has none. Undo deletes the files that `odd`
copied, and their registry values.

## odd devcert

`odd devcert [<name>...]` makes, in `~/.local/share/odd/devcert`, or in
`%LOCALAPPDATA%\odd\devcert` on Windows:

1. A P-256 authority `odd devcert CA` (`ca.pem`, `ca.key`), one time.
2. `localhost.pem` and `localhost.key` for `localhost`, `127.0.0.1`, `::1` and
   each name that you give, for 825 days.
3. The trust of the host in the authority: the System keychain on macOS, the
   store of the distribution on Linux, the store of the user on Windows
   (Windows asks you).

Only you can open the folder. It uses the `openssl` of the host (Git for
Windows has one). Undo removes the trust, and keeps the files. Firefox has
its own store: import `ca.pem` there.

On Linux, the authority goes into the first of these folders that exists and
has its update command: `/etc/pki/trust/anchors` (openSUSE),
`/etc/ca-certificates/trust-source/anchors` (Arch),
`/etc/pki/ca-trust/source/anchors` (Fedora),
`/usr/local/share/ca-certificates` (Debian).

## odd autostart

`odd autostart add <name> -- <command> [args]`, `remove <name>`, `list`.

| Host | What `add` makes |
| :-- | :-- |
| macOS | `~/Library/LaunchAgents/com.odd.<name>.plist`, then `launchctl load -w` |
| Linux | `~/.config/systemd/user/odd-<name>.service`, then `systemctl --user enable --now` |
| Windows | The value `odd-<name>` in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` |

On macOS and Linux, the command also starts at once. A second `add` with the
same name stops the old command and starts the new one.

Each argument stays whole, with its spaces and quotes. The path of the command
must be a full path, or a name with no slash. Run `odd autostart` without
`sudo`, because a login belongs to one person.

`remove` and undo reverse it. `odd` changes, removes and lists only an entry
that it made.

## odd cache-purge

`odd cache-purge` lists the caches that exist, with their size and the number
of files, and asks for each one. `--all` deletes each one, `--only <name>`
selects, and `--list` deletes nothing. Use one of the three. The caches: npm,
pnpm, yarn, pip, cargo, go, gradle, and on macOS xcode (DerivedData) and
homebrew. A link in a cache goes, and its target stays. A cache folder that is
itself a link stays, and `odd` names its target. Each tool fills its cache
again when it needs it, so there is no undo.

The store of pnpm is more than a cache: global tools and some projects have
links into it. So `odd` runs `pnpm store prune`, which deletes only the
packages that nothing uses. With no `pnpm` on PATH, the store stays.

`odd` reads `npm_config_cache`, `CARGO_HOME` and `GRADLE_USER_HOME`, and
`XDG_CACHE_HOME` on Linux. When one cache fails, `odd` deletes the others and
exits 1.

## odd apps

`odd apps init` writes `~/.config/odd/apps.toml` (`%APPDATA%\odd\apps.toml`):

```toml
apps = ["git", "gh", "vscode"]

[custom.myapp]
brew = "myapp"        # or cask = "myapp"
winget = "Vendor.MyApp"
apt = "myapp"
```

`odd apps install` installs each app that is not installed, with Homebrew on
macOS (it offers to install Homebrew), apt, dnf or pacman on Linux (with
`sudo`), and winget on Windows. `odd apps catalog` lists the names that `odd`
knows: git, gh, vscode, firefox, chrome, nodejs, python, rustup, ripgrep, fd,
jq, neovim, tmux, vlc, obsidian. A `[custom.<name>]` table wins over the
catalog. A name that `odd` does not know makes the exit code 1, after the
other apps are installed.

## odd dualboot-clock

Windows keeps local time in the hardware clock, and Linux keeps UTC, so the
clock jumps by hours after each switch. One side is enough:

- On Windows (the better side): `odd dualboot-clock` sets
  `RealTimeIsUniversal` = 1, from the next restart.
- On Linux: `odd dualboot-clock --linux-local` runs
  `timedatectl set-local-rtc 1`. The time that the system shows does not
  change.

When the setting is there already, `odd` changes nothing, and undo keeps it.

## odd break

`odd break <format> --fault <name> -o <file>` makes a small file with one
exact fault, to test a program that reads files. `odd break --list` shows each
fault, and `odd break <format> --list` shows the faults of one format.

| Format | Fault | The one thing that is wrong |
| :-- | :-- | :-- |
| zip | `bad-crc` | The CRC-32 does not match the data. Both headers hold the same wrong value. |
| zip | `no-end-record` | The end-of-central-directory record is missing. |
| zip | `bad-offset` | The central directory points to the wrong place for the file header. |
| png | `bad-crc` | The CRC of the `IDAT` chunk is wrong. |
| png | `no-iend` | The `IEND` chunk is missing. |
| png | `short-data` | The image data has too few rows. Each checksum is correct. |
| json | `trailing-comma` | A comma comes before the last `}`. |
| json | `no-close` | The last `}` is missing. |
| json | `bad-utf8` | A string holds one byte that is not UTF-8. |

The same format and fault give the same bytes, on each host. `odd` never
overwrites a file, and does not make a missing folder. Undo deletes the files
that `odd break` made, and keeps a file that changed since.

## odd changed

`odd changed start` saves a snapshot. Run the installer. Then
`odd changed show` prints what is new (`+`), gone (`-`) and changed (`~`).
Another program can also cause a change in that time, such as an update, and
`odd` cannot tell which program made a change.

| Part | macOS | Linux | Windows |
| :-- | :-- | :-- | :-- |
| Applications | `/Applications`, `~/Applications` | The `.desktop` files of the system, the user, Flatpak and Snap, and the folders of `/opt` | The folders of `Program Files`, `Program Files (x86)` and `%LOCALAPPDATA%\Programs` |
| Startup items | The launch agents of the system and the user | The autostart files and the user units of systemd | The `Run` and `RunOnce` keys, and the two Startup folders |
| Services | `/Library/LaunchDaemons` | The service units of systemd, with their state | The services of the registry, with their start type |
| PATH | `/etc/paths`, `/etc/paths.d` and the shell files | `/etc/environment`, `/etc/profile.d` and the shell files | The `Path` of the user and of the system |

The snapshot is `changed-snapshot.json` in the state directory of `odd`. It
holds names, states and checksums, and no text of a file. The entries of PATH
are names. `start` asks before it replaces a snapshot. `show` keeps it.

Undo deletes the snapshot, and only the snapshot. It never removes what the
installer added.
