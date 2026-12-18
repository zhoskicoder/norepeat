//! Makes large command output smaller without losing it.
//!
//! A build, a test run or an install prints thousands of lines, and all of them stay in the
//! chat for every later turn. Here the noise goes first (colour codes, progress bars that
//! redraw one line, the same line over and over). If the output is still large, the start,
//! the end and the lines that look like trouble are kept, and the whole output is written to
//! a file that the model can read from.

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

/// A smaller version has to save at least this much, or the output is left as it is.
const MIN_SAVED: usize = 1000;
/// The same line this many times in a row becomes one line and a count.
const MIN_RUN: usize = 4;

/// Words that mark a line worth keeping from the middle of a long output.
const TROUBLE: [&str; 14] = [
    "error",
    "warning",
    "failed",
    "failure",
    "panic",
    "exception",
    "traceback",
    "fatal",
    "denied",
    "not found",
    "cannot",
    "undefined",
    "unresolved",
    "assert",
];

/// Commands whose output is what the model asked for line by line (a file, search results,
/// a listing, or output it already cut to size with a filter), which is left whole.
const READERS: [&str; 34] = [
    "cat",
    "type",
    "get-content",
    "gc",
    "head",
    "tail",
    "sed",
    "awk",
    "less",
    "more",
    "bat",
    "nl",
    "jq",
    "select-string",
    "sls",
    "grep",
    "rg",
    "ag",
    "findstr",
    "ls",
    "dir",
    "get-childitem",
    "gci",
    "find",
    "fd",
    "tree",
    "select-object",
    "select",
    "where-object",
    "sort",
    "sort-object",
    "uniq",
    "cut",
    "wc",
];

/// When output counts as large, and how much of it stays.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Output with more lines or more characters than this is cut down.
    pub lines: usize,
    pub chars: usize,
    /// Lines kept from the start and from the end.
    pub head: usize,
    pub tail: usize,
    /// Lines kept from the middle because they look like trouble, with the lines around them.
    pub trouble: usize,
    /// A longer line is shown without its middle.
    pub wide: usize,
    /// Leave the output of commands that print a file alone.
    pub keep_reads: bool,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            lines: 80,
            chars: 6000,
            head: 25,
            tail: 25,
            trouble: 30,
            wide: 600,
            keep_reads: true,
        }
    }
}

/// Where whole outputs go, and whether to really write them (the report only counts).
#[derive(Debug, Clone)]
pub struct Shrink {
    pub dir: PathBuf,
    pub write: bool,
    pub limits: Limits,
}

