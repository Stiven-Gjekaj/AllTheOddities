//! `odd break`: make a file with one exact, named fault.
//!
//! Each format has one file here. It builds a small valid file, and each
//! recipe changes one thing in it.

use std::path::Path;

use anyhow::{Context, Result, bail};
use clap::builder::PossibleValuesParser;
use clap::{Arg, ArgAction, ArgMatches, Command};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;
use crate::state::{self, Undo};

mod crc32;
mod json;
mod png;
mod zip;

const NAME: &str = "break";

/// One recipe: a file with one fault.
pub struct Fault {
    pub format: &'static str,
    pub name: &'static str,
    /// The one thing that is wrong in the file.
    pub summary: &'static str,
    /// Gives the bytes of the file. It gives the same bytes each time.
    pub make: fn() -> Vec<u8>,
}

/// Each fault of this build. To add one: add its recipe, and one entry here.
/// The faults of one format stay together.
pub static FAULTS: &[Fault] = &[
    Fault {
        format: "zip",
        name: "bad-crc",
        summary: "The CRC-32 does not match the data. Both headers hold the same wrong value.",
        make: zip::bad_crc,
    },
    Fault {
        format: "zip",
        name: "no-end-record",
        summary: "The end-of-central-directory record is missing.",
        make: zip::no_end_record,
    },
    Fault {
        format: "zip",
        name: "bad-offset",
        summary: "The central directory points to the wrong place for the file header.",
        make: zip::bad_offset,
    },
    Fault {
        format: "png",
        name: "bad-crc",
        summary: "The CRC of the IDAT chunk is wrong.",
        make: png::bad_crc,
    },
    Fault {
        format: "png",
        name: "no-iend",
        summary: "The IEND chunk is missing.",
        make: png::no_iend,
    },
    Fault {
        format: "png",
        name: "short-data",
        summary: "The image data has too few rows. Each checksum is correct.",
        make: png::short_data,
    },
    Fault {
        format: "json",
        name: "trailing-comma",
        summary: "A comma comes before the last }.",
        make: json::trailing_comma,
    },
    Fault {
        format: "json",
        name: "no-close",
        summary: "The last } is missing.",
        make: json::no_close,
    },
    Fault {
        format: "json",
        name: "bad-utf8",
        summary: "A string holds one byte that is not UTF-8.",
        make: json::bad_utf8,
    },
];

/// The formats of the table, each one time.
fn formats() -> Vec<&'static str> {
    let mut list: Vec<&str> = FAULTS.iter().map(|f| f.format).collect();
    list.dedup();
    list
}

/// `odd break`.
pub struct Break;

impl Oddity for Break {
    fn name(&self) -> &'static str {
        NAME
    }
    fn summary(&self) -> &'static str {
        "Make a file with one exact, named fault, to test a program that reads files."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::MacOs, Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd.arg(
            Arg::new("format")
                .value_parser(PossibleValuesParser::new(formats()))
                .required_unless_present_any(["list", "undo"])
                .help("The format of the file"),
        )
        .arg(
            Arg::new("fault")
                .long("fault")
                .required_unless_present_any(["list", "undo"])
                .help("The name of the fault. --list shows each one"),
        )
        .arg(
            Arg::new("output")
                .short('o')
                .long("output")
                .value_name("file")
                .required_unless_present_any(["list", "undo"])
                .help("The file to make. A file that exists stays"),
        )
        .arg(
            Arg::new("list")
                .long("list")
                .action(ArgAction::SetTrue)
                .help("List each fault, and make nothing"),
        )
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        let text = |id: &str| m.get_one::<String>(id).map(String::as_str);
        let format = text("format");
        if m.get_flag("list") {
            list(ctx, format);
            return Ok(Exit::Done);
        }
        let format = format.unwrap_or_default();
        let name = text("fault").unwrap_or_default();
        let Some(fault) = FAULTS.iter().find(|f| f.format == format && f.name == name) else {
            ctx.say(&format!("odd break has no fault {name} for {format}."));
            list(ctx, Some(format));
            return Ok(Exit::Usage);
        };
        make(ctx, fault, text("output").unwrap_or_default())?;
        Ok(Exit::Done)
    }
}

