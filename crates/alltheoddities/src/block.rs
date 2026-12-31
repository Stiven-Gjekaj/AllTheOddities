//! A block of lines that `odd` owns inside a text file of the person.
//!
//! The block starts with `# >>> odd <name> >>>` and ends with
//! `# <<< odd <name> <<<`. `odd` changes only the lines between, so it never
//! touches a line that the person wrote. Each line keeps its own line end.

/// The lines of a text, each with its own line end. The last line can have
/// none.
struct Lines(Vec<String>);

/// The line end of one line: `\r\n`, `\n`, or nothing.
fn eol(line: &str) -> &str {
    &line[bare(line).len()..]
}

/// A line with no line end.
fn bare(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

fn is_blank(line: &str) -> bool {
    bare(line).is_empty()
}

impl Lines {
    fn parse(text: &str) -> Lines {
        Lines(text.split_inclusive('\n').map(str::to_owned).collect())
    }

    /// The line end that most of the lines have.
    fn main_eol(&self) -> &'static str {
        let crlf = self.0.iter().filter(|l| l.ends_with("\r\n")).count();
        if crlf * 2 > self.0.len() {
            "\r\n"
        } else {
            "\n"
        }
    }

    /// The first and the last line of the block, both markers included. The
    /// start is the last start marker before the end marker: a start marker
    /// that lost its end is not a block, and the lines below it can be lines
    /// of the person.
    fn find(&self, name: &str, comment: &str) -> Option<(usize, usize)> {
        let (open, close) = markers(name, comment);
        let first = self.0.iter().position(|l| l.trim() == open)?;
        let end = self.0[first..].iter().position(|l| l.trim() == close)? + first;
        let start = self.0[..end].iter().rposition(|l| l.trim() == open)?;
        Some((start, end))
    }

    fn append(&mut self, block: Vec<String>, end: &str) {
        // After a final line end, a blank line sets the block apart. With no
        // final line end, the block starts on the next line, so remove can
        // give back the text exactly.
        if let Some(last) = self.0.last_mut() {
            if last.ends_with('\n') {
                self.0.push(end.to_owned());
            } else {
                last.push_str(end);
            }
        }
        self.0.extend(block);
    }
}

fn markers(name: &str, comment: &str) -> (String, String) {
    (
        format!("{comment} >>> odd {name} >>>"),
        format!("{comment} <<< odd {name} <<<"),
    )
}

fn block_lines(name: &str, body: &str, comment: &str, end: &str) -> Vec<String> {
    let (open, close) = markers(name, comment);
    std::iter::once(open)
        .chain(body.lines().map(str::to_owned))
        .chain(std::iter::once(close))
        .map(|line| line + end)
        .collect()
}

/// Puts `body` in the block `name`. Replaces the block if the text has it,
/// else adds it at the end.
pub fn upsert(text: &str, name: &str, body: &str, comment: &str) -> String {
    upsert_before(text, name, body, comment, &|_: &str| false)
}

/// As [`upsert`], but a new block goes before the first line for which
/// `before` is true. In `sshd_config`, a line after `Match` applies only to
/// that match, so the block of `odd` must come first.
pub fn upsert_before(
    text: &str,
    name: &str,
    body: &str,
    comment: &str,
    before: &dyn Fn(&str) -> bool,
) -> String {
    let mut l = Lines::parse(text);
    let main = l.main_eol();
    let block = |end: &str| block_lines(name, body, comment, end);
    if let Some((start, end)) = l.find(name, comment) {
        let mut new = block(eol(&l.0[start]));
        if let Some(last) = new.last_mut()
            && !l.0[end].ends_with('\n')
        {
            last.truncate(last.len() - eol(last).len());
        }
        l.0.splice(start..=end, new);
    } else if let Some(at) = l.0.iter().position(|line| before(bare(line))) {
        l.0.splice(at..at, block(main));
    } else {
        l.append(block(main), main);
    }
    l.0.concat()
}

/// Removes the block `name`, and the blank line that [`upsert`] put before
/// it. A text with no such block comes back the same.
pub fn remove(text: &str, name: &str, comment: &str) -> String {
    let mut l = Lines::parse(text);
    let Some((start, end)) = l.find(name, comment) else {
        return text.to_owned();
    };
    l.0.drain(start..=end);
    if start > 0 && start < l.0.len() {
        // Another block is below, with the blank line that set it apart.
        if is_blank(&l.0[start - 1]) && is_blank(&l.0[start]) {
            l.0.remove(start);
        }
    } else if start > 0 {
        let last = &mut l.0[start - 1];
        if is_blank(last) {
            l.0.pop();
        } else {
            last.truncate(last.len() - eol(last).len());
        }
    }
    l.0.concat()
}

/// The lines between the markers of the block `name`, if the text has it.
pub fn body(text: &str, name: &str, comment: &str) -> Option<String> {
    let l = Lines::parse(text);
    let (start, end) = l.find(name, comment)?;
    let lines: Vec<&str> = l.0[start + 1..end].iter().map(|line| bare(line)).collect();
    Some(lines.join("\n"))
}

/// True when the text has the block `name`.
pub fn contains(text: &str, name: &str, comment: &str) -> bool {
    Lines::parse(text).find(name, comment).is_some()
}

