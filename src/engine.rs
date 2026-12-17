//! Finds text that is already in the conversation.
//!
//! Only a 64-bit hash of each line is kept, never the text. Lines count as seen
//! when a whole run of them matches an earlier output exactly and in order, so
//! a changed line is always shown.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

/// Shorter runs are left alone: a pointer to them would be as long as the text.
const MIN_RUN_LINES: usize = 8;
const MIN_RUN_CHARS: usize = 400;
/// A replacement has to save at least this much. If Claude asks again anyway, that costs a
/// whole turn, so small savings aren't worth the try.
const MIN_SAVED: usize = 1000;
/// Oldest outputs are forgotten beyond this many lines.
const MAX_LINES: usize = 400_000;
/// Places to try for one line. Lines like `}` are everywhere; the lines after them decide.
const MAX_PLACES: usize = 48;

/// One output that Claude has been given.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    /// `Read of src/a.rs`, `` output of `cargo test` ``.
    label: String,
    /// False if this is only a part of that output.
    whole: bool,
    /// Number of the first line, as Claude saw it.
    first: usize,
    lines: Vec<u64>,
}

/// What one conversation has been given so far.
#[derive(Debug, Default, PartialEq)]
pub struct Seen {
    entries: Vec<Entry>,
    /// Outputs that were replaced once. Asked for again, they are given in full:
    /// Claude may no longer be able to see the original.
    replaced: HashSet<u64>,
}

/// A run of lines that was seen before.
#[derive(Debug, Clone, Copy)]
struct Run {
    /// First line and one past the last, in the new text.
    from: usize,
    to: usize,
    entry: usize,
    at: usize,
}

/// The shortened text.
#[derive(Debug, PartialEq)]
pub struct Short {
    pub text: String,
    /// Number of the first line of `text`, for tools that number the lines they show.
    pub first: usize,
}

