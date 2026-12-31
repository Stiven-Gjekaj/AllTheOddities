<div align="center">
  <a href="README.md"><b>AllTheOddities</b></a>
</div>

# Contributing to AllTheOddities

Read the [rules of the ZeroWarnings organization](https://github.com/ZeroWarnings/.github/blob/main/CONTRIBUTING.md) first.
They apply to this repository too.

Thanks for your interest in AllTheOddities.
AllTheOddities is one command, `odd`, that holds the small fixes that helped
once, on Windows, on macOS, and on Linux.
Contributions of all kinds are welcome: bug reports, reports from a real
computer, documentation fixes, a new fault, a new oddity, and arguments
against a decision that is already made.

The toolchain is Rust, and it needs nothing else.

    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test --workspace

Those three are the gate, and they run on Windows, on macOS and on Linux.
The [README](README.md) says what each oddity does.

## Ways to contribute

- Report an oddity that does the wrong thing on your computer. Name the host.
- Run an oddity on a real computer, and say what it did. Each one is
  experimental until such a run.
- Add a fault to `odd break`. This is the smallest change to start with.
- Propose a new oddity.
- Improve the documentation.

Before you start significant work, open an issue to agree on the approach.
This costs you one message and can save you a rewritten pull request.

## What makes an oddity belong here

An oddity belongs in AllTheOddities when all of these are true:

- It is a niche job that helped once, and that you otherwise search for again.
- It reads the host, and does the correct steps for that host.
- It is safe to run again. It skips a step that is done already.
- It can undo its change, or it says before the change that it cannot.

A general tool that many people need many times belongs in
[AllTheTools](https://github.com/ZeroWarnings/AllTheTools).

## The rule that comes before all the others

**A test never touches the real system.**

`odd` changes PATH, services, the registry and the config of SSH.
A test that reaches the real host can lock a person out of their computer.

An oddity reaches the host only through `Ctx`, in
[`ctx.rs`](crates/alltheoddities/src/ctx.rs).
A test gives it the fakes of
[`testing.rs`](crates/alltheoddities/src/testing.rs):

| To do this | An oddity calls | A test uses |
| :-- | :-- | :-- |
| Run a command that only reads | `ctx.query` | `t.runner.answer` |
| Run a command that changes the host | `ctx.change` | `t.runner.answer`, then `t.runner.calls()` |
| Run a command that makes files, such as `tar` | `ctx.change` | `t.runner.effect`, and `t.runner.answer` |
| Find a file of the person | `ctx.home` | `t.home()`, a temporary folder |
| Find a file of the system | `ctx.sys_path` | `t.sys`, a temporary folder |
| Write or delete a file | `ctx.write_file`, `ctx.create_file`, `ctx.remove_file` | The real file in the temporary folder |
| Write a file, or make a folder, for the person only | `ctx.write_private`, `ctx.make_private_dir` | The mode of the real file |
| Read a file before a change | `state::read_text` | The real file in the temporary folder |
| Say that a change is made | `ctx.done`, which prints nothing in a dry run | `t.output()` |
| Ask a question | `ctx.ask` | `t.ask.push` |
| Read the network | `ctx.http` | `t.http.page` |

A command that a test did not prepare fails the test.
`ctx.change` and the calls that write also make `--dry-run` work, so do not use
`std::process` or `std::fs::write` in an oddity.

A pull request that adds a test which reaches the real system is refused.
This holds even when the test passes on your machine.

## How to add a fault to `odd break`

A fault is one recipe: a function that takes the valid file of its format and
changes one thing.
This example adds the fault `single-quotes` to JSON.

**1. Write the recipe** in
[`break_file/json.rs`](crates/alltheoddities/src/oddities/break_file/json.rs):

```rust
/// The name of the last field is in single quotes.
pub fn single_quotes() -> Vec<u8> {
    VALID.replace("\"count\"", "'count'").into_bytes()
}
```

Use no clock time and no random data.

**2. Write its test** in the `tests` module of the same file.
Prove two things: a reader refuses the file, and the file has no second fault.

```rust
    #[test]
    fn single_quotes_has_only_the_wrong_quotes() {
        let b = single_quotes();
        assert!(error(&b).unwrap().contains("key must be a string"));
        let text = String::from_utf8(b).unwrap();
        assert_eq!(text.replace('\'', "\""), VALID);
    }
```

`zip.rs` and `png.rs` have a `problems` function that lists each problem of a
file. There, the test asks for one problem and no other.

**3. Add one entry** to `FAULTS` in
[`break_file/mod.rs`](crates/alltheoddities/src/oddities/break_file/mod.rs),
after the last fault of the same format:

```rust
    Fault {
        format: "json",
        name: "single-quotes",
        summary: "The name of a field is in single quotes.",
        make: json::single_quotes,
    },
```

**4. Pin the bytes.** Run `cargo test each_fault_gives_the_same_bytes`.
It fails, and prints the SHA-256 of the new file.
Add that value to `BYTES`, in the tests of the same file:

```rust
        (
            "json",
            "single-quotes",
            "803223928d87df297836aae2513ac5aaa417219ddb2536685b04233eb6cdf50e",
        ),
```

**5. Look at the file** with a program that is not `odd`:

    cargo run -- break json --fault single-quotes -o test.json
    python3 -m json.tool test.json

**6. Add a row** to the table of `odd break` in
[docs/oddities.md](docs/oddities.md), in a commit of its own.

A new format is a new file next to `json.rs`, with a valid file, a test that
the valid file has no problem, and a `mod` line in `mod.rs`.

## How to add an oddity

An oddity is one file and two lines.
This example adds `odd hushlogin`, which makes the file `~/.hushlogin`.
With that file, a new terminal on macOS or Linux does not print the line
"Last login".

**1. Write the file** `crates/alltheoddities/src/oddities/hushlogin.rs`.
This is all of it:

```rust
//! `odd hushlogin`: stop the "Last login" line of a new terminal.

use anyhow::Result;
use clap::ArgMatches;

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;
use crate::state::{self, Undo};

const NAME: &str = "hushlogin";

/// `odd hushlogin`.
pub struct Hushlogin;

impl Oddity for Hushlogin {
    fn name(&self) -> &'static str {
        NAME
    }
    fn summary(&self) -> &'static str {
        "Stop the \"Last login\" line of a new terminal."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::MacOs, Os::Linux]
    }
    fn run(&self, _m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        let path = ctx.home.join(".hushlogin");
        if path.exists() {
            ctx.say("~/.hushlogin exists already. odd changes nothing.");
            return Ok(Exit::Done);
        }
        // The record comes before the change, so undo works after a crash.
        state::record(
            ctx,
            NAME,
            Undo::RestoreFile {
                path: path.clone(),
                before: None,
                after_sha256: state::sha256_hex(b""),
            },
        )?;
        ctx.write_file(&path, "")?;
        if !ctx.dry_run {
            ctx.say("A new terminal does not print the last login.");
        }
        Ok(Exit::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oddity::dispatch;
    use crate::testing::TestCtx;

    fn odd(t: &mut TestCtx, args: &[&str]) -> Exit {
        let argv = ["odd", NAME].iter().chain(args).map(Into::into).collect();
        dispatch(argv, &mut t.ctx(), &[&Hushlogin])
    }

    #[test]
    fn makes_the_file_and_undo_deletes_it() {
        let mut t = TestCtx::new(Os::MacOs);
        let path = t.home().join(".hushlogin");
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        assert!(path.exists());
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert!(!path.exists());
    }

    #[test]
    fn a_file_of_the_person_stays_after_undo() {
        let mut t = TestCtx::new(Os::Linux);
        let path = t.home().join(".hushlogin");
        std::fs::create_dir_all(t.home()).unwrap();
        std::fs::write(&path, "").unwrap();
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert!(path.exists());
    }

    #[test]
    fn dry_run_makes_nothing() {
        let mut t = TestCtx::new(Os::Linux);
        assert_eq!(odd(&mut t, &["--dry-run"]), Exit::Done);
        assert!(!t.home().join(".hushlogin").exists());
        assert!(t.output().contains("would write:"), "{}", t.output());
    }

    #[test]
    fn windows_exits_2() {
        let mut t = TestCtx::new(Os::Windows);
        assert_eq!(odd(&mut t, &[]), Exit::Usage);
    }
}
```

**2. Add the module** to
[`oddities/mod.rs`](crates/alltheoddities/src/oddities/mod.rs), in the order of
the alphabet:

```rust
pub mod hushlogin;
```

**3. Add the oddity** at the end of `ODDITIES` in
[`oddity.rs`](crates/alltheoddities/src/oddity.rs):

```rust
    &crate::oddities::hushlogin::Hushlogin,
```

`odd list`, `--help`, `--yes`, `--dry-run` and `--undo` now know it.

**4. Try it** on your computer. Start with the dry run:

    cargo run -- hushlogin --dry-run
    cargo run -- hushlogin
    cargo run -- hushlogin --undo

**5. Write the documentation** in a commit of its own: a row in the
[README](README.md), what it changes and what undo does in
[docs/oddities.md](docs/oddities.md), what it cannot do in
[docs/limits.md](docs/limits.md), and an entry under "Unreleased" in
[CHANGELOG.md](CHANGELOG.md).

### The parts that this example does not need

- **Options:** write `args`. [`share.rs`](crates/alltheoddities/src/oddities/share.rs)
  is a short example.
- **An administrator:** write `needs_admin`. `odd` checks it before `run`, and
  exits 3 with no change.
- **An administrator for some answers only:** set `ctx.system_change` in `run`
  before the first change. Undo then asks for an administrator too.
- **A command of the host to undo:** call `state::change_value` when a command
  reads the value, or `winreg::set` for the registry. Undo then keeps a value
  that the person set later. Else, record `Undo::Run`. For other steps, record
  `Undo::Call` and write `undo_call`.
- **An oddity that has nothing to undo:** give `false` from `can_undo`.

### The exit codes

| Code | Give this | When |
| :-- | :-- | :-- |
| 0 | `Ok(Exit::Done)` | The oddity did its work, or the work was done already. |
| 1 | An error, with `bail!` | A step failed. Say which step, and what to do. |
| 2 | `Ok(Exit::Usage)` | The usage is not correct. |
| 3 | `needs_admin` gives it | The oddity needs an administrator. |

## Coding style

- Match the surrounding code. Small, focused functions and clear names beat
  cleverness.
- An oddity does not reach into another oddity. Shared code goes into a module
  at the top of the crate.
- Never put a secret on a command line, in a state file, or in the output.
- Ask a command of the host for machine output. The text for a person changes
  with the language of the host.
- Add dependencies sparingly, and say in the pull request why the standard
  library or an existing dependency does not do the job.
- Pin each dependency to an exact version. A new version is a commit of its
  own.

## Commit messages and pull requests

[`AGENTS.md`](AGENTS.md) is the full set of rules. These four cause the most
rework.

- **One change per commit, and a feature is many commits.** A commit that says
  "add the full oddity" is wrong even when the code is right. Split it into the
  steps that a reviewer can read and revert one at a time.
- **Code and its tests go in one commit. Documentation goes in its own.**
- **All text uses Simplified Technical English.** Short sentences, active voice,
  present tense. No em-dashes and no emoji, in source, comments, documentation,
  commit messages, or pull requests.
- **Write the subject in the present tense, with no version number.** A commit
  changes no version.

In the pull request, describe what changed and why, and say how you tested it.
Name the host you tested on.
"It works" is not a test report, because each oddity does different steps on
each operating system.
