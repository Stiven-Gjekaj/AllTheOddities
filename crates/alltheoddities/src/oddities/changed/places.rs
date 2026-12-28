//! The places that `odd changed` reads on each host.
//!
//! Each reader gives names, states and checksums. It gives no text of a file
//! and no command line, because these can hold a secret.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ctx::Ctx;
use crate::host::Os;
use crate::state::sha256_hex;

/// The start of a value that is a checksum, and not a word for a person.
pub const SUM: &str = "sha256:";
/// The value of a file that `odd` has no right to read.
pub const UNREADABLE: &str = "unreadable";

/// The four parts that `odd changed` covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Part {
    Applications,
    Startup,
    Services,
    Path,
}

impl Part {
    pub const ALL: [Part; 4] = [
        Part::Applications,
        Part::Startup,
        Part::Services,
        Part::Path,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Part::Applications => "Applications",
            Part::Startup => "Startup items",
            Part::Services => "Services",
            Part::Path => "PATH, and the files that set it",
        }
    }
}

/// The name of each item, and its state or its checksum.
pub type Items = BTreeMap<String, String>;

/// One place of the host. A place that `odd` cannot read holds the reason,
/// because it is not the same as an empty place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub part: Part,
    pub name: String,
    pub items: Result<Items, String>,
}

/// What to take from a folder. Each one also looks one folder deeper.
#[derive(Clone, Copy)]
enum Take {
    /// The `.app` bundles, and the folders that hold them.
    Apps,
    Folders,
    /// The files with one of these extensions.
    Files(&'static [&'static str]),
}

/// Reads each place of the host.
pub fn read(ctx: &Ctx<'_>) -> Vec<Place> {
    let mut list = match ctx.host.os {
        Os::MacOs => macos(ctx),
        Os::Linux => linux(ctx),
        Os::Windows => return windows(ctx),
    };
    list.extend(shell_files(ctx));
    list
}

fn macos(ctx: &Ctx<'_>) -> Vec<Place> {
    const PLIST: Take = Take::Files(&["plist"]);
    vec![
        system(ctx, Part::Applications, "/Applications", Take::Apps),
        home(ctx, Part::Applications, "Applications", Take::Apps),
        system(ctx, Part::Startup, "/Library/LaunchAgents", PLIST),
        home(ctx, Part::Startup, "Library/LaunchAgents", PLIST),
        system(ctx, Part::Services, "/Library/LaunchDaemons", PLIST),
        place(Part::Path, "/etc/paths", path_lines(ctx)),
    ]
}

fn linux(ctx: &Ctx<'_>) -> Vec<Place> {
    use Part::{Applications, Startup};
    const DESKTOP: Take = Take::Files(&["desktop"]);
    const UNIT: Take = Take::Files(&["service", "timer"]);
    vec![
        system(ctx, Applications, "/usr/share/applications", DESKTOP),
        system(ctx, Applications, "/usr/local/share/applications", DESKTOP),
        system(
            ctx,
            Applications,
            "/var/lib/flatpak/exports/share/applications",
            DESKTOP,
        ),
        system(
            ctx,
            Applications,
            "/var/lib/snapd/desktop/applications",
            DESKTOP,
        ),
        system(ctx, Applications, "/opt", Take::Folders),
        home(ctx, Applications, ".local/share/applications", DESKTOP),
        home(
            ctx,
            Applications,
            ".local/share/flatpak/exports/share/applications",
            DESKTOP,
        ),
        system(ctx, Startup, "/etc/xdg/autostart", DESKTOP),
        home(ctx, Startup, ".config/autostart", DESKTOP),
        // The links in the .wants folders say which units start.
        system(ctx, Startup, "/etc/systemd/user", UNIT),
        home(ctx, Startup, ".config/systemd/user", UNIT),
        place(Part::Services, "systemd", systemd(ctx)),
        system(ctx, Part::Path, "/etc/profile.d", Take::Files(&["sh"])),
    ]
}

