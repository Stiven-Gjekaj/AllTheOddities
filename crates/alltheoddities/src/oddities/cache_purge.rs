//! `odd cache-purge`: list the caches of developer tools, and delete the
//! ones that the person selects.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use clap::{Arg, ArgAction, ArgMatches, Command};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;

/// `odd cache-purge`.
pub struct CachePurge;

impl Oddity for CachePurge {
    fn name(&self) -> &'static str {
        "cache-purge"
    }
    fn summary(&self) -> &'static str {
        "List the caches of developer tools with their size, and delete the ones that you select."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::MacOs, Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd.arg(
            Arg::new("list")
                .long("list")
                .action(ArgAction::SetTrue)
                .help("Only list the caches"),
        )
        .arg(
            Arg::new("all")
                .long("all")
                .action(ArgAction::SetTrue)
                .conflicts_with_all(["only", "list"])
                .help("Delete each cache, with no question"),
        )
        .arg(
            Arg::new("only")
                .long("only")
                .action(ArgAction::Append)
                .conflicts_with("list")
                .help("Delete this cache. Give it again for more"),
        )
    }
    fn can_undo(&self) -> bool {
        false
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        let mut caches = known(ctx);
        let only: Vec<String> = m
            .get_many::<String>("only")
            .map(|v| v.cloned().collect())
            .unwrap_or_default();
        for name in &only {
            let Some((_, path)) = caches.iter().find(|(n, _)| n == name) else {
                let names: Vec<&str> = caches.iter().map(|(n, _)| *n).collect();
                ctx.say(&format!(
                    "{name} is not a cache that odd knows on {}. The caches are: {}.",
                    ctx.host.os,
                    names.join(", ")
                ));
                return Ok(Exit::Usage);
            };
            if !path.is_dir() {
                ctx.say(&format!("{name} has no cache in {}.", path.display()));
            }
        }
        caches.retain(|(name, path)| {
            path.is_dir() && (only.is_empty() || only.iter().any(|n| n == name))
        });
        if caches.is_empty() {
            if only.is_empty() {
                ctx.say("odd found no cache of a developer tool.");
            }
            return Ok(Exit::Done);
        }
        let mut freed = 0;
        let mut failed = false;
        for (name, path) in &caches {
            if let Ok(target) = std::fs::read_link(path) {
                ctx.say(&format!(
                    "{name:9} {} is a link to {}. odd does not delete it.",
                    path.display(),
                    target.display()
                ));
                continue;
            }
            let (bytes, files) = size(path);
            let line = format!(
                "{name:9} {:>9}  {files:>7} files  {}",
                human(bytes),
                path.display()
            );
            if m.get_flag("list") {
                ctx.say(&line);
                continue;
            }
            let take = m.get_flag("all")
                || !only.is_empty()
                || ctx.ask.yes_no(&format!("Delete {line}?"), false);
            if !take {
                continue;
            }
            let shared = *name == "pnpm";
            let result = match shared {
                true => prune_pnpm(ctx, path),
                false => ctx.remove_dir(path),
            };
            let gone = match (ctx.dry_run, shared) {
                (true, true) => 0,
                (true, false) => bytes,
                _ => bytes.saturating_sub(size(path).0),
            };
            freed += gone;
            match result {
                Ok(()) if shared => ctx.done(&format!(
                    "Deleted {} of pnpm. The other packages can be in use.",
                    human(gone)
                )),
                Ok(()) => ctx.done(&format!("Deleted {name}: {}", human(gone))),
                Err(e) => {
                    failed = true;
                    ctx.say(&format!("odd did not delete all of {name}: {e:#}"));
                }
            }
        }
        if ctx.dry_run {
            ctx.say(&format!("would free {}", human(freed)));
        } else if !m.get_flag("list") {
            ctx.say(&format!(
                "Freed {}. Each tool fills its cache again when it needs it.",
                human(freed)
            ));
        }
        Ok(if failed { Exit::Failed } else { Exit::Done })
    }
}

/// Deletes the packages that nothing uses from the store of pnpm. The global
/// tools and some projects have links into the store, so it is more than a
/// cache, and only pnpm knows which packages are in use.
fn prune_pnpm(ctx: &mut Ctx<'_>, store: &Path) -> Result<()> {
    if !ctx.runner.on_path("pnpm") {
        bail!("only pnpm can tell which packages are in use, and it is not on PATH");
    }
    let store = store.to_string_lossy();
    let prune = ["store", "prune", "--store-dir", &store];
    let out = match ctx.host.os {
        // On Windows, pnpm can be a .cmd file.
        Os::Windows => ctx.change("cmd", &[&["/c", "pnpm"], &prune[..]].concat())?,
        _ => ctx.change("pnpm", &prune)?,
    };
    if !out.success() {
        bail!("pnpm store prune failed: {}", out.reason());
    }
    Ok(())
}

