//! What the latest chats on this computer used: tools, connectors, skills.
//!
//! Every chat starts with descriptions of everything that is installed, and every turn sends
//! them again. The plugin's module (`hooks/register.js`) makes that start smaller, and asks
//! `norepeat start` what is safe to put out of the way. The answer comes from the session logs
//! and only holds names.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::hook::folder;

/// The newest chats that count, and how old they may be.
const CHATS: usize = 60;
const DAYS: u64 = 30;
/// With fewer chats than this, nothing is put away.
const ENOUGH: usize = 10;
/// A tool used in this share of the chats stays in front: one in ten.
const OFTEN: usize = 10;
/// Turns a chat needs to say anything about what is used.
const TURNS: u64 = 3;
/// An answer is used again for this long. A different start means the cached one of the last
/// chat can't be used, so it should not change with every chat.
const FRESH: u64 = 24 * 3600;
/// When a chat starts, reading stops after this long. The rest is read next time.
const PATIENCE: Duration = Duration::from_secs(4);

/// What one chat used, and how far its logs were read.
#[derive(Debug, Default, Clone, PartialEq)]
struct Chat {
    time: u64,
    turns: u64,
    tools: BTreeSet<String>,
    listed: BTreeSet<String>,
    used: BTreeSet<String>,
    /// Bytes read so far, by file name.
    read: BTreeMap<String, u64>,
}

/// What stays in front and what is put away.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Plan {
    pub chats: usize,
    /// Tools used often enough to keep their full description in every chat.
    pub front: BTreeSet<String>,
    /// Connectors that were used at all, as the beginning of their tools' names.
    pub servers: BTreeSet<String>,
    /// Skills that were listed again and again and never used.
    pub idle: BTreeSet<String>,
    /// Connectors the person always wants in front, with all their tools.
    pub kept: BTreeSet<String>,
}

fn names(v: &Value) -> BTreeSet<String> {
    let list = v.as_array().into_iter().flatten();
    list.filter_map(|n| Some(n.as_str()?.to_string())).collect()
}

impl Chat {
    fn to_json(&self) -> Value {
        json!({ "time": self.time, "turns": self.turns, "tools": self.tools, "listed": self.listed,
                "used": self.used, "read": self.read })
    }

    fn from_json(v: &Value) -> Chat {
        let read = v["read"].as_object().into_iter().flatten();
        Chat {
            time: v["time"].as_u64().unwrap_or(0),
            turns: v["turns"].as_u64().unwrap_or(0),
            tools: names(&v["tools"]),
            listed: names(&v["listed"]),
            used: names(&v["used"]),
            read: read.filter_map(|(k, n)| Some((k.clone(), n.as_u64()?))).collect(),
        }
    }

    /// Takes in one line of a log.
    fn line(&mut self, raw: &[u8]) {
        let has = |needle: &[u8]| raw.windows(needle.len()).any(|w| w == needle);
        if has(b"<command-name>") {
            let text = String::from_utf8_lossy(raw);
            for part in text.split("<command-name>").skip(1) {
                let name = part.split('<').next().unwrap_or("").trim_start_matches('/');
                if !name.is_empty() && name.len() < 100 {
                    self.used.insert(name.to_string());
                }
            }
        }
        if !has(b"\"tool_use\"") && !has(b"\"skill_listing\"") {
            return;
        }
        let Ok(v) = serde_json::from_slice::<Value>(raw) else {
            return;
        };
        if v["attachment"]["type"] == "skill_listing" {
            let a = &v["attachment"];
            self.listed.extend(names(&a["names"]));
            let text = a["content"].as_str().unwrap_or("");
            self.listed.extend(text.lines().filter_map(listed));
        }
        if v["type"] != "assistant" {
            return;
        }
        self.turns += 1;
        for c in v["message"]["content"].as_array().into_iter().flatten() {
            if c["type"] != "tool_use" {
                continue;
            }
            let name = c["name"].as_str().unwrap_or("");
            self.tools.insert(name.to_string());
            if let Some(s) = c["input"]["skill"].as_str().filter(|_| name == "Skill") {
                self.used.insert(s.trim_start_matches('/').to_string());
            }
        }
    }

