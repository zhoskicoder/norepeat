//! Makes large command output smaller without losing it.
//!
//! A build, a test run or an install prints thousands of lines, and all of them stay in the
//! chat for every later turn. Here the noise goes first (colour codes, progress bars that
//! redraw one line, the same line over and over). If the output is still large, long runs of
//! lines that only differ in a name or a number become a few examples. If that isn't enough,
//! the start, the end and the lines that look like trouble are kept. Whenever something is left
//! out, the whole output is written to a file that the model can read from.

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

/// A smaller version has to save at least this much, or the output is left as it is.
const MIN_SAVED: usize = 1000;
/// The same line this many times in a row becomes one line and a count.
const MIN_RUN: usize = 4;

/// This many lines of one shape in a row are shown as the first two and the last.
const MIN_ALIKE: usize = 8;
/// Trouble is shown with up to this many indented lines that follow it.
const DETAIL: usize = 8;

/// Words that mark a line worth keeping from the middle of a long output.
const TROUBLE: [&str; 21] = [
    "error",
    "warning",
    "fail",
    "failed",
    "failure",
    "panic",
    "exception",
    "traceback",
    "fatal",
    "denied",
    "not found",
    "cannot",
    "unable to",
    "undefined",
    "unresolved",
    "assert",
    "timeout",
    "timed out",
    "aborted",
    "killed",
    "segmentation",
];
/// What test programs put in front of a test that failed.
const FAILED: [&str; 5] = ["✗", "✕", "✘", "✖", "×"];
/// Words that say how something went, so lines with different ones are not alike.
const STATUS: [&str; 9] = [
    "ok", "pass", "passed", "skip", "skipped", "ignored", "todo", "xfail", "xpass",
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

/// Programs that only build or test. Most of what they print is progress, so their output counts
/// as large from half as much on.
const BUILDERS: [&str; 24] = [
    "rustc",
    "jest",
    "vitest",
    "mocha",
    "ava",
    "playwright",
    "cypress",
    "tsc",
    "eslint",
    "vite",
    "webpack",
    "pytest",
    "tox",
    "nox",
    "make",
    "cmake",
    "ctest",
    "ninja",
    "gradle",
    "gradlew",
    "mvn",
    "mvnw",
    "msbuild",
    "rake",
];
/// Programs that do so with some of their commands. With others they print what was asked for,
/// such as the log of a container or the table a script makes.
const MANAGERS: [&str; 17] = [
    "cargo",
    "npm",
    "pnpm",
    "yarn",
    "bun",
    "deno",
    "pip",
    "pip3",
    "uv",
    "poetry",
    "pipenv",
    "go",
    "dotnet",
    "docker",
    "docker-compose",
    "bundle",
    "composer",
];
/// Those commands, also as a part of a script's name such as `test:unit`.
const WORK: [&str; 39] = [
    "build",
    "buildx",
    "b",
    "test",
    "tests",
    "t",
    "nextest",
    "bench",
    "e2e",
    "coverage",
    "install",
    "i",
    "ci",
    "add",
    "remove",
    "uninstall",
    "update",
    "upgrade",
    "sync",
    "lock",
    "restore",
    "download",
    "get",
    "pull",
    "push",
    "up",
    "check",
    "clippy",
    "lint",
    "vet",
    "typecheck",
    "compile",
    "package",
    "pack",
    "publish",
    "generate",
    "doc",
    "clean",
    "verify",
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

pub(crate) fn hash(s: &str) -> u64 {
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
    let start = l.trim_start();
    if start.starts_with("not ok") || FAILED.iter().any(|mark| start.starts_with(mark)) {
        return true;
    }
    TROUBLE.iter().any(|w| {
        l.match_indices(w).any(|(i, _)| {
            let (before, after) = (&l[..i], &l[i + w.len()..]);
            // `failover` is no failure.
            let letter = |c: Option<char>| c.is_some_and(char::is_alphabetic);
            if *w == "fail" && (letter(before.chars().last()) || letter(after.chars().next())) {
                return false;
            }
            // `12 passed; 0 failed` and `Errors: 0` are good news.
            let count = before.trim_end().rsplit(|c: char| !c.is_alphanumeric()).next();
            let after = after.trim_start_matches('s').trim_start_matches([':', '=', ' ']);
            let none = after.strip_prefix('0').is_some_and(|rest| {
                let next = rest.trim_start().chars().next();
                !rest.starts_with('.') && !letter(next) && !next.is_some_and(|c| c.is_ascii_digit())
            });
            !none && !matches!(count, Some("0" | "no" | "without"))
        })
    })
}

/// What a line looks like without its names and numbers: every word that holds a digit is left
/// open, and in what a build prints, the words between the first and the last are too, unless
/// they say how it went. So `test a::b ... ok` and `test c::d ... ok` look alike, and so do
/// `Compiling a v1.0` and `Compiling b v0.3`. Anything else has to be the same word for word.
fn shape(line: &str, build: bool) -> Option<String> {
    if trouble(line) {
        return None;
    }
    let digit = |w: &str| w.contains(|c: char| c.is_ascii_digit());
    let words: Vec<&str> = line.split_whitespace().collect();
    // Rows that start with a number are data, unless a build prints them.
    if words.len() < 3 || (!build && digit(words[0])) {
        return None;
    }
    let mut out = (line.len() - line.trim_start().len()).to_string();
    for (i, w) in words.iter().enumerate() {
        let core = w.trim_matches(|c: char| !c.is_alphanumeric());
        let caps = core.len() > 1 && core.chars().all(|c| c.is_ascii_uppercase());
        let says = caps || STATUS.contains(&core.to_lowercase().as_str());
        out.push(' ');
        out += match () {
            // The status of a web request.
            _ if core.len() == 3 && core.starts_with(['4', '5']) && core.parse::<u16>().is_ok() => &core[..1],
            _ if digit(w) => "#",
            _ if !build || i == 0 || i + 1 == words.len() || says => w,
            _ => "*",
        };
    }
    Some(out)
}

/// Long runs of lines that look alike, as the first two, a note and the last. The notes stand
/// in for that many lines, which is returned with them.
fn fold(lines: &[String], build: bool) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let like = shape(&lines[i], build);
        let n = match like {
            Some(_) => lines[i..].iter().take_while(|l| shape(l, build) == like).count(),
            None => 1,
        };
        if n < MIN_ALIKE {
            out.extend(lines[i..i + n].iter().map(|l| (l.clone(), 1)));
        } else {
            out.extend(lines[i..i + 2].iter().map(|l| (l.clone(), 1)));
            out.push((format!("[norepeat: {} more lines like these]", n - 3), n - 3));
            out.push((lines[i + n - 1].clone(), 1));
        }
        i += n;
    }
    out
}