fn list(ctx: &mut Ctx<'_>, format: Option<&str>) {
    let width = FAULTS.iter().map(|f| f.name.len()).max().unwrap_or(0);
    ctx.say(&format!(
        "{:6}  {:width$}  WHAT IS WRONG",
        "FORMAT", "FAULT"
    ));
    for f in FAULTS
        .iter()
        .filter(|f| format.is_none_or(|x| x == f.format))
    {
        ctx.say(&format!("{:6}  {:width$}  {}", f.format, f.name, f.summary));
    }
}

fn make(ctx: &mut Ctx<'_>, fault: &Fault, output: &str) -> Result<()> {
    // The record needs the full path, because undo can run in another folder.
    let path = std::path::absolute(Path::new(output))
        .with_context(|| format!("{output} is not a path"))?;
    // This also finds a link with no target, which `exists` does not.
    if std::fs::symlink_metadata(&path).is_ok() {
        bail!("{output} exists, and odd never overwrites a file. Give another name.");
    }
    if !path.parent().is_some_and(Path::is_dir) {
        bail!("the folder of {output} does not exist. Make it first.");
    }
    let bytes = (fault.make)();
    state::record(
        ctx,
        NAME,
        Undo::RestoreFile {
            path: path.clone(),
            before: None,
            after_sha256: state::sha256_hex(&bytes),
        },
    )?;
    ctx.create_file(&path, &bytes)?;
    if !ctx.dry_run {
        ctx.say(&format!("Made {output}: {}", fault.summary));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oddity::dispatch;
    use crate::testing::TestCtx;

    fn odd(t: &mut TestCtx, args: &[&str]) -> Exit {
        let argv = ["odd", "break"]
            .iter()
            .chain(args)
            .map(Into::into)
            .collect();
        dispatch(argv, &mut t.ctx(), &[&Break])
    }

    /// Runs `odd break zip --fault bad-crc -o <path>`.
    fn make_zip(t: &mut TestCtx, path: &Path, more: &[&str]) -> Exit {
        let path = path.to_string_lossy();
        let mut args = vec!["zip", "--fault", "bad-crc", "-o", &path];
        args.extend(more);
        odd(t, &args)
    }

    /// The SHA-256 of each file. A change here breaks a promise: the same
    /// format and fault give the same bytes in each release, on each host.
    const BYTES: &[(&str, &str, &str)] = &[
        (
            "zip",
            "bad-crc",
            "ffe76e27beea490dafdb613eeb2d382b4602676b4e6689d2a2a1fccae2277ddc",
        ),
        (
            "zip",
            "no-end-record",
            "4b358ef98faa4b86625d6fa8ad70acdab299186e4bb7344e95ede35e9c1c1788",
        ),
        (
            "zip",
            "bad-offset",
            "9f45c99f2ff62bae4f814eaf4f26e0f7dd3bac538c8871cb83fdd3f06a0ef56d",
        ),
        (
            "png",
            "bad-crc",
            "7315efcc2a8ef77d68607505a5faac63c863d7c6244e421154f002764f6eee06",
        ),
        (
            "png",
            "no-iend",
            "e2b47fccf813dcfb3cba6a308a1767e56e6d3b5084349f6f1c2d5066bd257560",
        ),
        (
            "png",
            "short-data",
            "aeefa17265a758472f05820e3685a3441a1eb516ba0a6563f7021bc0e21a3e7b",
        ),
        (
            "json",
            "trailing-comma",
            "bf011508da35ed1275cc7f310e00c2985841872f65e43edaac82b7d814526e88",
        ),
        (
            "json",
            "no-close",
            "133d8dc954ca08bb3121d33ff8b8c3f17cec858fcd7b9223b97365f0b045f1e6",
        ),
        (
            "json",
            "bad-utf8",
            "3022ef3fa156ed606aa731f38e19f646fd48775e480b03eb92c99b753633716b",
        ),
    ];

    #[test]
    fn each_fault_gives_the_same_bytes() {
        let now: Vec<(&str, &str, String)> = FAULTS
            .iter()
            .map(|f| (f.format, f.name, state::sha256_hex(&(f.make)())))
            .collect();
        let pinned: Vec<(&str, &str, String)> = BYTES
            .iter()
            .map(|(format, name, sum)| (*format, *name, (*sum).to_owned()))
            .collect();
        assert_eq!(now, pinned);
    }

    #[test]
    fn makes_the_file() {
        let mut t = TestCtx::new(Os::Linux);
        let path = t.dir.path().join("test.zip");
        assert_eq!(make_zip(&mut t, &path, &[]), Exit::Done);
        assert_eq!(std::fs::read(&path).unwrap(), zip::bad_crc());
        assert!(t.output().contains("CRC-32"), "{}", t.output());
    }

    #[test]
    fn a_file_that_exists_stays() {
        let mut t = TestCtx::new(Os::Linux);
        let path = t.dir.path().join("test.zip");
        std::fs::write(&path, "mine").unwrap();
        for more in [&[][..], &["--yes"], &["--dry-run"]] {
            assert_eq!(make_zip(&mut t, &path, more), Exit::Failed);
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
        // With no record, undo cannot delete the file of the person.
        assert!(state::steps(&t.ctx(), NAME).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_with_no_target_stays() {
        let mut t = TestCtx::new(Os::Linux);
        let path = t.dir.path().join("test.zip");
        let target = t.dir.path().join("target");
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert_eq!(make_zip(&mut t, &path, &[]), Exit::Failed);
        assert!(!target.exists());
    }

    #[test]
    fn a_missing_folder_fails() {
        let mut t = TestCtx::new(Os::Linux);
        let path = t.dir.path().join("no/test.zip");
        assert_eq!(make_zip(&mut t, &path, &[]), Exit::Failed);
        assert!(!t.dir.path().join("no").exists());
    }

    #[test]
    fn dry_run_makes_nothing() {
        let mut t = TestCtx::new(Os::Linux);
        let path = t.dir.path().join("test.zip");
        assert_eq!(make_zip(&mut t, &path, &["--dry-run"]), Exit::Done);
        assert!(!path.exists());
        assert!(t.output().contains("would write:"), "{}", t.output());
        assert!(state::steps(&t.ctx(), NAME).unwrap().is_empty());
    }

    #[test]
    fn undo_deletes_the_file() {
        let mut t = TestCtx::new(Os::Linux);
        let path = t.dir.path().join("test.zip");
        make_zip(&mut t, &path, &[]);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert!(!path.exists());
    }

    #[test]
    fn undo_keeps_a_file_that_changed() {
        let mut t = TestCtx::new(Os::Linux);
        let path = t.dir.path().join("test.zip");
        make_zip(&mut t, &path, &[]);
        std::fs::write(&path, "mine").unwrap();
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Failed);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
    }

    #[test]
    fn list_shows_each_fault() {
        let mut t = TestCtx::new(Os::Linux);
        assert_eq!(odd(&mut t, &["--list"]), Exit::Done);
        for f in FAULTS {
            assert!(t.output().contains(f.summary), "{}", t.output());
        }
    }

    #[test]
    fn list_of_a_format_shows_only_its_faults() {
        let mut t = TestCtx::new(Os::Linux);
        assert_eq!(odd(&mut t, &["zip", "--list"]), Exit::Done);
        for f in FAULTS {
            assert_eq!(
                t.output().contains(f.summary),
                f.format == "zip",
                "{}",
                t.output()
            );
        }
    }

    #[test]
    fn wrong_usage_exits_2() {
        for args in [
            &[][..],
            &["zip"],
            &["zip", "--fault", "bad-crc"],
            &["zip", "-o", "never-made"],
            &["tar", "--fault", "bad-crc", "-o", "never-made"],
            &["zip", "--fault", "nope", "-o", "never-made"],
        ] {
            let mut t = TestCtx::new(Os::Linux);
            assert_eq!(odd(&mut t, args), Exit::Usage, "{args:?}");
        }
        assert!(!Path::new("never-made").exists());
    }

    #[test]
    fn each_name_comes_one_time() {
        let mut seen = std::collections::HashSet::new();
        for f in FAULTS {
            assert!(seen.insert((f.format, f.name)), "{} {}", f.format, f.name);
        }
        let mut sorted = formats();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            formats().len(),
            "keep the faults of one format together"
        );
    }
}