/// The caches of this host, by name. Not each one exists.
fn known(ctx: &Ctx<'_>) -> Vec<(&'static str, PathBuf)> {
    let h = |rel: &str| ctx.home.join(rel);
    // A tool ignores a relative path in these variables, or starts it in the
    // folder of a project.
    let moved = |name: &str, usual: PathBuf| match ctx.env.get(name).map(PathBuf::from) {
        Some(dir) if dir.is_absolute() => dir,
        _ => usual,
    };
    let npm = |usual| moved("npm_config_cache", usual).join("_cacache");
    let cargo = moved("CARGO_HOME", h(".cargo")).join("registry/cache");
    let gradle = moved("GRADLE_USER_HOME", h(".gradle")).join("caches");
    let cache = moved("XDG_CACHE_HOME", h(".cache"));
    let local = ctx
        .env
        .get("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| ctx.home.join("AppData").join("Local"));
    let l = |rel: &str| local.join(rel);
    match ctx.host.os {
        Os::MacOs => vec![
            ("npm", npm(h(".npm"))),
            ("pnpm", h("Library/pnpm/store")),
            ("yarn", h("Library/Caches/Yarn")),
            ("pip", h("Library/Caches/pip")),
            ("cargo", cargo),
            ("go", h("Library/Caches/go-build")),
            ("gradle", gradle),
            ("xcode", h("Library/Developer/Xcode/DerivedData")),
            ("homebrew", h("Library/Caches/Homebrew")),
        ],
        Os::Linux => vec![
            ("npm", npm(h(".npm"))),
            ("pnpm", h(".local/share/pnpm/store")),
            ("yarn", cache.join("yarn")),
            ("pip", cache.join("pip")),
            ("cargo", cargo),
            ("go", cache.join("go-build")),
            ("gradle", gradle),
        ],
        Os::Windows => vec![
            ("npm", npm(l("npm-cache"))),
            ("pnpm", l("pnpm/store")),
            ("yarn", l("Yarn/Cache")),
            ("pip", l("pip/Cache")),
            ("cargo", cargo),
            ("go", l("go-build")),
            ("gradle", gradle),
        ],
    }
}

/// The bytes and the number of files under a folder. A link counts as
/// nothing, and `odd` does not follow it.
pub fn size(dir: &Path) -> (u64, u64) {
    let mut total = (0, 0);
    let Ok(rd) = std::fs::read_dir(dir) else {
        return total;
    };
    for e in rd.flatten() {
        let Ok(meta) = std::fs::symlink_metadata(e.path()) else {
            continue;
        };
        if meta.is_dir() {
            let (b, f) = size(&e.path());
            total.0 += b;
            total.1 += f;
        } else if meta.is_file() {
            total.0 += meta.len();
            total.1 += 1;
        }
    }
    total
}

/// A size for a person, in steps of 1024.
pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64 / 1024.0;
    let mut unit = 0;
    while v >= 1024.0 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    format!("{v:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::oddity::dispatch;
    use crate::run::Output;
    use crate::testing::TestCtx;

    fn odd(t: &mut TestCtx, args: &[&str]) -> Exit {
        let argv = ["odd", "cache-purge"]
            .iter()
            .chain(args)
            .map(Into::into)
            .collect();
        dispatch(argv, &mut t.ctx(), &[&CachePurge])
    }

    fn fill(t: &TestCtx, rel: &str, bytes: usize) -> std::path::PathBuf {
        let dir = t.home().join(rel);
        std::fs::create_dir_all(dir.join("x")).unwrap();
        std::fs::write(dir.join("x/blob"), vec![1u8; bytes]).unwrap();
        dir
    }

    #[test]
    fn lists_only_caches_that_exist() {
        let mut t = TestCtx::new(Os::Linux);
        fill(&t, ".npm/_cacache", 10);
        fill(&t, ".cache/pip", 20);
        assert_eq!(odd(&mut t, &["--list"]), Exit::Done);
        let out = t.output();
        assert!(out.contains("npm") && out.contains("pip"), "{out}");
        assert!(!out.contains("gradle"), "{out}");
    }

    #[cfg(unix)]
    #[test]
    fn size_does_not_follow_links() {
        let t = TestCtx::new(Os::Linux);
        let dir = fill(&t, ".cache/pip", 100);
        let big = t.dir.path().join("big");
        std::fs::create_dir_all(&big).unwrap();
        std::fs::write(big.join("f"), vec![0u8; 5000]).unwrap();
        std::os::unix::fs::symlink(&big, dir.join("link")).unwrap();
        assert_eq!(size(&dir), (100, 1));
    }

    #[test]
    fn all_deletes_each_cache() {
        let mut t = TestCtx::new(Os::Linux);
        let a = fill(&t, ".npm/_cacache", 10);
        let b = fill(&t, ".gradle/caches", 10);
        assert_eq!(odd(&mut t, &["--all"]), Exit::Done);
        assert!(!a.exists() && !b.exists());
        assert!(t.output().contains("Freed"), "{}", t.output());
    }

    #[test]
    fn only_selects() {
        let mut t = TestCtx::new(Os::Linux);
        let a = fill(&t, ".npm/_cacache", 10);
        let b = fill(&t, ".gradle/caches", 10);
        odd(&mut t, &["--only", "gradle"]);
        assert!(a.exists() && !b.exists());
    }

    #[test]
    fn a_no_keeps_the_cache() {
        let mut t = TestCtx::new(Os::Linux);
        let a = fill(&t, ".npm/_cacache", 10);
        let b = fill(&t, ".cache/pip", 10);
        t.ask.push("n");
        t.ask.push("y");
        odd(&mut t, &[]);
        assert!(a.exists() && !b.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_a_cache_keeps_its_target() {
        let mut t = TestCtx::new(Os::Linux);
        let dir = fill(&t, ".cache/pip", 10);
        let keep = t.dir.path().join("keep");
        std::fs::create_dir_all(&keep).unwrap();
        std::fs::write(keep.join("f"), "x").unwrap();
        std::os::unix::fs::symlink(&keep, dir.join("link")).unwrap();
        odd(&mut t, &["--all"]);
        assert!(!dir.exists());
        assert!(keep.join("f").exists());
    }

    #[test]
    fn windows_uses_localappdata() {
        let mut t = TestCtx::new(Os::Windows);
        let local = t.dir.path().join("local");
        t.env
            .insert("LOCALAPPDATA".into(), local.to_string_lossy().into_owned());
        std::fs::create_dir_all(local.join("pip/Cache")).unwrap();
        std::fs::write(local.join("pip/Cache/f"), "x").unwrap();
        odd(&mut t, &["--list"]);
        assert!(t.output().contains("pip"), "{}", t.output());
    }

    #[test]
    fn human_sizes() {
        assert_eq!(human(512), "512 B");
        assert_eq!(human(1536), "1.5 KB");
        assert_eq!(human(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn a_dry_run_does_not_say_deleted() {
        let mut t = TestCtx::new(Os::Linux);
        fill(&t, ".npm/_cacache", 10);
        odd(&mut t, &["--all", "--dry-run"]);
        let out = t.output();
        assert!(!out.contains("Deleted") && !out.contains("Freed"), "{out}");
        assert!(out.contains("would free 10 B"), "{out}");
    }

    #[test]
    fn options_that_disagree_delete_nothing() {
        let mut t = TestCtx::new(Os::Linux);
        let a = fill(&t, ".npm/_cacache", 10);
        for args in [
            ["--all", "--only", "npm"].as_slice(),
            &["--all", "--list"],
            &["--list", "--only", "npm"],
        ] {
            assert_eq!(odd(&mut t, args), Exit::Usage, "{args:?}");
        }
        assert!(a.exists());
    }

    #[test]
    fn a_name_that_is_not_known_exits_2() {
        let mut t = TestCtx::new(Os::Linux);
        let a = fill(&t, ".npm/_cacache", 10);
        let args = ["--only", "npm", "--only", "nmp"];
        assert_eq!(odd(&mut t, &args), Exit::Usage);
        assert!(a.exists());
        assert!(t.output().contains("npm, pnpm"), "{}", t.output());
    }

    #[test]
    fn a_known_name_with_no_cache_is_no_error() {
        let mut t = TestCtx::new(Os::Linux);
        assert_eq!(odd(&mut t, &["--only", "pip"]), Exit::Done);
        assert!(t.output().contains("pip has no cache"), "{}", t.output());
        assert!(!t.output().contains("Freed"), "{}", t.output());
    }

    #[cfg(unix)]
    #[test]
    fn a_cache_that_fails_does_not_stop_the_others() {
        use std::os::unix::fs::PermissionsExt;
        let mut t = TestCtx::new(Os::Linux);
        let npm = fill(&t, ".npm/_cacache", 10);
        let pip = fill(&t, ".cache/pip", 20);
        let mode = |m| {
            let m = std::fs::Permissions::from_mode(m);
            std::fs::set_permissions(npm.join("x"), m).unwrap();
        };
        mode(0o555);
        // Root can delete the file, so root cannot run this test.
        if std::fs::write(npm.join("x/probe"), "").is_ok() {
            return;
        }
        let exit = odd(&mut t, &["--all"]);
        mode(0o755);
        assert_eq!(exit, Exit::Failed);
        assert!(!pip.exists() && npm.join("x/blob").exists());
        let out = t.output();
        assert!(out.contains("not delete all of npm"), "{out}");
        assert!(out.contains("Freed 20 B"), "{out}");
    }

    #[test]
    fn pnpm_deletes_only_what_nothing_uses() {
        let mut t = TestCtx::new(Os::Linux);
        let store = fill(&t, ".local/share/pnpm/store", 10);
        std::fs::write(store.join("old"), [1; 30]).unwrap();
        t.runner.with_path(&["pnpm"]);
        t.runner.answer("pnpm", &["store", "prune"], Output::ok(""));
        let old = store.join("old");
        t.runner
            .effect("pnpm", move |_| std::fs::remove_file(&old).unwrap());
        assert_eq!(odd(&mut t, &["--all", "--dry-run"]), Exit::Done);
        assert!(t.output().contains("would run: pnpm store prune"));
        assert!(t.runner.calls().is_empty());
        assert_eq!(odd(&mut t, &["--all"]), Exit::Done);
        assert!(store.join("x/blob").exists());
        assert!(t.output().contains("Freed 30 B"), "{}", t.output());
        let dir = store.to_string_lossy().into_owned();
        assert_eq!(t.runner.calls()[0][3..], ["--store-dir".into(), dir]);
    }

    #[test]
    fn with_no_pnpm_its_store_stays() {
        let mut t = TestCtx::new(Os::Linux);
        let store = fill(&t, ".local/share/pnpm/store", 10);
        let pip = fill(&t, ".cache/pip", 20);
        assert_eq!(odd(&mut t, &["--all"]), Exit::Failed);
        assert!(store.join("x/blob").exists() && !pip.exists());
        assert!(t.output().contains("not on PATH"), "{}", t.output());
    }

    #[cfg(unix)]
    #[test]
    fn a_cache_that_is_a_link_stays() {
        let mut t = TestCtx::new(Os::Linux);
        let big = fill(&t, "big", 5000);
        let link = t.home().join(".cache/pip");
        std::fs::create_dir_all(t.home().join(".cache")).unwrap();
        std::os::unix::fs::symlink(&big, &link).unwrap();
        assert_eq!(odd(&mut t, &["--all"]), Exit::Done);
        assert!(link.is_dir() && big.join("x/blob").exists());
        let out = t.output();
        assert!(out.contains("is a link to"), "{out}");
        assert!(out.contains("Freed 0 B"), "{out}");
    }

    #[test]
    fn a_variable_moves_a_cache() {
        let mut t = TestCtx::new(Os::Linux);
        let usual = fill(&t, ".cache/pip", 10);
        for (name, dir) in [
            ("XDG_CACHE_HOME", "c"),
            ("CARGO_HOME", "r"),
            ("GRADLE_USER_HOME", "g"),
            ("npm_config_cache", "n"),
        ] {
            let dir = t.home().join(dir).to_string_lossy().into_owned();
            t.env.insert(name.into(), dir);
        }
        let moved = [
            fill(&t, "c/pip", 1),
            fill(&t, "r/registry/cache", 1),
            fill(&t, "g/caches", 1),
            fill(&t, "n/_cacache", 1),
        ];
        assert_eq!(odd(&mut t, &["--all"]), Exit::Done);
        assert!(moved.iter().all(|dir| !dir.exists()), "{}", t.output());
        assert!(usual.exists());

        // A relative path is not a place that odd knows.
        t.env.insert("XDG_CACHE_HOME".into(), "c".into());
        assert_eq!(odd(&mut t, &["--only", "pip"]), Exit::Done);
        assert!(!usual.exists());
    }
}