/// Whether a program builds, tests or installs something when it is started with these words.
fn builds(first: &str, words: &[String]) -> bool {
    let name = |w: &str| {
        let w = w.trim_matches(['"', '\'']);
        w.rsplit(['/', '\\']).next().unwrap_or(w).to_string()
    };
    // The same question for the program that this one starts.
    let next = |from: usize| {
        words
            .get(from)
            .is_some_and(|w| builds(&name(w), &words[from + 1..]))
    };
    // Some options are followed by a folder or a name.
    let takes = |w: &str| {
        matches!(
            w,
            "-c" | "-p"
                | "-w"
                | "-f"
                | "--prefix"
                | "--cwd"
                | "--filter"
                | "--workspace"
                | "--directory"
                | "--project"
        )
    };
    let word = |from: usize| {
        (from..words.len())
            .find(|&i| !words[i].starts_with(['-', '+']) && (i == from || !takes(&words[i - 1])))
    };
    let Some(at) = word(0) else {
        // Without more words, these two install.
        return BUILDERS.contains(&first) || matches!(first, "yarn" | "bundle");
    };
    let work = |w: &str| {
        let mut parts = w.split([':', '-', '_']);
        WORK.contains(&w) || (!w.contains(['/', '.']) && parts.any(|p| p.len() > 1 && WORK.contains(&p)))
    };
    match first {
        "python" | "python3" | "py" => words[0] == "-m" && next(1),
        "npx" | "bunx" | "pnpx" | "uvx" => next(at),
        // `make run` starts what was built.
        _ if BUILDERS.contains(&first) => {
            !matches!(words[at].as_str(), "run" | "serve" | "start") || first == "vitest"
        }
        _ if MANAGERS.contains(&first) => match words[at].as_str() {
            "run" | "exec" | "x" | "dlx" | "task"
                if !matches!(first, "cargo" | "go" | "dotnet" | "docker") =>
            {
                word(at + 1).is_some_and(|i| work(&words[i]) || next(i))
            }
            "compose" | "image" | "mod" => word(at + 1).is_some_and(|i| WORK.contains(&words[i].as_str())),
            w => work(w) || next(at),
        },
        _ => false,
    }
}