/// The files that set PATH for a shell on macOS and Linux. An installer
/// changes these, and not the PATH of a terminal that is open.
fn shell_files(ctx: &Ctx<'_>) -> Vec<Place> {
    const SYSTEM: [&str; 8] = [
        "/etc/environment",
        "/etc/profile",
        "/etc/bash.bashrc",
        "/etc/zprofile",
        "/etc/zshenv",
        "/etc/zshrc",
        "/etc/zsh/zprofile",
        "/etc/zsh/zshenv",
    ];
    const HOME: [&str; 8] = [
        ".profile",
        ".bash_profile",
        ".bash_login",
        ".bashrc",
        ".zprofile",
        ".zshenv",
        ".zshrc",
        ".config/fish/config.fish",
    ];
    let system_files = SYSTEM.map(|p| (p.to_owned(), ctx.sys_path(p)));
    let home_files = HOME.map(|p| (format!("~/{p}"), ctx.home.join(p)));
    let files = system_files
        .into_iter()
        .chain(home_files)
        .filter(|(_, path)| path.exists())
        .map(|(name, path)| (name, checksum(&path)))
        .collect();
    vec![
        place(Part::Path, "shell files", Ok(files)),
        home(
            ctx,
            Part::Path,
            ".config/fish/conf.d",
            Take::Files(&["fish"]),
        ),
        place(Part::Path, "fish_user_paths", fish_paths(ctx)),
    ]
}

fn windows(ctx: &Ctx<'_>) -> Vec<Place> {
    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion";
    const RUN_32: &str = r"HKLM\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
    const STARTUP: &str = r"Microsoft\Windows\Start Menu\Programs\Startup";
    const SYSTEM_ENV: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment";

    let mut list = Vec::new();
    // A test gives these folders in the environment, so it never reads the
    // folders of the computer that runs it.
    let mut folder = |part, var: &str, below: &str, take| {
        if let Some(root) = env(ctx, var) {
            let mut path = PathBuf::from(root);
            path.extend(below.split('\\').filter(|s| !s.is_empty()));
            let name = path.to_string_lossy().into_owned();
            list.push(place(part, &name, scan(&path, take)));
        }
    };
    folder(Part::Applications, "ProgramFiles", "", Take::Folders);
    folder(Part::Applications, "ProgramFiles(x86)", "", Take::Folders);
    folder(
        Part::Applications,
        "LOCALAPPDATA",
        "Programs",
        Take::Folders,
    );
    folder(Part::Startup, "APPDATA", STARTUP, Take::Files(&[]));
    folder(Part::Startup, "ProgramData", STARTUP, Take::Files(&[]));

    for key in [
        format!(r"HKCU\{RUN}\Run"),
        format!(r"HKCU\{RUN}\RunOnce"),
        format!(r"HKLM\{RUN}\Run"),
        format!(r"HKLM\{RUN}\RunOnce"),
        RUN_32.to_owned(),
    ] {
        let items = crate::winreg::values(ctx, &key)
            .map(|values| {
                values
                    .into_iter()
                    .map(|(name, _, data)| (name, sum(data.as_bytes())))
                    .collect()
            })
            .map_err(|e| format!("{e:#}"));
        list.push(place(Part::Startup, &key, items));
    }
    list.push(place(
        Part::Services,
        "services of Windows",
        windows_services(ctx),
    ));
    for (name, key) in [
        ("Path of the user", r"HKCU\Environment"),
        ("Path of the system", SYSTEM_ENV),
    ] {
        let items = crate::winreg::read(ctx, key, "Path")
            .map(|value| entries(value.map_or(String::new(), |(_, data)| data).split(';')))
            .map_err(|e| format!("{e:#}"));
        list.push(place(Part::Path, name, items));
    }
    list
}

fn place(part: Part, name: &str, items: Result<Items, String>) -> Place {
    Place {
        part,
        name: name.to_owned(),
        items,
    }
}

fn system(ctx: &Ctx<'_>, part: Part, path: &str, take: Take) -> Place {
    place(part, path, scan(&ctx.sys_path(path), take))
}