    /// Reads what was added to a log since last time.
    /// `key` is the log's name within the chat.
    fn file(&mut self, key: &str, path: &Path, until: Instant) -> Option<()> {
        let from = self.read.get(key).copied().unwrap_or(0);
        let mut f = File::open(path).ok()?;
        if f.metadata().ok()?.len() <= from {
            return Some(());
        }
        f.seek(SeekFrom::Start(from)).ok()?;
        let mut r = BufReader::with_capacity(1 << 20, f);
        let (mut at, mut raw) = (from, Vec::new());
        while r.read_until(b'\n', &mut raw).ok()? > 0 && raw.ends_with(b"\n") {
            at += raw.len() as u64;
            self.line(&raw);
            raw.clear();
            if Instant::now() > until {
                break;
            }
        }
        self.read.insert(key.to_string(), at);
        Some(())
    }
}

/// The name in a line of the skill list: `- name: what it does`.
fn listed(line: &str) -> Option<String> {
    let rest = line.strip_prefix("- ")?;
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || "_.:-".contains(c)))
        .unwrap_or(rest.len());
    let name = rest[..end].trim_end_matches(':');
    let after = &rest[name.len()..];
    let ok = after.is_empty() || after.starts_with(':') || after.starts_with(" (");
    (!name.is_empty() && ok).then(|| name.to_string())
}

/// The connector part of a tool's name: `mcp__files__read` gives `mcp__files__`.
fn server(tool: &str) -> Option<String> {
    let rest = tool.strip_prefix("mcp__")?;
    Some(format!("mcp__{}__", rest.split_once("__")?.0))
}

/// How a connector's tools spell its name: `claude.ai Docs` gives `mcp__claude_ai_Docs__`.
fn connector(title: &str) -> String {
    let ok = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    let name: String = title
        .trim()
        .chars()
        .map(|c| if ok(c) { c } else { '_' })
        .collect();
    format!("mcp__{name}__")
}

/// The same without repeated underscores, which some names lose on the way and some don't.
fn plain(of: &str) -> String {
    let mut out = String::new();
    for c in of.chars() {
        if c != '_' || !out.ends_with('_') {
            out.push(c);
        }
    }
    out
}

fn plan(chats: &[&Chat]) -> Plan {
    let chats: Vec<_> = chats.iter().filter(|c| c.turns >= TURNS).collect();
    let mut tools: HashMap<&str, usize> = HashMap::new();
    let mut listed: HashMap<&str, usize> = HashMap::new();
    for c in &chats {
        c.tools.iter().for_each(|t| *tools.entry(t).or_default() += 1);
        c.listed.iter().for_each(|s| *listed.entry(s).or_default() += 1);
    }
    let used = |s: &str| {
        // `/pdf` starts the skill that is listed as `documents:pdf`.
        let short = s.rsplit(':').next().unwrap_or(s);
        chats.iter().any(|c| c.used.contains(s) || c.used.contains(short))
    };
    Plan {
        chats: chats.len(),
        servers: tools.keys().filter_map(|t| server(t)).collect(),
        front: tools
            .iter()
            .filter(|(_, n)| **n * OFTEN >= chats.len())
            .map(|(t, _)| t.to_string())
            .collect(),
        idle: listed
            .iter()
            .filter(|(s, n)| **n >= ENOUGH && !used(s))
            .map(|(s, _)| s.to_string())
            .collect(),
        kept: BTreeSet::new(),
    }
}