/// The words of the program that writes the output: the last command of the line, and the last
/// stage of a pipe. `cargo test | tail -50` was cut to size by the model itself.
fn program(command: &str) -> (String, Vec<String>) {
    let c = command.to_lowercase();
    // The last command of the line decides what comes out; `cd x && cat y` prints a file.
    let last = c
        .split("&&")
        .flat_map(|p| p.split(';'))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .last()
        .unwrap_or("");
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
        .trim_end_matches(".exe")
        .trim_end_matches(".cmd");
    (first.to_string(), words.map(str::to_string).collect())
}

/// Whether the command prints something the model asked to see whole: a file, a diff, a
/// listing, search results.
pub fn reads(command: &str) -> bool {
    let (first, words) = program(command);
    if first == "git" || first == "gh" {
        // `gh pr view` prints a text somebody wrote, and `gh run view --log` a log.
        let mut subs = words.iter().filter(|w| !w.starts_with('-')).map(String::as_str);
        return match subs.next().unwrap_or("") {
            "diff" | "show" | "blame" | "log" | "status" | "ls-files" | "grep" | "branch" => first == "git",
            "pr" | "issue" | "api" | "release" => first == "gh",
            _ => false,
        };
    }
    READERS.contains(&first.as_str())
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
        let (first, words) = program(command);
        let build = builds(&first, &words);
        let (max_lines, max_chars) = match build {
            true => (l.lines / 2, l.chars / 2),
            false => (l.lines, l.chars),
        };
        let lines = clean(text);
        let whole = lines.join("\n");
        let fits = |s: &String| s.len() + MIN_SAVED <= text.len();
        let cleaned = Some(whole.clone()).filter(fits);
        if lines.len() <= max_lines && whole.len() <= max_chars {
            return cleaned;
        }

        // Alike lines first. Often that is all it takes.
        let total = lines.len();
        let (lines, stand_for): (Vec<String>, Vec<usize>) = fold(&lines, build).into_iter().unzip();
        let short: usize = lines.iter().map(|s| s.len() + 1).sum();
        let all = lines.len() <= l.lines && short <= l.chars;

        // The start, the end, and trouble in between, with a line before it and what follows.
        let n = lines.len();
        let mut keep = vec![false; n];
        let (head, tail) = match all {
            true => (n, n),
            false => (l.head.min(n), n - l.tail.min(n)),
        };
        keep[..head].fill(true);
        keep[tail..].fill(true);
        let found: Vec<usize> = (head..tail.max(head)).filter(|&i| trouble(&lines[i])).collect();
        let mut budget = l.trouble;
        let mark = |keep: &mut Vec<bool>, i: usize, budget: &mut usize| {
            // A compiler or a stack trace explains itself in indented lines.
            let detail = |line: &String| line.starts_with([' ', '\t', '|', '>']);
            let more = lines[i + 1..tail]
                .iter()
                .take(DETAIL)
                .take_while(|l| detail(l))
                .count();
            let around = i.saturating_sub(1).max(head)..(i + 1 + more.max(2)).min(tail);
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
        for ((line, kept), count) in lines.iter().zip(&keep).zip(&stand_for) {
            if *kept && *count > 1 {
                if gap > 0 {
                    out.push(format!("[norepeat: {gap} lines left out]"));
                    gap = 0;
                }
                out.push(line.clone());
            } else if *kept {
                if gap > 0 {
                    out.push(format!("[norepeat: {gap} lines left out]"));
                    gap = 0;
                }
                out.push(narrow(line, l.wide));
                shown += 1;
            } else {
                gap += count;
            }
        }
        if gap > 0 {
            out.push(format!("[norepeat: {gap} lines left out]"));
        }
        let what = match all {
            true => "Only lines that look like their neighbours were left out.",
            false => "The start, the end, and lines that look like errors or warnings.",
        };
        out.push(format!(
            "[norepeat: {shown} of {total} lines are shown. {what} The whole output is in {}. To see more, use \
             Read with offset and limit, or Grep, on that file.]",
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
        assert_eq!(dry().apply("node app.js", &text), None);
        assert_eq!(dry().apply("node app.js", "short"), None);
        // The output of a build is large sooner.
        assert!(dry().apply("cargo build", &text).is_some());
        assert_eq!(dry().apply("cargo build", &text[..1200]), None);
    }

    #[test]
    fn noise_alone_is_removed_without_a_file() {
        let text = (0..60)
            .map(|i| format!("\u{1b}[2K\u{1b}[1G\u{1b}[36mstep\u{1b}[0m {i}  \u{1b}[90m(cached)\u{1b}[0m\n"))
            .collect::<String>();
        let out = dry().apply("node app.js", &text).unwrap();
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
                _ => format!("{} {i} went by\n", ["fox", "owl", "cat"][i % 3]),
            };
        }
        let out = dry().apply("cd app && cargo build 2>&1", &text).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "fox 0 went by");
        assert_eq!(lines[24], "fox 24 went by");
        assert_eq!(lines[25], "[norepeat: 674 lines left out]");
        assert_eq!(lines[26], "fox 699 went by");
        assert_eq!(lines[27], "src/a.rs:10: error[E0308]: mismatched types");
        assert_eq!(lines[28], "  expected u32");
        assert_eq!(lines[29], "fox 702 went by");
        assert_eq!(lines[30], "[norepeat: 1272 lines left out]");
        assert_eq!(lines[lines.len() - 2], "owl 1999 went by");
        assert!(lines[lines.len() - 1].starts_with("[norepeat: 54 of 2000 lines are shown"));
        assert!(lines[lines.len() - 1].contains("full"));
        assert!(out.len() < text.len() / 10);
    }

    #[test]
    fn lines_that_look_alike_become_a_few_examples() {
        let mut text = String::from("\u{1b}[1mBuilding\u{1b}[0m app\n");
        for i in 0..300 {
            text += &format!("   Compiling crate-{i} v1.0.{i}\n");
        }
        text +=
            "warning: unused variable: `x`\n --> src/main.rs:3:9\n  |\n3 |     let x = 1;\n  |         ^\n";
        for i in 0..40 {
            text += &format!("test group{}::case_{i} ... ok\n", i % 5);
        }
        text += "test result: ok. 40 passed; 0 failed\n";
        let out = dry().apply("cargo test", &text).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(
            lines[..lines.len() - 1],
            [
                "Building app",
                "   Compiling crate-0 v1.0.0",
                "   Compiling crate-1 v1.0.1",
                "[norepeat: 297 more lines like these]",
                "   Compiling crate-299 v1.0.299",
                "warning: unused variable: `x`",
                " --> src/main.rs:3:9",
                "  |",
                "3 |     let x = 1;",
                "  |         ^",
                "test group0::case_0 ... ok",
                "test group1::case_1 ... ok",
                "[norepeat: 37 more lines like these]",
                "test group4::case_39 ... ok",
                "test result: ok. 40 passed; 0 failed"
            ]
        );
        assert!(
            lines[lines.len() - 1].starts_with("[norepeat: 13 of 347 lines are shown. Only lines that look")
        );
        // A failure among them is never folded away.
        let text = text.replace("case_20 ... ok", "case_20 ... FAILED");
        assert!(dry()
            .apply("cargo test", &text)
            .unwrap()
            .contains("case_20 ... FAILED"));
        // Rows of data are not progress.
        let rows = (0..400)
            .map(|i| format!("{i} some thing {}\n", i * 7))
            .collect::<String>();
        let out = dry().apply("node report.js", &rows).unwrap();
        assert!(out.contains("\n24 some thing 168\n[norepeat: 350 lines left out]\n375 some"));
    }

    #[test]
    fn a_different_result_is_never_called_alike() {
        // Go prints the results of subtests one after the other.
        let case = |i: usize| match i {
            17 | 31 => format!("    --- FAIL: TestMany/case_{i} (0.00s)\n"),
            40 => format!("    --- SKIP: TestMany/case_{i} (0.00s)\n"),
            _ => format!("    --- PASS: TestMany/case_{i} (0.00s)\n"),
        };
        let text = (1..=120).map(case).collect::<String>();
        let out = dry().apply("go test -v ./...", &text).unwrap();
        for i in [17, 31, 40] {
            assert!(out.contains(&format!("case_{i} ")), "{out}");
        }
        assert!(out.lines().count() <= 20, "{out}");
        // Something else says it in its own way.
        for odd in [
            "not ok 60 - adds numbers up",
            "  ✕ 60 adds numbers up (5 ms)",
            "GET /page/60 took 5ms status 503",
        ] {
            let plain = if odd.starts_with("GET") {
                "GET /page/5 took 4ms status 200"
            } else {
                "ok 5 - adds numbers up (5 ms)"
            };
            let number = |i: usize| plain.replacen('5', &i.to_string(), 1) + "\n";
            let text = (1..60).map(number).collect::<String>()
                + odd
                + "\n"
                + &(61..120).map(number).collect::<String>();
            let out = dry().apply("npm test", &text).unwrap();
            assert!(out.contains(odd) && out.lines().count() < 20, "{out}");
        }
    }

    #[test]
    fn trouble_is_told_from_good_news() {
        for bad in [
            "FAIL src/a.test.js",
            "1 failed, 3 passed",
            "Errors: 10",
            "error: 0x80070005",
            "errors: 0.5%",
            "  × renders",
            "TypeError: x is undefined",
            "request timed out",
        ] {
            assert!(trouble(bad), "{bad}");
        }
        for good in [
            "12 passed; 0 failed; 0 ignored",
            "Errors: 0",
            "# fail 0",
            "0 Warning(s), 0 Error(s)",
            "using failover server",
            "no errors found",
        ] {
            assert!(!trouble(good), "{good}");
        }
    }

    #[test]
    fn only_building_testing_and_installing_count_as_such() {
        let is = |c: &str| {
            let (first, words) = program(c);
            builds(&first, &words)
        };
        for yes in [
            "cargo test --lib",
            "cargo +nightly build",
            "cd web && npm run build",
            "npm --prefix web run test:unit",
            "npm ci",
            "yarn",
            "pnpm -r lint",
            "npx vitest run",
            "npx --yes playwright test",
            "uv run pytest -q",
            "uv run python -m pytest",
            "python -m pip install x",
            "go test -v ./...",
            "go mod download",
            "docker build .",
            "docker compose up -d",
            "make -j8",
            "./gradlew assemble",
        ] {
            assert!(is(yes), "{yes}");
        }
        for no in [
            "docker exec db psql -c 'select * from accounts'",
            "docker logs test-web",
            "docker compose logs",
            "docker ps",
            "uv run report.py",
            "uv run update_prices.py",
            "npx tsx build/x.ts",
            "bun x.ts",
            "cargo run",
            "cargo tree",
            "go run ./cmd/test",
            "npm start",
            "npm ls",
            "pip list",
            "python report.py",
            "make run",
            "node build.js",
        ] {
            assert!(!is(no), "{no}");
        }
    }

    #[test]
    fn tables_and_logs_are_not_thinned_out() {
        let row = |i: i32| {
            format!(
                "acct_{i:03}   customer{i}   {}\n",
                if i == 20 { -999_999 } else { i * 10 }
            )
        };
        let table = (1..=45).map(row).collect::<String>();
        let log = |i: i32| {
            format!(
                "10:00:{i:02} web GET /a {} 3ms\n",
                if i == 30 { 500 } else { 200 }
            )
        };
        let log = (1..=45).map(log).collect::<String>();
        for (command, text) in [
            ("docker exec db psql -c 'select * from accounts'", &table),
            ("uv run report.py", &table),
            ("docker logs web", &log),
        ] {
            assert_eq!(dry().apply(command, text), None, "{command}");
        }
        // Names that differ are not numbers, so a long list of them is not folded either.
        let names = ('a'..='z').flat_map(|a| ('a'..='e').map(move |b| format!("user {a}{b} active\n")));
        let out = dry()
            .apply("node list.js", &names.collect::<String>())
            .unwrap_or_default();
        assert!(!out.contains("more lines like these"), "{out}");
    }

    #[test]
    fn an_error_keeps_the_lines_that_explain_it() {
        let filler = |n: usize| {
            (0..n)
                .map(|i| format!("{} {i}\n", ["a", "b"][i % 2]))
                .collect::<String>()
        };
        let error = "TypeError: x is not a function\n    at one (a.js:1)\n    at two (b.js:2)\n    at three (c.js:3)\n    at four (d.js:4)\n";
        let out = dry()
            .apply("node x.js", &(filler(400) + error + &filler(400)))
            .unwrap();
        assert!(out.contains(error), "{out}");
        assert!(!trouble("12 passed, 0 failed, 0 errors"));
        assert!(!trouble("finished without errors"));
        assert!(trouble("12 passed, 10 failed") && trouble("0 warnings, 1 error"));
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
            "gh pr view 12 --comments",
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
            "gh run view 12 --log",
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