fn home(ctx: &Ctx<'_>, part: Part, path: &str, take: Take) -> Place {
    place(part, &format!("~/{path}"), scan(&ctx.home.join(path), take))
}

/// A variable of Windows, where the letter case of a name does not count.
fn env<'a>(ctx: &'a Ctx<'_>, name: &str) -> Option<&'a str> {
    ctx.env
        .iter()
        .find(|(k, v)| k.eq_ignore_ascii_case(name) && !v.is_empty())
        .map(|(_, v)| v.as_str())
}

/// Items with a name and no state.
fn entries<'a>(names: impl Iterator<Item = &'a str>) -> Items {
    names
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(|n| (n.to_owned(), String::new()))
        .collect()
}

fn sum(bytes: &[u8]) -> String {
    format!("{SUM}{}", sha256_hex(bytes))
}

/// The checksum of a file. Empty when there is no file, such as for a link
/// with no target.
fn checksum(path: &Path) -> String {
    // A device or a pipe can block a read, so odd reads only a file.
    if !path.is_file() {
        return String::new();
    }
    match std::fs::read(path) {
        Ok(bytes) => sum(&bytes),
        Err(_) => UNREADABLE.to_owned(),
    }
}

/// The names in a folder, in order. A folder that does not exist is empty.
fn names(dir: &Path) -> std::io::Result<Vec<String>> {
    match std::fs::read_dir(dir) {
        Ok(rd) => Ok(rd
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with('.') && !n.eq_ignore_ascii_case("desktop.ini"))
            .collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Reads a folder, and each folder in it one level deep.
fn scan(dir: &Path, take: Take) -> Result<Items, String> {
    let mut items = Items::new();
    for name in names(dir).map_err(|e| e.to_string())? {
        let path = dir.join(&name);
        let bundle = matches!(take, Take::Apps) && name.ends_with(".app");
        if let Some(value) = value_of(&path, &name, take) {
            items.insert(name.clone(), value);
        }
        if !path.is_dir() || bundle {
            continue;
        }
        if matches!(take, Take::Apps) {
            items.insert(name.clone(), String::new());
        }
        for child in names(&path).unwrap_or_default() {
            if let Some(value) = value_of(&path.join(&child), &child, take) {
                items.insert(format!("{name}/{child}"), value);
            }
        }
    }
    Ok(items)
}

/// The value of an item, or none when `take` does not want it.
fn value_of(path: &Path, name: &str, take: Take) -> Option<String> {
    match take {
        // An update of an app changes this file. The date of the folder can
        // change with no update.
        Take::Apps => name
            .ends_with(".app")
            .then(|| checksum(&path.join("Contents").join("Info.plist"))),
        Take::Folders => path.is_dir().then(String::new),
        Take::Files(kinds) => {
            let kind = Path::new(name).extension().unwrap_or_default();
            let wanted = kinds.is_empty() || kinds.iter().any(|k| kind == *k);
            (wanted && !path.is_dir()).then(|| checksum(path))
        }
    }
}

/// The lines of `/etc/paths`, and of each file in `/etc/paths.d`.
fn path_lines(ctx: &Ctx<'_>) -> Result<Items, String> {
    let dir = ctx.sys_path("/etc/paths.d");
    let mut files = vec![ctx.sys_path("/etc/paths")];
    files.extend(
        names(&dir)
            .map_err(|e| e.to_string())?
            .iter()
            .map(|n| dir.join(n)),
    );
    let mut items = Items::new();
    for file in files.iter().filter(|f| f.is_file()) {
        let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
        items.extend(entries(text.lines()));
    }
    Ok(items)
}

/// The directories that `fish_add_path -U` added.
fn fish_paths(ctx: &Ctx<'_>) -> Result<Items, String> {
    let file = ctx.home.join(".config/fish/fish_variables");
    if !file.exists() {
        return Ok(Items::new());
    }
    let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
    let value = text
        .lines()
        .filter(|l| l.starts_with("SETUVAR "))
        .find_map(|l| l.split_once(" fish_user_paths:"))
        .map_or("", |(_, value)| value);
    // fish writes the separator of a list as these four characters.
    Ok(entries(value.split(r"\x1e")))
}

/// The service units of systemd, with their state, such as `enabled`.
fn systemd(ctx: &Ctx<'_>) -> Result<Items, String> {
    let args = [
        "list-unit-files",
        "--type=service",
        "--no-legend",
        "--no-pager",
    ];
    let out = ctx
        .query("systemctl", &args)
        .map_err(|e| format!("{e:#}"))?;
    if !out.success() {
        return Err(out.reason());
    }
    Ok(out
        .stdout
        .lines()
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            Some((words.next()?.to_owned(), words.next()?.to_owned()))
        })
        .collect())
}