fn hash(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Text as lines, without the numbers `cat -n` puts in front, and the first line's number.
fn view(text: &str, first: usize) -> (Vec<&str>, usize) {
    let mut lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let numbered = |l: &&str| -> Option<(usize, usize)> {
        let t = l.trim_start_matches(' ');
        let digits = t.bytes().take_while(u8::is_ascii_digit).count();
        let rest = &t[digits..];
        let sep = ["\t", "→"].into_iter().find(|s| rest.starts_with(s))?;
        Some((t[..digits].parse().ok()?, l.len() - rest.len() + sep.len()))
    };
    if lines.len() >= 2 {
        if let Some((n, _)) = numbered(&lines[0]) {
            let cuts: Option<Vec<usize>> = lines
                .iter()
                .enumerate()
                .map(|(i, l)| numbered(l).filter(|c| c.0 == n + i).map(|c| c.1))
                .collect();
            if let Some(cuts) = cuts {
                return (lines.iter().zip(cuts).map(|(l, c)| &l[c..]).collect(), n);
            }
        }
    }
    (lines, first)
}

fn plural(n: usize) -> String {
    format!("{n} line{}", if n == 1 { "" } else { "s" })
}

impl Seen {
    /// Remembers text that Claude has been given in full.
    pub fn add(&mut self, label: &str, first: usize, text: &str) {
        let (lines, first) = view(text, first);
        self.remember(label, true, first, lines.iter().map(|l| hash(l)).collect());
    }

    fn remember(&mut self, label: &str, whole: bool, first: usize, lines: Vec<u64>) {
        if lines.is_empty() {
            return;
        }
        self.entries.push(Entry {
            label: label.to_string(),
            whole,
            first,
            lines,
        });
        let mut total: usize = self.entries.iter().map(|e| e.lines.len()).sum();
        let mut drop = 0;
        while total > MAX_LINES && drop + 1 < self.entries.len() {
            total -= self.entries[drop].lines.len();
            drop += 1;
        }
        self.entries.drain(..drop);
    }

    /// True the first time it is asked about `what` in this conversation.
    pub fn once(&mut self, what: &str) -> bool {
        self.replaced.insert(hash(&format!("once: {what}")))
    }

    /// Takes new output and returns a shorter version if Claude already has (most of) it.
    /// `numbered` is for tools that number the lines of what they return, starting at `first`:
    /// the result then keeps every shown line at its right number.
    pub fn take(&mut self, label: &str, first: usize, text: &str, numbered: bool) -> Option<Short> {
        if text.len() < MIN_SAVED {
            return None; // too short to ever be worth a pointer
        }
        let (lines, first) = view(text, first);
        let hashes: Vec<u64> = lines.iter().map(|l| hash(l)).collect();
        let id = hash(text);
        if self.replaced.remove(&id) {
            self.remember(label, true, first, hashes);
            return None;
        }
        let runs = self.runs(&lines, &hashes);
        // Numbered output can only lose its beginning and its end.
        let skipped: Vec<Run> = runs
            .iter()
            .filter(|r| !numbered || r.from == 0 || r.to == lines.len())
            .copied()
            .collect();
        let whole = matches!(runs[..], [Run { from: 0, to, .. }] if to == lines.len());
        let short = if runs.is_empty() {
            None
        } else if whole {
            let text = format!(
                "[norepeat: nothing new. All {} are identical to {}, above in this conversation. Use that copy.]",
                plural(lines.len()),
                self.place(&runs[0])
            );
            Some(Short { text, first })
        } else if numbered {
            self.around_the_change(&lines, first, &runs)
        } else {
            Some(Short {
                text: self.with_gaps(&lines, &runs),
                first,
            })
        };
        let short = short.filter(|s| s.text.len() + MIN_SAVED <= text.len());
        if short.is_none() {
            self.remember(label, true, first, hashes);
            return None;
        }
        self.replaced.insert(id);
        // Only the parts that were shown, so a pointer never leads to another pointer.
        let mut from = 0;
        let last = Run {
            from: lines.len(),
            to: lines.len(),
            entry: 0,
            at: 0,
        };
        for r in skipped.iter().chain([&last]) {
            self.remember(label, false, first + from, hashes[from..r.from].to_vec());
            from = r.to;
        }
        short
    }

    /// `lines 10-80 of Read of src/a.rs`, or just the label for all of it.
    fn place(&self, r: &Run) -> String {
        let e = &self.entries[r.entry];
        let n = r.to - r.from;
        if e.whole && n == e.lines.len() {
            return e.label.clone();
        }
        format!(
            "lines {}-{} of {}",
            e.first + r.at,
            e.first + r.at + n - 1,
            e.label
        )
    }

    /// Longest runs of lines seen before, from the top down.
    fn runs(&self, lines: &[&str], hashes: &[u64]) -> Vec<Run> {
        let wanted: HashSet<u64> = hashes.iter().copied().collect();
        let mut places: HashMap<u64, Vec<(usize, usize)>> = HashMap::new();
        // Newest first, so pointers lead to the closest copy.
        for (e, entry) in self.entries.iter().enumerate().rev() {
            for (i, h) in entry.lines.iter().enumerate() {
                if wanted.contains(h) {
                    let v = places.entry(*h).or_default();
                    if v.len() < MAX_PLACES {
                        v.push((e, i));
                    }
                }
            }
        }
        let mut out: Vec<Run> = Vec::new();
        let mut i = 0;
        while i < hashes.len() {
            let floor = out.last().map_or(0, |r| r.to);
            let mut best: Option<Run> = None;
            for &(entry, at) in places.get(&hashes[i]).into_iter().flatten() {
                let old = &self.entries[entry].lines;
                let ahead = hashes[i..]
                    .iter()
                    .zip(&old[at..])
                    .take_while(|(a, b)| a == b)
                    .count();
                let back = (0..(i - floor).min(at))
                    .take_while(|k| hashes[i - 1 - k] == old[at - 1 - k])
                    .count();
                if best.is_none_or(|b| ahead + back > b.to - b.from) {
                    best = Some(Run {
                        from: i - back,
                        to: i + ahead,
                        entry,
                        at: at - back,
                    });
                }
            }
            let Some(r) = best else {
                i += 1;
                continue;
            };
            let chars: usize = lines[r.from..r.to].iter().map(|l| l.len() + 1).sum();
            let all = r.from == 0 && r.to == lines.len();
            if chars >= MIN_RUN_CHARS && (all || r.to - r.from >= MIN_RUN_LINES) {
                out.push(r);
                i = r.to;
            } else {
                i += 1;
            }
        }
        out
    }

    /// Every seen run becomes one line; everything else stays.
    fn with_gaps(&self, lines: &[&str], runs: &[Run]) -> String {
        let mut out: Vec<String> = Vec::new();
        let mut i = 0;
        for r in runs {
            out.extend(lines[i..r.from].iter().map(|l| l.to_string()));
            out.push(format!(
                "[norepeat: {} skipped, identical to {}]",
                plural(r.to - r.from),
                self.place(r)
            ));
            i = r.to;
        }
        out.extend(lines[i..].iter().map(|l| l.to_string()));
        out.join("\n")
    }

    /// Leaves out what was seen before and after the new part, in one piece, so the
    /// tool's own line numbers stay right.
    fn around_the_change(&self, lines: &[&str], first: usize, runs: &[Run]) -> Option<Short> {
        let head = runs.first().filter(|r| r.from == 0);
        let tail = runs.last().filter(|r| r.to == lines.len());
        let (from, to) = (head.map_or(0, |r| r.to), tail.map_or(lines.len(), |r| r.from));
        if head.is_none() && tail.is_none() {
            return None;
        }
        let note = |r: &Run| {
            let (a, b) = (first + r.from, first + r.to - 1);
            format!(
                "[norepeat: lines {a}-{b} skipped, identical to {}]",
                self.place(r)
            )
        };
        let mut out: Vec<String> = head.map(note).into_iter().collect();
        out.extend(lines[from..to].iter().map(|l| l.to_string()));
        out.extend(tail.map(note));
        Some(Short {
            text: out.join("\n"),
            first: first + from - usize::from(head.is_some()),
        })
    }

    // ------------------------------------------------------------- on disk

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = b"NRP2".to_vec();
        let num = |b: &mut Vec<u8>, n: usize| b.extend((n as u64).to_le_bytes());
        num(&mut b, self.replaced.len());
        b.extend(self.replaced.iter().flat_map(|h| h.to_le_bytes()));
        num(&mut b, self.entries.len());
        for e in &self.entries {
            num(&mut b, e.label.len());
            b.extend(e.label.as_bytes());
            num(&mut b, usize::from(e.whole));
            num(&mut b, e.first);
            num(&mut b, e.lines.len());
            b.extend(e.lines.iter().flat_map(|h| h.to_le_bytes()));
        }
        b
    }

    /// `None` if the bytes are damaged or from another version.
    pub fn from_bytes(b: &[u8]) -> Option<Seen> {
        fn cut<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
            let (a, rest) = b.split_at_checked(n)?;
            *b = rest;
            Some(a)
        }
        fn num(b: &mut &[u8]) -> Option<u64> {
            Some(u64::from_le_bytes(cut(b, 8)?.try_into().ok()?))
        }
        fn hashes(b: &mut &[u8]) -> Option<Vec<u64>> {
            let n = usize::try_from(num(b)?).ok()?;
            let raw = cut(b, n.checked_mul(8)?)?;
            Some(
                raw.as_chunks::<8>()
                    .0
                    .iter()
                    .map(|c| u64::from_le_bytes(*c))
                    .collect(),
            )
        }
        let mut b = b.strip_prefix(b"NRP2")?;
        let b = &mut b;
        let replaced = hashes(b)?.into_iter().collect();
        let mut entries = Vec::new();
        for _ in 0..num(b)? {
            let n = usize::try_from(num(b)?).ok()?;
            let label = String::from_utf8(cut(b, n)?.to_vec()).ok()?;
            let whole = num(b)? == 1;
            let first = usize::try_from(num(b)?).ok()?;
            entries.push(Entry {
                label,
                whole,
                first,
                lines: hashes(b)?,
            });
        }
        b.is_empty().then_some(Seen { entries, replaced })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(n: usize) -> Vec<String> {
        (1..=n)
            .map(|i| format!("let value_{i} = compute_something({i}, \"text {i}\");"))
            .collect()
    }

    fn joined(v: &[String]) -> String {
        v.join("\n") + "\n"
    }

    #[test]
    fn an_exact_repeat_becomes_one_line_and_the_next_try_is_full() {
        let (mut s, t) = (Seen::default(), joined(&file(50)));
        assert_eq!(s.take("Read of a.rs", 1, &t, true), None);
        let short = s.take("Read of a.rs", 1, &t, true).unwrap();
        assert!(
            short.text.contains("All 50 lines are identical to Read of a.rs,"),
            "{}",
            short.text
        );
        assert_eq!(s.take("Read of a.rs", 1, &t, true), None, "asked again: in full");
        assert!(s.take("Read of a.rs", 1, &t, true).is_some());
    }

    #[test]
    fn a_shell_read_matches_an_earlier_read() {
        let (mut s, f) = (Seen::default(), file(60));
        s.take("Read of a.rs", 1, &joined(&f), true);
        let part = s
            .take(
                "output of `sed -n 11,40p a.rs`",
                1,
                &f[10..40].join("\r\n"),
                false,
            )
            .unwrap();
        assert!(
            part.text.contains("identical to lines 11-40 of Read of a.rs"),
            "{}",
            part.text
        );
        let cat_n: String = f
            .iter()
            .enumerate()
            .map(|(i, l)| format!("{:6}\t{l}\n", i + 1))
            .collect();
        assert!(s
            .take("output of `cat -n a.rs`", 1, &cat_n, false)
            .unwrap()
            .text
            .contains("All 60 lines are identical"));
    }

    #[test]
    fn a_changed_file_shows_the_change_at_its_line_number() {
        let (mut s, mut f) = (Seen::default(), file(100));
        s.take("Read of a.rs", 1, &joined(&f), true);
        f[49] = "let changed = true;".into();
        f.insert(50, "let added = true;".into());
        let short = s.take("Read of a.rs", 1, &joined(&f), true).unwrap();
        let lines: Vec<&str> = short.text.lines().collect();
        assert_eq!(lines.len(), 4, "{}", short.text);
        assert_eq!(short.first, 49);
        assert!(lines[0].contains("lines 1-49 skipped, identical to lines 1-49 of Read of a.rs"));
        assert_eq!((lines[1], lines[2]), ("let changed = true;", "let added = true;"));
        assert!(
            lines[3].contains("lines 52-101 skipped, identical to lines 51-100 of"),
            "{}",
            lines[3]
        );
    }

    #[test]
    fn removed_lines_are_noticed() {
        let (mut s, mut f) = (Seen::default(), file(100));
        s.take("Read of a.rs", 1, &joined(&f), true);
        f.drain(30..40);
        let short = s.take("Read of a.rs", 1, &joined(&f), true).unwrap();
        assert!(
            short
                .text
                .contains("lines 31-90 skipped, identical to lines 41-100 of"),
            "{}",
            short.text
        );
    }

    #[test]
    fn new_text_around_seen_text_stays() {
        let (mut s, f) = (Seen::default(), file(40));
        s.take("output of `cat a.rs`", 1, &joined(&f), false);
        let mixed = format!("== a.rs\n{}== done\nok", joined(&f));
        let short = s.take("output of `x`", 1, &mixed, false).unwrap();
        assert!(
            short.text.starts_with("== a.rs\n[norepeat: 40 lines skipped")
                && short.text.ends_with("== done\nok")
        );
    }

    #[test]
    fn short_and_new_text_is_left_alone() {
        let mut s = Seen::default();
        for _ in 0..3 {
            assert_eq!(s.take("output of `ls`", 1, "a\nb\nc\n", false), None);
        }
        assert_eq!(s.take("a", 1, &joined(&file(30)), false), None);
        let other: Vec<String> = file(30).iter().map(|l| l.replace("value", "other")).collect();
        assert_eq!(s.take("b", 1, &joined(&other), false), None);
        assert_eq!(s.take("c", 1, "", false), None);
    }

    /// Puts every skipped run back and compares with the original: nothing may be lost.
    #[test]
    fn nothing_is_ever_lost() {
        let mut rng = 7u64;
        let mut next = |n: u64| {
            rng = rng
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (rng >> 33) % n
        };
        let mut skipped = 0;
        for round in 0..300 {
            let mut s = Seen::default();
            let mut given: HashMap<String, (usize, Vec<Option<String>>)> = HashMap::new();
            let mut f: Vec<String> = (0..next(80) + 5)
                .map(|_| {
                    format!(
                        "a fairly long line of code, so that skipping pays off, number {}",
                        next(60)
                    )
                })
                .collect();
            for step in 0..8 {
                for _ in 0..next(3) {
                    let at = next(f.len() as u64) as usize;
                    match next(3) {
                        0 => f[at] = format!("edited {round} {step} {}", next(1000)),
                        1 => f.insert(at, format!("added {round} {step}")),
                        _ if f.len() > 5 => drop(f.remove(at)),
                        _ => {}
                    }
                }
                let (from, numbered) = (next(f.len() as u64 / 2) as usize, next(2) == 0);
                let (text, label) = (joined(&f[from..]), format!("call {step}"));
                let got = s.take(&label, from + 1, &text, numbered);
                let Some(short) = got else {
                    given.insert(label, (from + 1, f[from..].iter().cloned().map(Some).collect()));
                    continue;
                };
                let mut shown: Vec<Option<String>> = Vec::new();
                skipped += 1;
                let mut back: Vec<String> = Vec::new();
                for (i, l) in short.text.lines().enumerate() {
                    let Some(note) = l.strip_prefix("[norepeat: ") else {
                        if numbered {
                            assert_eq!(f[short.first + i - 1], l, "wrong line number");
                        }
                        back.push(l.into());
                        shown.push(Some(l.into()));
                        continue;
                    };
                    let place = note.split(" identical to ").nth(1).unwrap();
                    let place = place.split([',', ']']).next().unwrap();
                    let (range, label) = match place.strip_prefix("lines ") {
                        Some(r) => r.split_once(" of ").map(|(r, l)| (Some(r), l)).unwrap(),
                        None => (None, place),
                    };
                    let (start, old) = &given[label];
                    let (a, b) = match range.and_then(|r| r.split_once('-')) {
                        Some((a, b)) => (
                            a.parse::<usize>().unwrap() - start,
                            b.parse::<usize>().unwrap() + 1 - start,
                        ),
                        None => (0, old.len()),
                    };
                    back.extend(
                        old[a..b]
                            .iter()
                            .map(|l| l.clone().expect("pointer to a line that wasn't shown")),
                    );
                    shown.extend((a..b).map(|_| None));
                }
                assert_eq!(back, f[from..], "round {round} step {step}\n{}", short.text);
                given.insert(label, (from + 1, shown));
            }
        }
        assert!(skipped > 300, "{skipped}");
    }

    #[test]
    fn state_survives_the_disk_and_damage_is_noticed() {
        let mut s = Seen::default();
        let t = joined(&file(50));
        s.take("Read of é.rs", 5, &t, true);
        s.take("Read of é.rs", 5, &t, true);
        let b = s.to_bytes();
        assert_eq!(Seen::from_bytes(&b).unwrap(), s);
        for n in 0..b.len() {
            assert!(Seen::from_bytes(&b[..n]).is_none());
        }
        assert!(Seen::from_bytes(b"").is_none());
    }
}