fn seconds(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The newest chats' logs: when they were last written, the chat's id, and its files with those
/// of its helper agents.
fn newest(projects: &Path, now: u64) -> Vec<(u64, String, Vec<PathBuf>)> {
    let mut all = Vec::new();
    for project in fs::read_dir(projects).into_iter().flatten().flatten() {
        for e in fs::read_dir(project.path()).into_iter().flatten().flatten() {
            let path = e.path();
            if path.extension().is_some_and(|x| x == "jsonl") {
                let time = e.metadata().and_then(|m| m.modified()).map_or(0, seconds);
                all.push((time, path));
            }
        }
    }
    all.retain(|(time, _)| time + DAYS * 24 * 3600 > now);
    all.sort_by_key(|a| std::cmp::Reverse(a.0));
    // Some of them will turn out to have no turns.
    all.truncate(CHATS * 2);
    let with_helpers = |(time, path): (u64, PathBuf)| {
        let id = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
        let mut files = vec![path.clone()];
        logs(&path.with_extension("").join("subagents"), 4, &mut files);
        (time, id, files)
    };
    all.into_iter().map(with_helpers).collect()
}

/// The logs in a folder and the folders in it, where those of workflows are.
fn logs(dir: &Path, deep: usize, files: &mut Vec<PathBuf>) {
    for path in fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
    {
        if path.extension().is_some_and(|x| x == "jsonl") {
            files.push(path);
        } else if deep > 0 && path.is_dir() {
            logs(&path, deep - 1, files);
        }
    }
}

/// Reads what is new in the logs and decides again, or returns the last answer while it is
/// fresh. `None` if there are no logs. Without a folder for data, nothing is kept. Reading stops
/// after `patience`.
pub fn look(projects: &Path, data: Option<&Path>, now: SystemTime, patience: Duration) -> Option<Plan> {
    let now = seconds(now);
    let store = data.map(|d| d.join("start.json"));
    let old: Value = store
        .as_ref()
        .and_then(|s| fs::read(s).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let mut known: HashMap<String, Chat> = old["chats"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(id, c)| (id.clone(), Chat::from_json(c)))
        .collect();
    let at = old["at"].as_u64().unwrap_or(0);
    if old["done"] == true && at <= now && now < at + FRESH {
        return Some(plan(&known.values().collect::<Vec<_>>()));
    }

    let until = Instant::now() + patience;
    let mut chats: Vec<(String, Chat)> = Vec::new();
    let mut done = true;
    for (time, id, files) in newest(projects, now) {
        if chats.iter().filter(|c| c.1.turns >= TURNS).count() >= CHATS {
            break;
        }
        let mut chat = known.remove(&id).unwrap_or_default();
        chat.time = time;
        let project = files[0].parent().map(Path::to_path_buf).unwrap_or_default();
        for f in &files {
            if Instant::now() > until {
                done = false;
                break;
            }
            let name = f.strip_prefix(&project).unwrap_or(f).to_string_lossy();
            chat.file(&name, f, until);
        }
        chats.push((id, chat));
    }
    if chats.is_empty() {
        return None;
    }
    let keep: serde_json::Map<String, Value> =
        chats.iter().map(|(id, c)| (id.clone(), c.to_json())).collect();
    let new = json!({ "at": now, "done": done, "chats": keep });
    // Several chats can start at once; a half written file must not be read.
    if let (Some(data), Some(store)) = (data, store) {
        let part = data.join(format!("start-{}.part", std::process::id()));
        if fs::create_dir_all(data).is_ok() && fs::write(&part, new.to_string()).is_ok() {
            let _ = fs::rename(&part, &store);
        }
    }
    Some(plan(&chats.iter().map(|c| &c.1).collect::<Vec<_>>()))
}

fn off(var: &str) -> bool {
    std::env::var(var).is_ok_and(|v| matches!(v.trim(), "0" | "off" | "false"))
}

/// Names that the person always wants in front, from `NOREPEAT_KEEP`.
fn keep() -> Vec<String> {
    let v = std::env::var("NOREPEAT_KEEP").unwrap_or_default();
    let names = v.split(',').map(str::trim).filter(|n| !n.is_empty());
    names.map(str::to_string).collect()
}

/// Tools that stay in front whatever the logs say; the same list as in `hooks/register.js`.
const FRONT: &str = "Read Edit MultiEdit Write NotebookEdit Bash BashOutput KillShell PowerShell Grep Glob LS Agent \
    Skill ToolSearch AskUserQuestion EnterPlanMode ExitPlanMode StructuredOutput SubagentHandback SendUserMessage";
/// What a cut instruction keeps, what an old skill keeps, and how many skills stay whole: the
/// numbers in `hooks/start.js`.
const KEEP_INSTRUCTIONS: usize = 160;
const KEEP_SKILL: usize = 900;
const WHOLE_SKILLS: usize = 2;
const MANY: usize = 24;

/// All text in a value.
fn chars(v: &Value) -> usize {
    match v {
        Value::String(s) => s.len(),
        Value::Array(a) => a.iter().map(chars).sum(),
        Value::Object(o) => o.iter().map(|(k, v)| k.len() + chars(v)).sum(),
        _ => 1,
    }
}

impl Plan {
    fn stays(&self, tool: &str) -> bool {
        FRONT.split_whitespace().any(|f| f == tool)
            || tool.starts_with("Task")
            || tool.starts_with("Todo")
            || self.front.contains(tool)
            || server(tool).is_some_and(|of| self.kept.contains(&of))
    }

    /// How many characters of one entry of a log the module would have left out, for the
    /// report: of what a chat starts with, and of old skills that came again after compacting.
    pub fn spares(&self, a: &Value) -> (usize, usize) {
        let list = |k: &str| a[k].as_array().map(Vec::as_slice).unwrap_or_default();
        let kind = a["type"].as_str().unwrap_or("");
        if kind == "invoked_skills" {
            let sizes = list("skills").iter().map(|s| chars(&s["content"]));
            let old = sizes.skip(WHOLE_SKILLS).filter(|n| *n >= KEEP_SKILL * 2);
            return (0, old.map(|n| n - KEEP_SKILL - 150).sum());
        }
        if self.chats < ENOUGH {
            return (0, 0);
        }
        let spared = match kind {
            "prompt_snapshot" => {
                let tools = list("tools");
                let name = |t: &Value| t["name"].as_str().unwrap_or("").to_string();
                let search = tools.iter().any(|t| name(t) == "ToolSearch");
                let waits = tools.iter().filter(|t| search && !self.stays(&name(t)));
                waits.map(|t| chars(t).saturating_sub(name(t).len())).sum()
            }
            "deferred_tools_delta" => {
                let mut by: BTreeMap<String, (usize, usize)> = BTreeMap::new();
                for line in list("addedLines").iter().filter_map(Value::as_str) {
                    if let Some(s) = server(line) {
                        let c = by.entry(s).or_default();
                        *c = (c.0 + 1, c.1 + line.len() + 1);
                    }
                }
                let fold = |(of, (n, size)): (&String, &(usize, usize))| match *n {
                    0..3 => 0,
                    n if n > MANY && !self.servers.contains(of) => size.saturating_sub(700),
                    n => (n - 1) * of.len() - n,
                };
                by.iter().map(fold).sum()
            }
            "skill_listing" => {
                let idle = |l: &&str| listed(l).is_some_and(|n| self.idle.contains(&n));
                let lines = a["content"].as_str().unwrap_or("").lines().filter(idle);
                lines
                    .map(|l| l.len().saturating_sub(3 + listed(l).map_or(0, |n| n.len())))
                    .sum()
            }
            "mcp_instructions_delta" => {
                let used: BTreeSet<String> = self.servers.iter().map(|s| plain(s)).collect();
                let names = list("addedNames").iter().filter_map(Value::as_str);
                // What follows a heading of its own is never cut.
                let blocks = list("addedBlocks").iter().map(|b| b.as_str().unwrap_or(""));
                let sizes = blocks.map(|b| b.split("\n## ").next().map_or(0, str::len));
                let blocks = names.map(|n| plain(&connector(n))).zip(sizes);
                blocks
                    .filter(|(of, n)| *n > KEEP_INSTRUCTIONS * 3 && !used.contains(of))
                    .map(|(_, n)| n - KEEP_INSTRUCTIONS - 160)
                    .sum()
            }
            _ => 0,
        };
        (spared, 0)
    }

    /// The same, with what the person always wants in front.
    pub fn keeping(mut self, names: &[String]) -> Plan {
        for n in names {
            self.idle.remove(n);
            match server(n) {
                // One tool of a connector.
                Some(of) if *n != of => {
                    self.servers.insert(of);
                    self.front.insert(n.clone());
                }
                // A connector, by the beginning of its tools' names or by its own.
                _ if n.starts_with("mcp__") => {
                    self.kept.insert(format!("{}__", n.trim_end_matches('_')));
                }
                _ => {
                    self.kept.insert(connector(n));
                    self.front.insert(n.clone());
                }
            }
        }
        self.servers.extend(self.kept.iter().cloned());
        self
    }

    /// For the module.
    pub fn json(&self) -> Value {
        json!({ "ready": self.chats >= ENOUGH, "front": self.front, "kept": self.kept, "servers": self.servers, "idle": self.idle })
    }

    /// For a person.
    pub fn text(&self) -> String {
        if self.chats < ENOUGH {
            return format!(
                "Only {} chats in the last {DAYS} days. With {ENOUGH} or more, tools, skills and connectors that \
                 are never used get out of the way.\n",
                self.chats
            );
        }
        let list = |names: &BTreeSet<String>| match names.len() {
            0 => "  none\n".to_string(),
            _ => format!("  {}\n", names.iter().cloned().collect::<Vec<_>>().join(", ")),
        };
        let core = |n: &String| !n.starts_with("mcp__");
        let (own, theirs): (BTreeSet<_>, BTreeSet<_>) = self.front.iter().cloned().partition(core);
        format!(
            "From the last {} chats (at most {DAYS} days old).\n\n\
             Tools used in one chat of {OFTEN} or more, which stay in front:\n{}\n\
             Connector tools used that often:\n{}\n\
             Connectors used at all, which keep their instructions:\n{}\n\
             Skills never used, which are listed by name only:\n{}\n\
             Everything else waits behind Claude Code's own tool search and loads when it is needed.\n\
             To keep something in front: NOREPEAT_KEEP=name,name. To switch this off: NOREPEAT_START=off.\n",
            self.chats,
            list(&own),
            list(&theirs),
            list(&self.servers),
            list(&self.idle),
        )
    }
}

/// `norepeat start`, with `--show` for a person.
pub fn run(show: bool) -> Option<String> {
    let claude = crate::hook::claude_dir()?;
    let data = folder("NOREPEAT_DATA")
        .or_else(|| folder("CLAUDE_PLUGIN_DATA"))
        .or_else(|| {
            crate::hook::data_dirs()
                .into_iter()
                .find(|d| d.join("start.json").is_file())
        })
        .unwrap_or_else(|| claude.join("norepeat"));
    let stop = std::env::var_os("NOREPEAT_OFF").is_some_and(|v| !v.is_empty() && v != "0");
    if !show && (stop || off("NOREPEAT_START")) {
        return Some(json!({ "off": true }).to_string());
    }
    let plan = look(&claude.join("projects"), Some(&data), SystemTime::now(), PATIENCE);
    let plan = plan.unwrap_or_default().keeping(&keep());
    Some(if show {
        plan.text()
    } else {
        plan.json().to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn names_in_the_skill_list() {
        for (line, name) in [
            ("- pdf: reads a PDF", Some("pdf")),
            ("- tools:pdf: reads a PDF", Some("tools:pdf")),
            ("- tools:pdf (pdf): reads a PDF", Some("tools:pdf")),
            ("- pdf", Some("pdf")),
            ("- use it when: never", None),
            ("pdf: x", None),
        ] {
            assert_eq!(listed(line).as_deref(), name, "{line}");
        }
    }

    #[test]
    fn rare_tools_and_unused_skills_are_put_away() {
        let chat = |i: usize| Chat {
            turns: 5,
            tools: set(match i {
                0 => &["Read", "WebSearch", "mcp__files__read"],
                1..4 => &["Read", "mcp__notes__add"],
                _ => &["Read"],
            }),
            listed: set(if i < 5 {
                &["pdf", "docs:word", "draw", "new"]
            } else {
                &["pdf", "docs:word", "draw"]
            }),
            used: set(if i == 7 { &["word"] } else { &[] }),
            ..Chat::default()
        };
        let chats: Vec<Chat> = (0..20).map(chat).collect();
        let p = plan(&chats.iter().collect::<Vec<_>>());
        assert_eq!(p.front, set(&["Read", "mcp__notes__add"]));
        assert_eq!(p.servers, set(&["mcp__files__", "mcp__notes__"]));
        // `word` was used by its short name, and `new` was not listed often enough to judge.
        assert_eq!(p.idle, set(&["draw", "pdf"]));
        let p = p.keeping(&["pdf".into(), "WebSearch".into(), "mcp__maps".into()]);
        assert_eq!(p.idle, set(&["draw"]));
        assert!(p.front.contains("WebSearch") && p.servers.contains("mcp__maps__"));
        // A connector stays with all its tools, under any of its names.
        assert!(p.stays("mcp__maps__search") && !p.stays("mcp__files__read"));
        let p = p.keeping(&[
            "claude.ai Docs".into(),
            "mcp__files__read".into(),
            "mcp__a_b__".into(),
        ]);
        assert!(p.stays("mcp__claude_ai_Docs__x") && p.stays("mcp__a_b__x"));
        assert!(p.stays("mcp__files__read") && !p.stays("mcp__files__write"));
        // A chat that only opened and closed says nothing.
        let empty = Chat::default();
        assert_eq!(plan(&[&empty; 30]).chats, 0);
    }

    #[test]
    fn the_report_knows_what_would_be_left_out() {
        let p = Plan {
            chats: ENOUGH,
            front: set(&["mcp__notes__add"]),
            servers: set(&["mcp__notes__"]),
            idle: set(&["draw"]),
            ..Plan::default()
        };
        let tool = |n: &str| json!({ "name": n, "text": "x".repeat(1000) });
        let all = json!({ "type": "prompt_snapshot", "tools": [tool("Read"), tool("ToolSearch"), tool("Cron"), tool("mcp__notes__add")] });
        // Its name stays in a list: 4 + 4 letters of keys and 1000 of text.
        assert_eq!(p.spares(&all), (1008, 0));
        let no_search = json!({ "type": "prompt_snapshot", "tools": [tool("Read"), tool("Cron")] });
        assert_eq!(p.spares(&no_search), (0, 0));
        let skills =
            json!({ "type": "skill_listing", "content": "Intro\n- draw: draws all day\n- pdf: reads" });
        assert_eq!(p.spares(&skills), (14, 0));
        // Where there is no description, there is nothing to leave out.
        let bare = json!({ "type": "skill_listing", "content": "- draw\n- pdf" });
        assert_eq!(p.spares(&bare), (0, 0));
        let says = json!({ "type": "mcp_instructions_delta", "addedNames": ["notes", "my maps"], "addedBlocks": ["y".repeat(900), "y".repeat(900)] });
        assert_eq!(p.spares(&says), (580, 0));
        let names = |of: &str, n: usize| (0..n).map(|i| format!("mcp__{of}__{i:03}")).collect::<Vec<_>>();
        let few = json!({ "type": "deferred_tools_delta", "addedLines": names("notes", 11) });
        assert_eq!(p.spares(&few), (10 * 12 - 11, 0));
        let many = json!({ "type": "deferred_tools_delta", "addedLines": names("maps", 100) });
        assert_eq!(p.spares(&many), (100 * 15 - 700, 0));
        let old = json!({ "type": "invoked_skills", "skills": [{ "content": "z".repeat(5000) }, { "content": "z".repeat(5000) }, { "content": "z".repeat(5000) }, { "content": "z" }] });
        assert_eq!(p.spares(&old), (0, 3950));
        // With too few chats to go by, only old skills are cut.
        let young = Plan { chats: 1, ..p };
        assert_eq!((young.spares(&all).0, young.spares(&old).1), (0, 3950));
    }

    #[test]
    fn logs_are_read_once_and_only_what_is_new() {
        let dir = std::env::temp_dir().join(format!("norepeat-start-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (projects, data) = (dir.join("projects"), dir.join("data"));
        fs::create_dir_all(projects.join("p/a/subagents/workflows/wf_1")).unwrap();
        let turn = |tool: &str| {
            let content =
                json!([{ "type": "tool_use", "id": "1", "name": tool, "input": { "skill": "/draw" } }]);
            json!({ "type": "assistant", "message": { "role": "assistant", "content": content } }).to_string()
                + "\n"
        };
        let list = json!({ "type": "attachment", "attachment": { "type": "skill_listing", "content": "Skills:\n\n- pdf: x\n- draw: y" } });
        let log = projects.join("p/a.jsonl");
        fs::write(
            &log,
            format!("{list}\n{}{}", turn("Read").repeat(3), turn("Skill")),
        )
        .unwrap();
        fs::write(projects.join("p/a/subagents/agent-1.jsonl"), turn("Grep")).unwrap();
        fs::write(
            projects.join("p/a/subagents/workflows/wf_1/agent-2.jsonl"),
            turn("Glob"),
        )
        .unwrap();
        let now = SystemTime::now();
        let p = look(&projects, Some(&data), now, PATIENCE).unwrap();
        assert_eq!((p.chats, p.front), (1, set(&["Glob", "Grep", "Read", "Skill"])));
        // While the answer is fresh, the logs are not read again.
        let mut f = File::options().append(true).open(&log).unwrap();
        std::io::Write::write_all(&mut f, (turn("Edit") + "{\"cut").as_bytes()).unwrap();
        assert!(!look(&projects, Some(&data), now, PATIENCE)
            .unwrap()
            .front
            .contains("Edit"));
        let later = now + Duration::from_secs(FRESH + 5);
        let p = look(&projects, Some(&data), later, PATIENCE).unwrap();
        assert!(p.front.contains("Edit") && p.front.contains("Grep"));
        let saved: Value = serde_json::from_slice(&fs::read(data.join("start.json")).unwrap()).unwrap();
        let a = &saved["chats"]["a"];
        assert_eq!(a["turns"], 7);
        assert_eq!(a["used"], json!(["draw"]));
        // The line that was still being written is read next time.
        assert_eq!(
            a["read"]["a.jsonl"].as_u64().unwrap(),
            fs::metadata(&log).unwrap().len() - 5
        );
        assert_eq!(look(&dir.join("none"), None, now, PATIENCE), None);
        // Out of time there is nothing to go by yet, and the next look goes on.
        let other = dir.join("other");
        let early = look(&projects, Some(&other), now, Duration::ZERO).unwrap();
        assert_eq!(early.chats, 0);
        assert_eq!(look(&projects, Some(&other), now, PATIENCE).unwrap().chats, 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