/// Reads the registry and not `sc`, because the words of `sc` change with
/// the language. `0x30` takes a service and not a driver. `0x80` is the copy
/// of a service for one login, and its name changes at each login.
const WINDOWS_SERVICES: &str = r"Get-ItemProperty -Path 'HKLM:\SYSTEM\CurrentControlSet\Services\*' -Name Type,Start -ErrorAction SilentlyContinue | Where-Object { ($_.Type -band 0x30) -and -not ($_.Type -band 0x80) } | ForEach-Object { $_.PSChildName + '|' + $_.Start }; exit 0";

/// The services of Windows, with their start type.
fn windows_services(ctx: &Ctx<'_>) -> Result<Items, String> {
    let out = ctx
        .query("powershell", &["-NoProfile", "-Command", WINDOWS_SERVICES])
        .map_err(|e| format!("{e:#}"))?;
    let items: Items = out
        .stdout
        .lines()
        .filter_map(|l| {
            let (name, start) = l.trim().rsplit_once('|')?;
            let start = match start {
                "2" => "automatic",
                "3" => "manual",
                "4" => "disabled",
                other => other,
            };
            Some((name.to_owned(), start.to_owned()))
        })
        .collect();
    // Each Windows has services, so an empty list is a failed read.
    if items.is_empty() {
        return Err(format!("PowerShell gave no service. {}", out.stderr.trim()));
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::Output;
    use crate::testing::TestCtx;

    fn write(path: PathBuf, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// The items of the place `name`.
    fn items(list: &[Place], name: &str) -> Items {
        let place = list.iter().find(|p| p.name == name);
        place
            .unwrap_or_else(|| panic!("no place {name}"))
            .items
            .clone()
            .unwrap()
    }

    fn keys(list: &[Place], name: &str) -> Vec<String> {
        items(list, name).into_keys().collect()
    }

    #[test]
    fn macos_reads_each_part() {
        let mut t = TestCtx::new(Os::MacOs);
        write(
            t.sys("/Applications/A.app/Contents/Info.plist"),
            "version 1",
        );
        write(t.sys("/Applications/Tools/B.app/Contents/Info.plist"), "b");
        write(t.sys("/Applications/.DS_Store"), "x");
        write(t.home().join("Library/LaunchAgents/a.plist"), "a");
        write(t.home().join("Library/LaunchAgents/notes.txt"), "a");
        write(t.sys("/Library/LaunchDaemons/d.plist"), "d");
        write(t.sys("/etc/paths"), "/usr/bin\n/bin\n");
        write(t.sys("/etc/paths.d/tool"), "/opt/tool/bin\n");
        write(t.home().join(".zprofile"), "export PATH=x");
        let list = read(&t.ctx());
        assert_eq!(
            keys(&list, "/Applications"),
            ["A.app", "Tools", "Tools/B.app"]
        );
        assert_eq!(keys(&list, "~/Library/LaunchAgents"), ["a.plist"]);
        assert_eq!(keys(&list, "/Library/LaunchDaemons"), ["d.plist"]);
        assert_eq!(
            keys(&list, "/etc/paths"),
            ["/bin", "/opt/tool/bin", "/usr/bin"]
        );
        assert_eq!(keys(&list, "shell files"), ["~/.zprofile"]);
        assert!(keys(&list, "~/Applications").is_empty());
    }

    #[test]
    fn an_update_of_an_app_changes_its_value() {
        let mut t = TestCtx::new(Os::MacOs);
        let plist = t.sys("/Applications/A.app/Contents/Info.plist");
        write(plist.clone(), "version 1");
        let before = items(&read(&t.ctx()), "/Applications");
        write(plist, "version 2");
        assert_ne!(before, items(&read(&t.ctx()), "/Applications"));
    }

    #[test]
    fn linux_reads_each_part() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner.answer(
            "systemctl",
            &["list-unit-files"],
            Output::ok("ssh.service     enabled  enabled\ncups.service    disabled enabled\n"),
        );
        write(t.sys("/usr/share/applications/a.desktop"), "a");
        std::fs::create_dir_all(t.sys("/opt/vendor/tool/bin")).unwrap();
        write(t.home().join(".config/autostart/b.desktop"), "b");
        write(
            t.home()
                .join(".config/systemd/user/default.target.wants/c.service"),
            "c",
        );
        write(t.sys("/etc/profile.d/tool.sh"), "x");
        write(
            t.home().join(".config/fish/fish_variables"),
            "# x\nSETUVAR fish_user_paths:/a/bin\\x1e/b/bin\n",
        );
        let list = read(&t.ctx());
        assert_eq!(keys(&list, "/usr/share/applications"), ["a.desktop"]);
        assert_eq!(keys(&list, "/opt"), ["vendor", "vendor/tool"]);
        assert_eq!(keys(&list, "~/.config/autostart"), ["b.desktop"]);
        assert_eq!(
            keys(&list, "~/.config/systemd/user"),
            ["default.target.wants/c.service"]
        );
        assert_eq!(items(&list, "systemd")["cups.service"], "disabled");
        assert_eq!(keys(&list, "/etc/profile.d"), ["tool.sh"]);
        assert_eq!(keys(&list, "fish_user_paths"), ["/a/bin", "/b/bin"]);
    }

    #[test]
    fn a_failed_command_is_not_an_empty_place() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner
            .answer("systemctl", &[], Output::fail(1, "no systemd here"));
        let list = read(&t.ctx());
        let place = list.iter().find(|p| p.name == "systemd").unwrap();
        assert_eq!(place.items, Err("no systemd here".into()));
    }

    #[test]
    fn windows_reads_each_part() {
        let mut t = TestCtx::new(Os::Windows);
        let files = t.dir.path().join("pf");
        std::fs::create_dir_all(files.join("Vendor").join("Tool")).unwrap();
        // The letter case of a variable does not count.
        t.env
            .insert("PROGRAMFILES".into(), files.to_string_lossy().into_owned());
        t.runner
            .answer("reg", &["query"], Output::fail(1, "no key"));
        t.runner.answer(
            "reg",
            &[
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            ],
            Output::ok("\r\nHKEY\r\n    My App    REG_SZ    C:\\a.exe --token hunter2\r\n"),
        );
        t.runner.answer(
            "reg",
            &["query", r"HKCU\Environment", "/v", "Path"],
            Output::ok("\r\nHKEY\r\n    Path    REG_EXPAND_SZ    C:\\a;%X%\\b;\r\n"),
        );
        t.runner.answer(
            "powershell",
            &[],
            Output::ok("Spooler|2\r\nMy Service|3\r\n"),
        );
        let list = read(&t.ctx());
        assert_eq!(
            keys(&list, &files.to_string_lossy()),
            ["Vendor", "Vendor/Tool"]
        );
        let run = items(&list, r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run");
        assert_eq!(run.keys().collect::<Vec<_>>(), ["My App"]);
        assert!(!run["My App"].contains("hunter2"), "a secret stays out");
        assert_eq!(items(&list, "services of Windows")["Spooler"], "automatic");
        assert_eq!(items(&list, "services of Windows")["My Service"], "manual");
        assert_eq!(keys(&list, "Path of the user"), ["%X%\\b", "C:\\a"]);
    }
}