/// A marker of the block `name` in a text with no full block of this name.
/// The person deleted the other marker.
pub fn lone_marker(text: &str, name: &str, comment: &str) -> Option<String> {
    let (open, close) = markers(name, comment);
    text.lines()
        .map(str::trim)
        .find(|l| *l == open || *l == close)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_to_a_file_with_no_final_newline() {
        let out = upsert("Host old\n    HostName x", "github", "Host github.com", "#");
        assert!(
            out.starts_with("Host old\n    HostName x\n# >>> odd github >>>\n"),
            "{out:?}"
        );
        assert!(
            out.ends_with("Host github.com\n# <<< odd github <<<\n"),
            "{out:?}"
        );
    }

    #[test]
    fn leaves_a_blank_line_after_a_file_with_a_final_newline() {
        let out = upsert("a\n", "x", "b", "#");
        assert_eq!(out, "a\n\n# >>> odd x >>>\nb\n# <<< odd x <<<\n");
    }

    #[test]
    fn keeps_crlf() {
        let out = upsert("a\r\nb\r\n", "x", "line one\nline two", "#");
        assert!(!out.replace("\r\n", "").contains('\n'), "{out:?}");
        assert!(out.contains("line one\r\nline two\r\n"), "{out:?}");
    }

    #[test]
    fn replaces_and_does_not_repeat() {
        let once = upsert("a\n", "x", "first", "#");
        let twice = upsert(&once, "x", "second", "#");
        assert_eq!(twice.matches(">>> odd x >>>").count(), 1);
        assert!(
            twice.contains("second") && !twice.contains("first"),
            "{twice:?}"
        );
    }

    #[test]
    fn remove_gives_back_the_text_before() {
        for t in ["", "a\n", "a", "a\r\nb\r\n", "a\n\n"] {
            assert_eq!(remove(&upsert(t, "x", "b", "#"), "x", "#"), t, "{t:?}");
        }
    }

    #[test]
    fn remove_of_a_missing_block_changes_nothing() {
        assert_eq!(remove("a\n", "x", "#"), "a\n");
    }

    #[test]
    fn two_blocks_stay_apart() {
        let both = upsert(&upsert("", "one", "1", "#"), "two", "2", "#");
        assert_eq!(remove(&both, "two", "#"), upsert("", "one", "1", "#"));
        assert!(contains(&both, "one", "#") && contains(&both, "two", "#"));
    }

    #[test]
    fn inserts_before_the_first_match() {
        let text = "Port 22\nMatch Group administrators\n    AuthorizedKeysFile x\n";
        let is_match = |l: &str| l.trim_start().starts_with("Match ");
        let out = upsert_before(
            text,
            "keys-only",
            "PasswordAuthentication no",
            "#",
            &is_match,
        );
        let block = out.find(">>> odd keys-only").unwrap();
        assert!(block < out.find("Match Group").unwrap(), "{out}");
        assert_eq!(remove(&out, "keys-only", "#"), text);
    }

    #[test]
    fn inserts_at_the_end_when_nothing_matches() {
        let out = upsert_before("Port 22\n", "x", "y", "#", &|_: &str| false);
        assert_eq!(out, upsert("Port 22\n", "x", "y", "#"));
    }

    #[test]
    fn a_block_with_no_end_marker_keeps_the_lines_below_it() {
        let cut = upsert("a\n", "x", "one", "#").replace("# <<< odd x <<<\n", "mine\n");
        let two = upsert(&cut, "x", "two", "#");
        let three = upsert(&two, "x", "three", "#");
        assert!(
            three.contains("mine\n") && !three.contains("two"),
            "{three}"
        );
        assert_eq!(remove(&three, "x", "#"), cut);
    }

    #[test]
    fn a_line_with_another_line_end_does_not_hide_the_block() {
        for (text, other) in [("a\n", "b\r\n"), ("a\r\nb\r\n", "c\n")] {
            let mixed = upsert(text, "x", "one", "#") + other;
            assert!(contains(&mixed, "x", "#"), "{mixed:?}");
            let again = upsert(&mixed, "x", "two", "#");
            assert_eq!(again, mixed.replace("one", "two"));
            assert_eq!(body(&again, "x", "#"), Some("two".to_owned()));
            let left = remove(&again, "x", "#");
            assert!(left.starts_with(text) && left.ends_with(other), "{left:?}");
        }
    }

    #[test]
    fn a_new_block_takes_the_most_frequent_line_end() {
        let out = upsert("a\r\nb\nc\n", "x", "one", "#");
        assert!(out.starts_with("a\r\nb\nc\n"), "{out:?}");
        assert!(out.ends_with(">>>\none\n# <<< odd x <<<\n"), "{out:?}");
    }

    #[test]
    fn a_block_with_no_final_line_end_keeps_that_end() {
        let text = upsert("a\n", "x", "one", "#");
        let new = upsert(text.trim_end(), "x", "two", "#");
        assert_eq!(new, text.trim_end().replace("one", "two"));
    }

    #[test]
    fn two_blocks_removed_in_each_order_give_back_the_text() {
        for (first, second) in [("one", "two"), ("two", "one")] {
            let both = upsert(&upsert("a\n", "one", "1", "#"), "two", "2", "#");
            assert_eq!(remove(&remove(&both, first, "#"), second, "#"), "a\n");
        }
    }
}

#[cfg(test)]
mod body_tests {
    use super::*;

    #[test]
    fn body_gives_the_lines_between_the_markers() {
        let text = upsert("a\n", "x", "one\ntwo", "#");
        assert_eq!(body(&text, "x", "#"), Some("one\ntwo".to_owned()));
        assert_eq!(body("a\n", "x", "#"), None);
    }
}
