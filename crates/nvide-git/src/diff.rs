//! Compares two texts by lines.

use gix::diff::blob::{sources::lines, Algorithm, Diff, InternedInput};
use nvide_ipc::schema::{DiffLine, Hunk, LineKind};

/// Unchanged lines around a change, as Git shows them.
const CONTEXT: u32 = 3;

pub fn hunks(old: &str, new: &str) -> Vec<Hunk> {
    let input = InternedInput::new(lines(old), lines(new));
    // The default of Git, so both show the same.
    let mut diff = Diff::compute(Algorithm::Myers, &input);
    diff.postprocess_lines(&input);
    let length = u32::try_from(input.before.len()).unwrap_or(u32::MAX);
    let line = |kind, tokens: &[_], at: u32| {
        let text = input.interner[tokens[at as usize]];
        DiffLine {
            kind,
            text: text.strip_suffix('\n').unwrap_or(text).to_owned(),
            unended: !text.ends_with('\n'),
        }
    };
    let old_line = |kind, at| line(kind, &input.before, at);
    let changes: Vec<_> = diff.hunks().collect();
    let mut hunks = Vec::new();
    let mut at = 0;
    while at < changes.len() {
        // Changes whose unchanged lines would touch belong together.
        let mut last = at;
        while changes
            .get(last + 1)
            .is_some_and(|next| next.before.start - changes[last].before.end <= 2 * CONTEXT)
        {
            last += 1;
        }
        let first = &changes[at];
        let start = first.before.start.saturating_sub(CONTEXT);
        let new_start = first.after.start - (first.before.start - start);
        let mut done = start;
        let mut lines = Vec::new();
        for change in &changes[at..=last] {
            lines.extend((done..change.before.start).map(|at| old_line(LineKind::Context, at)));
            lines.extend(
                change
                    .before
                    .clone()
                    .map(|at| old_line(LineKind::Removed, at)),
            );
            let added = change.after.clone();
            lines.extend(added.map(|at| line(LineKind::Added, &input.after, at)));
            done = change.before.end;
        }
        let end = done.saturating_add(CONTEXT).min(length);
        lines.extend((done..end).map(|at| old_line(LineKind::Context, at)));
        // A side without lines is named by the line before it.
        let number = |start: u32, other| {
            let any = lines.iter().any(|line| line.kind != other);
            start + u32::from(any)
        };
        hunks.push(Hunk {
            old_start: number(start, LineKind::Added),
            new_start: number(new_start, LineKind::Removed),
            lines,
        });
        at = last + 1;
    }
    hunks
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hunks as Git prints them.
    fn print(hunks: &[Hunk]) -> String {
        let mut text = String::new();
        for hunk in hunks {
            text += &format!("@@ {} {}\n", hunk.old_start, hunk.new_start);
            for line in &hunk.lines {
                let sign = match line.kind {
                    LineKind::Context => ' ',
                    LineKind::Removed => '-',
                    LineKind::Added => '+',
                };
                let end = if line.unended { "\\" } else { "" };
                text += &format!("{sign}{}{end}\n", line.text);
            }
        }
        text
    }

    #[test]
    fn hunks_look_like_those_of_git() {
        for (old, new, expected) in [
            ("a\n", "a\n", ""),
            ("", "a\nb", "@@ 0 1\n+a\n+b\\\n"),
            ("a\n", "", "@@ 1 0\n-a\n"),
            ("a\nb", "a\nb\n", "@@ 1 1\n a\n-b\\\n+b\n"),
            ("é\r\n", "e\r\n", "@@ 1 1\n-é\r\n+e\r\n"),
            // Six lines between two changes still join them, and seven do not.
            (
                "0\n1\n2\n3\n4\n5\n6\n7\n",
                "x\n1\n2\n3\n4\n5\n6\ny\n",
                "@@ 1 1\n-0\n+x\n 1\n 2\n 3\n 4\n 5\n 6\n-7\n+y\n",
            ),
            (
                "0\n1\n2\n3\n4\n5\n6\n7\n8\n",
                "1\n2\n3\n4\n5\n6\n7\ny\n",
                "@@ 1 1\n-0\n 1\n 2\n 3\n@@ 6 5\n 5\n 6\n 7\n-8\n+y\n",
            ),
        ] {
            assert_eq!(print(&hunks(old, new)), expected, "{old:?} {new:?}");
        }
    }

    #[test]
    fn hunks_turn_the_old_text_into_the_new_one() {
        let mut seed = 7_u32;
        let mut random = |below: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % below
        };
        for _ in 0..2_000 {
            let mut text = || {
                let count = random(20);
                let mut text: String = (0..count).map(|_| format!("{}\n", random(4))).collect();
                if random(3) == 0 {
                    text.pop();
                }
                text
            };
            let (old, new) = (text(), text());
            let before: Vec<&str> = old.split_inclusive('\n').collect();
            let (mut result, mut at) = (String::new(), 0);
            for hunk in hunks(&old, &new) {
                let has_old = hunk.lines.iter().any(|line| line.kind != LineKind::Added);
                let start = hunk.old_start as usize - usize::from(has_old);
                result.extend(before[at..start].iter().copied());
                at = start;
                for line in hunk.lines {
                    let end = if line.unended { "" } else { "\n" };
                    let text = format!("{}{end}", line.text);
                    if line.kind != LineKind::Added {
                        assert_eq!(before[at], text);
                        at += 1;
                    }
                    if line.kind != LineKind::Removed {
                        result += &text;
                    }
                }
            }
            result.extend(before[at..].iter().copied());
            assert_eq!(result, new);
        }
    }
}
