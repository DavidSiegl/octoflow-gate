//! The generated-edit check: a hand edit to a file a tool generates, which the next run of the tool undoes. An agent
//! fixing a finding at the line it points to makes exactly that edit, and nothing else in the gate reads the marker.

use crate::diff::{removed_lines, ChangedFile};
use crate::glob::Globs;
use crate::report::Finding;
use crate::sources::Sources;

/// The generated-edit check's findings on `sources`: a "warning" of rule `generated-edit`, without a line, at each
/// file the change edits whose base is Python, Rust or Go source that a tool generated (Sources::generated), in the
/// change's order. A file the change edits is one it leaves in the working tree, under its path or another, with a
/// line added or removed; so a file it adds, deletes or only renames has none, nor does one whose marker it adds.
///
/// None either for a file whose every line at the base the change removes, as a whole regeneration would, nor for one
/// a `[generated]` entry of the settings matches (Settings::generators), by either of its paths, when the change also
/// adds, deletes or edits another file that the entry's generators match, by either of that file's paths.
pub fn generated_edits(sources: &Sources) -> Vec<Finding> {
    let change = sources.change;
    let removed = removed_lines(&change.diff);
    let matches = |globs: &Globs, f: &ChangedFile| {
        [&f.before, &f.after].into_iter().flatten().any(|path| globs.matches(path))
    };
    let mut out = vec![];
    for file in &change.files {
        let (Some(before), Some(after)) = (&file.before, &file.after) else { continue };
        let none = Default::default();
        let (added, gone) = (change.changed.get(after).unwrap_or(&none), removed.get(after).unwrap_or(&none));
        if (added.is_empty() && gone.is_empty()) || !sources.generated(before, true) {
            continue;
        }
        let base_lines = sources.bytes_at_base(before).map_or(0, line_count);
        if gone.len() == base_lines {
            continue;
        }
        let regenerated = change.settings.generators.iter().any(|(generated, generators)| {
            matches(generated, file)
                && change.files.iter().any(|other| !std::ptr::eq(other, file) && matches(generators, other))
        });
        if regenerated {
            continue;
        }
        let message = "The change edits this file by hand, but a tool generated it, as the marker at its top says: \
                       the next run of the tool undoes the edit. Change what the tool generates it from and run the \
                       tool again; where the change does, name those files in gate.toml's `[generated]`.";
        out.push(Finding {
            path: Some(after.clone()),
            line: None,
            severity: "warning".into(),
            rule: "generated-edit".into(),
            message: message.into(),
        });
    }
    out
}

/// The lines of `bytes` as git numbers them, at `\n` alone, a last line without one counted.
fn line_count(bytes: &[u8]) -> usize {
    let breaks = bytes.iter().filter(|&&b| b == b'\n').count();
    breaks + usize::from(bytes.last().is_some_and(|&b| b != b'\n'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_counted_at_line_feeds_a_last_one_without_counted() {
        for (bytes, n) in [("", 0), ("a", 1), ("a\n", 1), ("a\nb", 2), ("a\r\nb\n", 2), ("\n\n", 2)] {
            assert_eq!(line_count(bytes.as_bytes()), n, "{bytes:?}");
        }
    }
}
