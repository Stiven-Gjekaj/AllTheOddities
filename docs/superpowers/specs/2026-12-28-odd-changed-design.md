# Design: `odd changed`

Date: 2026-12-28.
Status: approved. The owner left the choices to the agent.

## Intent

A person runs an installer and wants to know what it left on the computer.

    odd changed start     # saves a snapshot
    odd changed show      # compares the computer with it
    odd changed --undo    # deletes the snapshot, and only the snapshot

## What it reads

| Part | macOS | Linux | Windows |
| :-- | :-- | :-- | :-- |
| Applications | `/Applications`, `~/Applications` | The `.desktop` files of the system, the user, Flatpak and Snap, and the folders of `/opt` | The folders of `Program Files`, `Program Files (x86)` and `%LOCALAPPDATA%\Programs` |
| Startup items | The launch agents of the system and the user | The autostart files and the user units of systemd | The `Run` and `RunOnce` keys, and the two Startup folders |
| Services | `/Library/LaunchDaemons` | The service units of systemd, with their state | The services of the registry, with their start type |
| PATH | `/etc/paths`, `/etc/paths.d` and the shell profiles | `/etc/environment`, `/etc/profile.d` and the shell profiles | The `Path` of the user and of the system |

## Rules

- PATH comes from the files and the registry, not from the environment. An
  installer does not change the environment of a terminal that is open.
- The snapshot holds names, states and checksums. It holds no text of a file
  and no command line, because these can hold a secret.
- `show` prints `+` for new, `-` for gone, and `~` for changed.
- `show` always says that another program can also cause a change.
- A place that `odd` cannot read is not empty. `show` names it, and does not
  compare it.
- `show` with no snapshot exits 1. `show` keeps the snapshot.
- `start` with a snapshot asks before it replaces it.
- `--undo` never removes what the installer added.

## Approaches

| Approach | For | Against |
| :-- | :-- | :-- |
| **Two snapshots of named places (picked)** | Fast. No administrator. Works after any installer. | It sees only the four parts. |
| Watch the disk during the install | Sees each file | Needs an administrator and a different API on each host. |
| Read the receipts of the installer | Exact for one installer | Many installers leave none. |

## Steps

1. The registry helper reads each value of a key.
2. A module reads the places of each host.
3. A module compares two snapshots.
4. The command joins them, and undo deletes the snapshot.
