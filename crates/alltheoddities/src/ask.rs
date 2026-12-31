//! The questions that an oddity asks the person.

/// Asks the person. The tests give scripted answers.
pub trait Ask {
    fn yes_no(&self, question: &str, default: bool) -> bool;
    fn text(&self, question: &str, default: Option<&str>) -> Option<String>;
    /// Hidden input. Never echoed, never logged.
    fn secret(&self, question: &str) -> Option<String>;
}

/// `--yes`: each question takes its default, and a secret has none.
pub struct Defaults;

impl Ask for Defaults {
    fn yes_no(&self, _question: &str, default: bool) -> bool {
        default
    }
    fn text(&self, _question: &str, default: Option<&str>) -> Option<String> {
        default.map(str::to_owned)
    }
    fn secret(&self, _question: &str) -> Option<String> {
        None
    }
}

/// Where the answers come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The standard input is the keyboard.
    Stdin,
    /// The standard input is a pipe, as in `curl ... | sh`, so read the
    /// terminal itself: `/dev/tty`, or `CONIN$` on Windows.
    Tty,
    /// No terminal at all. Each question takes its default.
    None,
}

/// Picks the source of the answers.
pub fn pick_source(stdin_is_terminal: bool, tty_opens: bool) -> Source {
    match (stdin_is_terminal, tty_opens) {
        (true, _) => Source::Stdin,
        (false, true) => Source::Tty,
        (false, false) => Source::None,
    }
}

#[cfg(unix)]
const TTY: &str = "/dev/tty";
#[cfg(windows)]
const TTY: &str = "CONIN$";

/// The questions of a real run. The questions go to the error stream, so
/// the output stream stays clean for `--json`.
pub struct Terminal {
    source: Source,
    warned: std::cell::Cell<bool>,
}

impl Terminal {
    /// Gives the terminal of this run. With no terminal at all, each
    /// question takes its default, and the first question says so.
    pub fn open() -> Box<dyn Ask> {
        use std::io::IsTerminal;
        let tty_opens = std::fs::File::open(TTY).is_ok();
        let source = pick_source(std::io::stdin().is_terminal(), tty_opens);
        Box::new(Terminal {
            source,
            warned: std::cell::Cell::new(false),
        })
    }

    /// True when there is no terminal. Says so once.
    fn none(&self) -> bool {
        if self.source == Source::None && !self.warned.replace(true) {
            eprintln!("No terminal: odd takes the default of each question.");
        }
        self.source == Source::None
    }

    fn line(&self, prompt: &str) -> Option<String> {
        use std::io::{BufRead, Write};
        eprint!("{prompt}");
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        let read = match self.source {
            Source::Tty => std::fs::File::open(TTY)
                .ok()
                .map(|f| std::io::BufReader::new(f).read_line(&mut line)),
            _ => Some(std::io::stdin().lock().read_line(&mut line)),
        };
        match read {
            Some(Ok(n)) if n > 0 => Some(line.trim().to_owned()),
            _ => None,
        }
    }
}

/// Reads answers until one is a yes, a no, or empty for the default. At the
/// end of the input it takes the default, but a no when the person typed an
/// answer that `odd` does not know.
fn yes_no(default: bool, line: &mut dyn FnMut() -> Option<String>) -> bool {
    let mut end = default;
    while let Some(answer) = line() {
        match answer.to_lowercase().as_str() {
            "y" | "yes" => return true,
            "n" | "no" => return false,
            "" => return default,
            _ => {
                eprintln!("Answer y or n.");
                end = false;
            }
        }
    }
    end
}

impl Ask for Terminal {
    fn yes_no(&self, question: &str, default: bool) -> bool {
        if self.none() {
            return default;
        }
        let hint = if default { "[Y/n]" } else { "[y/N]" };
        yes_no(default, &mut || self.line(&format!("{question} {hint} ")))
    }

    fn text(&self, question: &str, default: Option<&str>) -> Option<String> {
        if self.none() {
            return default.map(str::to_owned);
        }
        let prompt = match default {
            Some(d) => format!("{question} [{d}] "),
            None => format!("{question} "),
        };
        match self.line(&prompt) {
            Some(answer) if !answer.is_empty() => Some(answer),
            _ => default.map(str::to_owned),
        }
    }

    fn secret(&self, question: &str) -> Option<String> {
        if self.none() {
            return None;
        }
        // rpassword reads the terminal itself, so a pipe on stdin is no problem.
        rpassword::prompt_password(format!("{question} "))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Scripted;

    #[test]
    fn defaults_accept_each_default() {
        assert!(!Defaults.yes_no("q", false));
        assert!(Defaults.yes_no("q", true));
        assert_eq!(Defaults.text("q", Some("x")), Some("x".to_owned()));
        assert_eq!(Defaults.text("q", None), None);
        assert_eq!(Defaults.secret("q"), None);
    }

    #[test]
    fn scripted_answers_in_order() {
        let s = Scripted::default();
        s.push("y");
        s.push("name");
        assert!(s.yes_no("a", false));
        assert_eq!(s.text("b", None), Some("name".to_owned()));
    }

    #[test]
    fn a_terminal_on_stdin_reads_stdin() {
        assert_eq!(pick_source(true, true), Source::Stdin);
    }

    #[test]
    fn a_pipe_on_stdin_still_reads_the_terminal() {
        assert_eq!(pick_source(false, true), Source::Tty);
    }

    #[test]
    fn no_terminal_at_all_takes_the_defaults() {
        assert_eq!(pick_source(false, false), Source::None);
    }

    /// Gives the answers in order, then the end of the input.
    fn ask(lines: &[&str], default: bool) -> (bool, usize) {
        let mut lines = lines.iter();
        let mut asked = 0;
        let answer = yes_no(default, &mut || {
            asked += 1;
            lines.next().map(|l| (*l).to_owned())
        });
        (answer, asked)
    }

    #[test]
    fn yes_and_no_work_in_each_case() {
        for yes in ["y", "Y", "yes", "Yes", "YES", "yEs"] {
            assert_eq!(ask(&[yes], false), (true, 1), "{yes}");
        }
        for no in ["n", "N", "no", "No", "NO"] {
            assert_eq!(ask(&[no], true), (false, 1), "{no}");
        }
    }

    #[test]
    fn an_empty_answer_takes_the_default() {
        assert_eq!(ask(&[""], true), (true, 1));
        assert_eq!(ask(&[], true), (true, 1));
        assert_eq!(ask(&[""], false), (false, 1));
    }

    #[test]
    fn an_answer_that_odd_does_not_know_asks_again() {
        assert_eq!(ask(&["nope", "n"], true), (false, 2));
        assert_eq!(ask(&["no thanks", "yes"], false), (true, 2));
        // The person typed something, so the end of the input is not a yes.
        assert_eq!(ask(&["nope"], true), (false, 2));
    }
}