fn hash(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Removes terminal control sequences: colours, cursor moves, window titles.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match it.next() {
            // ESC [ ... letter
            Some('[') => {
                for c in it.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            // ESC ] ... BEL, or ESC ] ... ESC \
            Some(']') => {
                while let Some(c) = it.next() {
                    if c == '\u{7}' || (c == '\u{1b}' && it.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The output as a terminal would leave it: no control codes, a redrawn line only in its last
/// state, no trailing spaces, a line that repeats shown once with a count, one blank line where
/// there were several.
pub fn clean(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let (mut last, mut run) = (String::new(), 0usize);
    let flush = |out: &mut Vec<String>, run: usize| {
        if run >= MIN_RUN {
            out.push(format!("[norepeat: the line above came {} more times]", run - 1));
        } else {
            let line = out.last().cloned().unwrap_or_default();
            out.extend(std::iter::repeat_n(line, run.saturating_sub(1)));
        }
    };
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let shown = raw.rsplit('\r').next().unwrap_or(raw);
        let line = plain(shown).trim_end().to_string();
        if run > 0 && line == last {
            // Blank lines never pile up; other lines are counted.
            run += usize::from(!line.is_empty());
            continue;
        }
        flush(&mut out, run);
        out.push(line.clone());
        (last, run) = (line, 1);
    }
    flush(&mut out, run);
    while out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    out
}

fn trouble(line: &str) -> bool {
    let l = line.to_lowercase();
    TROUBLE.iter().any(|w| l.contains(w))
}

/// Whether the command prints something the model asked to see whole: a file, a diff, a
/// listing, search results.
pub fn reads(command: &str) -> bool {
    let c = command.to_lowercase();
    // The last command of the line decides what comes out; `cd x && cat y` prints a file.
    let last = c
        .split("&&")
        .flat_map(|p| p.split(';'))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .last()
        .unwrap_or("");
    // In a pipe, the last program: `cargo test | tail -50` was cut to size by the model itself.
    let stage = last
        .rsplit('|')
        .map(str::trim)
        .find(|p| !p.is_empty())
        .unwrap_or("");
    let mut words = stage.split_whitespace();
    let first = words
        .next()
        .unwrap_or("")
        .trim_start_matches(['(', '&'])
        .trim_matches('"');
    let first = first
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(first)
        .trim_end_matches(".exe");
    if first == "git" {
        let sub = words.find(|w| !w.starts_with('-')).unwrap_or("");
        return matches!(
            sub,
            "diff" | "show" | "blame" | "log" | "status" | "ls-files" | "grep" | "branch"
        );
    }
    READERS.contains(&first)
}

/// A long line without its middle.
fn narrow(line: &str, wide: usize) -> String {
    if line.len() <= wide {
        return line.to_string();
    }
    let edge = |mut i: usize| {
        while !line.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    let (a, b) = (edge(wide * 2 / 3), edge(line.len() - wide / 3));
    format!(
        "{} [norepeat: {} more characters] {}",
        &line[..a],
        b - a,
        &line[b..]
    )
}

impl Shrink {
    /// The folder for whole outputs inside the plugin's data folder.
    pub fn store(data: &Path) -> PathBuf {
        data.join("full")
    }

    /// The command already reads from a stored output, or its output is content to read.
    fn leave(&self, command: &str) -> bool {
        let slashes = |s: &str| s.replace('\\', "/").to_lowercase();
        let ours = slashes(&self.dir.display().to_string());
        slashes(command).contains(&ours) || (self.limits.keep_reads && reads(command))
    }

    /// A smaller version of a command's output, or `None` to leave it alone.
    pub fn apply(&self, command: &str, text: &str) -> Option<String> {
        if text.len() < MIN_SAVED || self.leave(command) {
            return None;
        }
        let l = &self.limits;
        let lines = clean(text);
        let whole = lines.join("\n");
        let fits = |s: &String| s.len() + MIN_SAVED <= text.len();
        let cleaned = Some(whole.clone()).filter(fits);
        if lines.len() <= l.lines && whole.len() <= l.chars {
            return cleaned;
        }

        // The start, the end, and trouble in between, each with a line before and two after.
        let n = lines.len();
        let mut keep = vec![false; n];
        let (head, tail) = (l.head.min(n), n - l.tail.min(n));
        keep[..head].fill(true);
        keep[tail..].fill(true);
        let found: Vec<usize> = (head..tail.max(head)).filter(|&i| trouble(&lines[i])).collect();
        let mut budget = l.trouble;
        let mark = |keep: &mut Vec<bool>, i: usize, budget: &mut usize| {
            let around = i.saturating_sub(1).max(head)..(i + 3).min(tail);
            for k in keep[around].iter_mut().filter(|k| !**k) {
                if *budget > 0 {
                    *k = true;
                    *budget -= 1;
                }
            }
        };
        // Half from the first trouble, half from the last: the cause and the result.
        let mut early = l.trouble / 2;
        for &i in &found {
            mark(&mut keep, i, &mut early);
        }
        budget -= l.trouble / 2 - early;
        for &i in found.iter().rev() {
            mark(&mut keep, i, &mut budget);
        }

        let name = format!("{:016x}.txt", hash(&whole));
        let path = self.dir.join(name);
        let mut out: Vec<String> = Vec::new();
        let (mut shown, mut gap) = (0, 0);
        for (line, kept) in lines.iter().zip(&keep) {
            if *kept {
                if gap > 0 {
                    out.push(format!("[norepeat: {gap} lines left out]"));
                    gap = 0;
                }
                out.push(narrow(line, l.wide));
                shown += 1;
            } else {
                gap += 1;
            }
        }
        out.push(format!(
            "[norepeat: {shown} of {n} lines are shown: the start, the end, and lines that look like errors or \
             warnings. Lines and long line middles that were left out are marked. The whole output is in {}. \
             To see more, use Read with offset and limit, or Grep, on that file.]",
            path.display()
        ));
        let short = out.join("\n");
        if !fits(&short) || short.len() >= whole.len() {
            return cleaned;
        }
        // Nothing is cut without a copy to go back to.
        if self.write && (fs::create_dir_all(&self.dir).is_err() || fs::write(&path, &whole).is_err()) {
            return cleaned;
        }
        Some(short)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dry() -> Shrink {
        Shrink {
            dir: PathBuf::from("/data/full"),
            write: false,
            limits: Limits::default(),
        }
    }

    #[test]
    fn cleans_what_a_terminal_would_hide() {
        let text = "\u{1b}[32mok\u{1b}[0m  \r\n 10%\r 50%\r100%\n\n\n\nsame\nsame\nsame\nsame\nsame\nend\n";
        assert_eq!(
            clean(text),
            [
                "ok",
                "100%",
                "",
                "same",
                "[norepeat: the line above came 4 more times]",
                "end"
            ]
        );
        // Two or three of the same line stay as they are.
        assert_eq!(clean("a\na\na\nb"), ["a", "a", "a", "b"]);
    }

    #[test]
    fn small_output_is_left_alone() {
        let text = (0..70)
            .map(|i| format!("line {i} of something\n"))
            .collect::<String>();
        assert_eq!(dry().apply("cargo build", &text), None);
        assert_eq!(dry().apply("cargo build", "short"), None);
    }

    #[test]
    fn noise_alone_is_removed_without_a_file() {
        let text = (0..60)
            .map(|i| format!("\u{1b}[2K\u{1b}[1G\u{1b}[36mstep\u{1b}[0m {i}  \u{1b}[90m(cached)\u{1b}[0m\n"))
            .collect::<String>();
        let out = dry().apply("npm install", &text).unwrap();
        assert!(out.starts_with("step 0  (cached)\nstep 1"));
        assert!(!out.contains("norepeat"));
    }

    #[test]
    fn large_output_keeps_the_ends_and_the_trouble() {
        let mut text = String::new();
        for i in 0..2000 {
            text += &match i {
                700 => "src/a.rs:10: error[E0308]: mismatched types\n".to_string(),
                701 => "  expected u32\n".to_string(),
                _ => format!("Compiling crate-number-{i} v1.0.{i}\n"),
            };
        }
        let out = dry().apply("cd app && cargo build 2>&1", &text).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "Compiling crate-number-0 v1.0.0");
        assert_eq!(lines[24], "Compiling crate-number-24 v1.0.24");
        assert_eq!(lines[25], "[norepeat: 674 lines left out]");
        assert_eq!(lines[26], "Compiling crate-number-699 v1.0.699");
        assert_eq!(lines[27], "src/a.rs:10: error[E0308]: mismatched types");
        assert_eq!(lines[28], "  expected u32");
        assert_eq!(lines[29], "Compiling crate-number-702 v1.0.702");
        assert_eq!(lines[30], "[norepeat: 1272 lines left out]");
        assert_eq!(lines[lines.len() - 2], "Compiling crate-number-1999 v1.0.1999");
        assert!(lines[lines.len() - 1].starts_with("[norepeat: 54 of 2000 lines are shown"));
        assert!(lines[lines.len() - 1].contains("full"));
        assert!(out.len() < text.len() / 10);
    }

    #[test]
    fn trouble_everywhere_keeps_the_first_and_the_last() {
        let text = (0..1000)
            .map(|i| format!("warning: thing {i} is deprecated, use other thing\n"))
            .collect::<String>();
        let out = dry().apply("make", &text).unwrap();
        // 25 at each end and 30 from the middle, half early and half late.
        assert!(out.contains("thing 39 is"));
        assert!(!out.contains("thing 40 is"));
        assert!(!out.contains("thing 959 is"));
        assert!(out.contains("thing 960 is"));
        assert!(out.contains("[norepeat: 80 of 1000 lines are shown"));
    }

    #[test]
    fn long_lines_lose_their_middle() {
        let wide = format!("{{\"data\":\"{}\"}}", "x".repeat(50_000));
        let text = format!(
            "{}\n{wide}\n",
            "row\n".repeat(200).replace("row", "one row of a table")
        );
        let out = dry().apply("node dump.js", &text).unwrap();
        assert!(out.contains("more characters]"));
        assert!(out.len() < 6000);
        // A cut never lands inside a character.
        let text = format!("{}\n{}\n", "é".repeat(30_000), "plain line\n".repeat(200));
        assert!(dry().apply("node dump.js", &text).is_some());
    }

    #[test]
    fn output_that_was_asked_for_as_content_stays_whole() {
        let text = (0..3000)
            .map(|i| format!("const value{i} = {i};\n"))
            .collect::<String>();
        for c in [
            "cat src/a.js",
            "cd app && cat src/a.js",
            "git diff HEAD~1",
            "git --no-pager show abc",
            "Get-Content a.js",
            "cargo test 2>&1 | tail -3000",
            "cat a.js | grep value",
            "cd src; ls -R",
            "git --no-pager log --oneline",
            "npm test 2>&1 | Select-Object -Last 3000",
            "sed -n 1,3000p a.js",
            "type a.js",
            "/usr/bin/head -3000 a.js",
        ] {
            assert_eq!(dry().apply(c, &text), None, "{c}");
        }
        for c in [
            "cargo test",
            "git fetch --all",
            "cat list.txt | xargs npm install",
            "npm test; echo done",
        ] {
            assert!(dry().apply(c, &text).is_some(), "{c}");
        }
        // Reading from a stored output is never cut again.
        assert_eq!(dry().apply("grep -n value /data/full/00.txt", &text), None);
        assert_eq!(dry().apply("rg value \\data\\full\\00.txt", &text), None);
    }

    #[test]
    fn the_whole_output_is_written_before_anything_is_cut() {
        let dir = std::env::temp_dir().join(format!("norepeat-shrink-{}", std::process::id()));
        let s = Shrink {
            dir: dir.clone(),
            write: true,
            limits: Limits::default(),
        };
        let text = (0..500)
            .map(|i| format!("\u{1b}[1mtest {i}\u{1b}[0m ... ok\n"))
            .collect::<String>();
        let out = s.apply("cargo test", &text).unwrap();
        let file = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
        assert!(out.contains(&file.display().to_string()));
        let stored = fs::read_to_string(&file).unwrap();
        assert_eq!(stored.lines().count(), 500);
        assert_eq!(stored.lines().nth(250), Some("test 250 ... ok"));
        // The same output again goes to the same file.
        assert_eq!(s.apply("cargo test", &text), Some(out));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        // Where the file can't be written, nothing is cut: only the noise goes.
        let s = Shrink {
            dir: file.join("under-a-file"),
            ..s
        };
        let out = s.apply("cargo test", &text).unwrap();
        assert_eq!(out.lines().count(), 500);
        let _ = fs::remove_dir_all(&dir);
    }
}
