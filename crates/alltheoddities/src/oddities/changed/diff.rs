//! The difference between two reads of the host.

use super::places::{Items, Part, Place, SUM, UNREADABLE};

/// What happened to one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    New,
    Gone,
    Changed,
}

impl What {
    pub fn sign(self) -> char {
        match self {
            What::New => '+',
            What::Gone => '-',
            What::Changed => '~',
        }
    }
}

/// One item that is different.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub part: Part,
    pub what: What,
    pub item: String,
    pub place: String,
    /// The state before and after, when a person can read it.
    pub detail: Option<String>,
}

/// The changes, and each thing that `odd` could not compare, with the reason.
#[derive(Debug, Default)]
pub struct Diff {
    pub changes: Vec<Change>,
    pub skipped: Vec<String>,
}

/// Compares each place of `old` with the same place of `new`.
pub fn compare(old: &[Place], new: &[Place]) -> Diff {
    let mut diff = Diff::default();
    for place in new {
        let before = old
            .iter()
            .find(|p| p.part == place.part && p.name == place.name);
        match (before.map(|p| &p.items), &place.items) {
            (Some(Ok(before)), Ok(after)) => compare_items(place, before, after, &mut diff),
            (Some(Err(why)), _) => diff.skipped.push(format!(
                "{}: odd could not read it at the start: {why}",
                place.name
            )),
            (_, Err(why)) => diff
                .skipped
                .push(format!("{}: odd cannot read it: {why}", place.name)),
            (None, Ok(_)) => diff
                .skipped
                .push(format!("{}: the snapshot does not have it", place.name)),
        }
    }
    for place in old {
        if !new
            .iter()
            .any(|p| p.part == place.part && p.name == place.name)
        {
            diff.skipped
                .push(format!("{}: odd does not find it now", place.name));
        }
    }
    diff
}

fn compare_items(place: &Place, before: &Items, after: &Items, diff: &mut Diff) {
    // A new folder also makes each thing in it new. One line is enough.
    let parent_only_in = |name: &str, here: &Items, there: &Items| {
        name.split_once('/')
            .is_some_and(|(p, _)| !p.is_empty() && here.contains_key(p) && !there.contains_key(p))
    };
    let mut add = |what, item: &str, detail| {
        diff.changes.push(Change {
            part: place.part,
            what,
            item: item.to_owned(),
            place: place.name.clone(),
            detail,
        });
    };
    for name in after.keys() {
        if !before.contains_key(name) && !parent_only_in(name, after, before) {
            add(What::New, name, None);
        }
    }
    for name in before.keys() {
        if !after.contains_key(name) && !parent_only_in(name, before, after) {
            add(What::Gone, name, None);
        }
    }
    let mut unreadable = Vec::new();
    for (name, now) in after {
        let Some(old) = before.get(name).filter(|old| *old != now) else {
            continue;
        };
        if old == UNREADABLE || now == UNREADABLE {
            unreadable.push(format!("{name} in {}: odd cannot read it", place.name));
            continue;
        }
        let words = |v: &str| !v.is_empty() && !v.starts_with(SUM);
        let detail = (words(old) && words(now)).then(|| format!("{old}, now {now}"));
        add(What::Changed, name, detail);
    }
    diff.skipped.extend(unreadable);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(name: &str, items: &[(&str, &str)]) -> Place {
        Place {
            part: Part::Services,
            name: name.into(),
            items: Ok(items
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect()),
        }
    }

    fn lines(diff: &Diff) -> Vec<String> {
        diff.changes
            .iter()
            .map(|c| format!("{} {}", c.what.sign(), c.item))
            .collect()
    }

    #[test]
    fn finds_new_gone_and_changed_items() {
        let old = [place(
            "x",
            &[("same", "on"), ("gone", "on"), ("state", "off")],
        )];
        let new = [place(
            "x",
            &[("same", "on"), ("new", "on"), ("state", "on")],
        )];
        let diff = compare(&old, &new);
        assert_eq!(lines(&diff), ["+ new", "- gone", "~ state"]);
        assert_eq!(diff.changes[2].detail.as_deref(), Some("off, now on"));
        assert!(diff.skipped.is_empty());
    }

    #[test]
    fn a_checksum_is_not_a_detail() {
        let old = [place("x", &[("f", "sha256:aa")])];
        let new = [place("x", &[("f", "sha256:bb")])];
        assert_eq!(compare(&old, &new).changes[0].detail, None);
    }

    #[test]
    fn a_new_folder_is_one_line() {
        let old = [place("x", &[("Old", "")])];
        let new = [place(
            "x",
            &[("New", ""), ("New/a", ""), ("Old", ""), ("Old/b", "")],
        )];
        assert_eq!(lines(&compare(&old, &new)), ["+ New", "+ Old/b"]);
        assert_eq!(lines(&compare(&new, &old)), ["- New", "- Old/b"]);
    }

    #[test]
    fn a_full_path_is_not_a_folder_with_items() {
        let old = [place("x", &[])];
        let new = [place("x", &[("/a", ""), ("/a/b", "")])];
        assert_eq!(lines(&compare(&old, &new)), ["+ /a", "+ /a/b"]);
    }

    #[test]
    fn a_place_that_one_read_misses_gives_no_change() {
        let full = place("x", &[("a", "on")]);
        let failed = Place {
            items: Err("no rights".into()),
            ..full.clone()
        };
        for (old, new) in [
            (vec![failed.clone()], vec![full.clone()]),
            (vec![full.clone()], vec![failed]),
            (vec![], vec![full.clone()]),
            (vec![full], vec![]),
        ] {
            let diff = compare(&old, &new);
            assert!(diff.changes.is_empty(), "{:?}", diff.changes);
            assert_eq!(diff.skipped.len(), 1);
        }
    }

    #[test]
    fn an_unreadable_file_gives_no_change() {
        let old = [place("x", &[("f", UNREADABLE)])];
        let new = [place("x", &[("f", "sha256:bb")])];
        let diff = compare(&old, &new);
        assert!(diff.changes.is_empty());
        assert_eq!(diff.skipped.len(), 1);
    }
}
