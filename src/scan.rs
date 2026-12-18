//! Reads past session logs and shows where the tokens went.
//!
//! Every turn sends the whole chat again, so what counts is size times the turns
//! it stayed. Sizes come from the token counts in the logs: how much the input
//! grew from one turn to the next is what was added in between.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{json, Value};

use crate::engine::Seen;
use crate::hook::{data_dir, label, limits, shorten, Host};
use crate::shrink::Shrink;

mod codex;

/// An image counts like this many characters when sharing out the growth of one turn.
const IMAGE: usize = 4000;
/// Used until the logs have shown the real ratio.
const CHARS_PER_TOKEN: f64 = 3.0;

const START: &str = "what each chat starts with (tools, skills, connectors, instructions)";
const SUMMARY: &str = "what is left after compacting (the same, plus the summary)";

/// Something in the chat since turn `at`.
struct Live {
    group: String,
    label: Option<String>,
    tokens: f64,
    /// Part of it that norepeat would have left out as a repeat.
    cut: f64,
    /// Part that making large output smaller would have left out.
    shrunk: f64,
    /// It came out of Codex's script tool, where a plugin can't change it.
    inside: bool,
    at: u64,
}

struct Pending {
    group: String,
    label: Option<String>,
    chars: usize,
    cut: usize,
    shrunk: usize,
    inside: bool,
    image: bool,
}

/// One conversation: a chat, or a helper agent's own.
#[derive(Default)]
struct Talk {
    seen: Seen,
    live: Vec<Live>,
    pending: Vec<Pending>,
    turns: u64,
    /// Turns that no earlier log has.
    paid: u64,
    input: f64,
    output: u64,
    id: String,
    compacted: bool,
    again: bool,
}

/// What a chat starts with, in characters.
#[derive(Default)]
struct Start {
    time: Option<SystemTime>,
    parts: BTreeMap<&'static str, usize>,
    connectors: BTreeMap<String, usize>,
    skills: Vec<String>,
    /// Characters each skill takes in the list.
    skill_chars: HashMap<String, usize>,
    tokens: f64,
}

#[derive(Default)]
pub struct Report {
    host: Host,
    pub logs: usize,
    pub chats: usize,
    /// Conversations of helper agents, which Codex keeps in files of their own.
    helpers: usize,
    pub turns: u64,
    pub input: f64,
    pub output: u64,
    /// Input of turns with more than 200K tokens in the chat.
    long: f64,
    /// The part of each turn's input beyond 200K, and beyond 400K.
    over: [f64; 2],
    results: u64,
    cuts: u64,
    cut_tokens: f64,
    /// Large command output that would have been made smaller.
    shrinks: u64,
    shrink_tokens: f64,
    /// Characters of those outputs, and how many of them would have gone.
    shrink_chars: (usize, usize),
    shrink: Option<Shrink>,
    /// What chats came back with after compacting.
    restarts: Vec<f64>,
    /// The same for repeats inside Codex's script tool.
    inside: u64,
    inside_tokens: f64,
    groups: HashMap<String, f64>,
    labels: HashMap<String, (u64, f64)>,
    /// Characters and tokens of turns where both are known.
    ratio: (f64, f64),
    connector_calls: HashMap<String, u64>,
    skill_uses: HashMap<String, u64>,
    names: HashMap<String, String>,
    start: Start,
}

fn logs(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            logs(&p, out);
        } else if p.extension().is_some_and(|x| x == "jsonl") {
            out.push(p);
        }
    }
}

/// A result as the hook would get it. Logs of helper agents only have the text Claude saw.
fn response(tool: &str, line: &Value, block: &Value) -> Option<Value> {
    let full = &line["toolUseResult"];
    if full.is_object() || (full.is_array() && tool.starts_with("mcp__")) {
        return Some(full.clone());
    }
    let text = match &block["content"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    let text = text
        .split("\n<system-reminder>")
        .next()
        .unwrap_or("")
        .trim_end_matches('\n')
        .to_string();
    Some(match tool {
        "Read" if text.trim_start().starts_with(|c: char| c.is_ascii_digit()) => {
            json!({ "file": { "content": text, "startLine": 1 } })
        }
        "Read" => return None,
        "Bash" | "PowerShell" if text.starts_with("<persisted-output>") => return None,
        "Bash" | "PowerShell" => json!({ "stdout": text }),
        "Grep" => json!({ "content": text }),
        "WebFetch" => json!({ "result": text }),
        _ => Value::String(text),
    })
}

/// Characters of text, and whether there is an image.
fn size(content: &Value) -> (usize, bool) {
    match content {
        Value::String(s) => (s.len(), false),
        Value::Array(a) => a
            .iter()
            .fold((0, false), |(n, image), b| match b["type"].as_str() {
                Some("image") => (n + IMAGE, true),
                _ => (n + b["text"].as_str().map_or(0, str::len), image),
            }),
        _ => (0, false),
    }
}

/// All text in a value.
fn chars(v: &Value) -> usize {
    match v {
        Value::String(s) => s.len(),
        Value::Array(a) => a.iter().map(chars).sum(),
        Value::Object(o) => o.iter().map(|(k, v)| k.len() + chars(v)).sum(),
        _ => 1,
    }
}

/// `mcp__NAME__tool` -> `NAME`.
fn server(tool: &str) -> Option<&str> {
    tool.strip_prefix("mcp__")?.split("__").next()
}

impl Start {
    /// Adds what one log entry says about the start of a chat.
    fn add(&mut self, a: &Value, names: &mut HashMap<String, String>) {
        let mut part = |k: &'static str, n: usize| *self.parts.entry(k).or_default() += n;
        let list = |k: &str| a[k].as_array().map(Vec::as_slice).unwrap_or_default();
        match a["type"].as_str().unwrap_or("") {
            "prompt_snapshot" => {
                if self.parts.contains_key("Claude Code's own instructions") {
                    return;
                }
                self.parts
                    .insert("Claude Code's own instructions", chars(&a["systemPrompt"]));
                for t in list("tools") {
                    match t["name"].as_str().and_then(server) {
                        Some(s) => *self.connectors.entry(s.into()).or_default() += chars(t),
                        None => *self.parts.entry("built-in tools").or_default() += chars(t),
                    }
                }
            }
            "deferred_tools_delta" => {
                for l in list("addedLines").iter().filter_map(Value::as_str) {
                    match server(l) {
                        Some(s) => *self.connectors.entry(s.into()).or_default() += l.len() + 1,
                        None => part("built-in tools", l.len() + 1),
                    }
                }
            }
            "mcp_instructions_delta" => {
                for (name, block) in list("addedNames").iter().zip(list("addedBlocks")) {
                    let key: String = name
                        .as_str()
                        .unwrap_or("")
                        .chars()
                        .map(|c| {
                            if c.is_ascii_alphanumeric() || c == '-' {
                                c
                            } else {
                                '_'
                            }
                        })
                        .collect();
                    if let Some(n) = block
                        .as_str()
                        .and_then(|b| b.split("is named \"").nth(1)?.split('"').next())
                    {
                        names.insert(key.clone(), n.to_string());
                    }
                    *self.connectors.entry(key).or_default() += chars(block);
                }
            }
            "skill_listing" => {
                part("list of skills", chars(&a["content"]));
                for l in a["content"].as_str().unwrap_or("").lines() {
                    if let Some((name, _)) = l.strip_prefix("- ").and_then(|l| l.split_once(": ")) {
                        self.skill_chars.insert(name.to_string(), l.len() + 1);
                    }
                }
                self.skills
                    .extend(list("names").iter().filter_map(|n| Some(n.as_str()?.to_string())));
            }
            "instructions" => part("CLAUDE.md and memory files", chars(&a["files"])),
            "agent_listing_delta" => part("list of helper agents", chars(&a["addedLines"])),
            _ => {}
        }
    }
}

impl Report {
    fn own(&self) -> &'static str {
        match self.host {
            Host::Claude => "Claude's own words, thinking and tool calls",
            Host::Codex => "Codex's own words, thinking and tool calls",
        }
    }

    fn messages(&self) -> &'static str {
        match self.host {
            Host::Claude => "your messages and reminders",
            Host::Codex => "your messages and notes from the app",
        }
    }

    fn end(&mut self, t: &mut Talk) {
        for l in t.live.drain(..) {
            let turns = (t.paid - l.at) as f64;
            *self.groups.entry(l.group).or_default() += l.tokens * turns;
            if l.inside {
                self.inside_tokens += l.cut * turns;
            } else {
                self.cut_tokens += l.cut * turns;
            }
            self.shrink_tokens += l.shrunk * turns;
            if let Some(label) = l.label {
                let c = self.labels.entry(label).or_default();
                c.0 += 1;
                c.1 += l.tokens * turns;
            }
        }
        *t = Talk {
            compacted: true,
            ..Talk::default()
        };
    }

    /// A new answer from Claude: the input grew by what came since the last one.
    fn turn(&mut self, t: &mut Talk, input: f64, new: bool) {
        let at = t.paid;
        let (own, messages) = (self.own(), self.messages());
        let mut live = |group: &str, tokens: f64| {
            t.live.push(Live {
                group: group.into(),
                label: None,
                tokens,
                cut: 0.0,
                shrunk: 0.0,
                inside: false,
                at,
            })
        };
        if t.turns == 0 {
            live(if t.compacted { SUMMARY } else { START }, input);
        } else {
            live(own, t.output as f64);
            let grown = (input - t.input - t.output as f64).max(0.0);
            let total: usize = t.pending.iter().map(|p| p.chars).sum();
            if total == 0 {
                live(messages, grown);
            } else if grown > 0.0 {
                let each = grown / total as f64;
                if !t.pending.iter().any(|p| p.image) && total > 2000 {
                    self.ratio.0 += total as f64;
                    self.ratio.1 += grown;
                }
                for p in t.pending.drain(..) {
                    let (tokens, cut) = (p.chars as f64 * each, p.cut as f64 * each);
                    t.live.push(Live {
                        group: p.group,
                        label: p.label,
                        tokens,
                        cut,
                        shrunk: p.shrunk as f64 * each,
                        inside: p.inside,
                        at,
                    });
                }
            }
        }
        t.pending.clear();
        if new && t.turns == 0 && t.compacted {
            self.restarts.push(input);
        }
        t.turns += 1;
        t.input = input;
        if new {
            t.paid += 1;
            self.turns += 1;
            self.input += input;
            if input > 200_000.0 {
                self.long += input;
                self.over[0] += input - 200_000.0;
                self.over[1] += (input - 400_000.0).max(0.0);
            }
        }
    }

    /// Logs of resumed chats repeat the start of the old one, so ids are counted once.
    fn file(&mut self, path: &Path, counted: &mut HashSet<String>) {
        let Ok(f) = File::open(path) else { return };
        let mut talks: HashMap<String, Talk> = HashMap::new();
        let mut calls: HashMap<String, (String, Value)> = HashMap::new();
        let mut start = Start {
            time: fs::metadata(path).and_then(|m| m.modified()).ok(),
            ..Start::default()
        };
        let mut any = false;
        // Some logs repeat their own lines, too. Those are left out.
        let mut here: HashSet<String> = HashSet::new();
        let mut raw = Vec::new();
        let mut reader = BufReader::with_capacity(1 << 20, f);
        while reader.read_until(b'\n', &mut raw).is_ok_and(|n| n > 0) {
            let line: Option<Value> = serde_json::from_slice(&raw).ok();
            raw.clear();
            let Some(line) = line else { continue };
            let agent = line["agentId"].as_str().unwrap_or("").to_string();
            let main = agent.is_empty();
            let t = talks.entry(agent).or_default();
            if line["type"] == "system" && line["subtype"] == "compact_boundary" {
                self.end(t);
                continue;
            }
            if line["type"] == "attachment" && main && t.turns == 0 && !t.compacted {
                start.add(&line["attachment"], &mut self.names);
            }
            let m = &line["message"];
            if m["role"] == "assistant" && m["usage"].is_object() {
                let id = m["id"].as_str().unwrap_or("").to_string();
                let n = |k: &str| m["usage"][k].as_u64().unwrap_or(0);
                let input =
                    n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens");
                // One answer is logged in several lines; the output count grows.
                if id != t.id && input > 0 && here.insert(format!("m{id}")) {
                    t.again = !counted.insert(format!("m{id}"));
                    any |= !t.again;
                    if main && t.turns == 0 && !t.compacted {
                        start.tokens = input as f64;
                    }
                    self.turn(t, input as f64, !t.again);
                    t.output = 0;
                    t.id.clone_from(&id);
                }
                if id == t.id {
                    let more = n("output_tokens").saturating_sub(t.output);
                    t.output += more;
                    self.output += if t.again { 0 } else { more };
                }
            }
            if m["role"] == "user" {
                let text = match &m["content"] {
                    Value::String(s) => s.len(),
                    v => v
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|b| b["text"].as_str())
                        .map(str::len)
                        .sum(),
                };
                if text > 0 {
                    let group = self.messages().to_string();
                    t.pending.push(Pending {
                        group,
                        label: None,
                        chars: text,
                        cut: 0,
                        shrunk: 0,
                        inside: false,
                        image: false,
                    });
                }
                let command = m["content"]
                    .as_str()
                    .and_then(|s| s.split("<command-name>/").nth(1)?.split('<').next());
                if let Some(c) = command {
                    *self.skill_uses.entry(c.into()).or_default() += 1;
                }
            }
            for c in m["content"].as_array().into_iter().flatten() {
                if c["type"] == "tool_use" {
                    let name = c["name"].as_str().unwrap_or("").to_string();
                    calls.insert(c["id"].as_str().unwrap_or("").into(), (name, c["input"].clone()));
                } else if c["type"] == "tool_result" {
                    let id = c["tool_use_id"].as_str().unwrap_or("");
                    let Some((tool, input)) = calls.remove(id) else {
                        continue;
                    };
                    if !here.insert(format!("r{id}")) {
                        continue;
                    }
                    let new = counted.insert(format!("r{id}"));
                    if new {
                        self.results += 1;
                        if let Some(s) = server(&tool) {
                            *self.connector_calls.entry(s.into()).or_default() += 1;
                        }
                        if let Some(s) = input["skill"].as_str().filter(|_| tool == "Skill") {
                            *self.skill_uses.entry(s.into()).or_default() += 1;
                        }
                    }
                    let (chars, image) = size(&c["content"]);
                    let cut = if c["is_error"] == true {
                        None
                    } else {
                        response(&tool, &line, c)
                    }
                    .and_then(|mut r| shorten(&mut t.seen, &tool, &input, &mut r, self.shrink.as_ref()));
                    let shrunk = cut.map_or(0, |c| c.shrunk.min(c.saved()));
                    let cut = cut.map_or(0, |c| c.saved()) - shrunk;
                    self.cuts += u64::from(cut > 0 && new);
                    self.shrinks += u64::from(shrunk > 0 && new);
                    if shrunk > 0 && new {
                        self.shrink_chars.0 += chars;
                        self.shrink_chars.1 += shrunk.min(chars);
                    }
                    let what = if server(&tool).is_some() {
                        "connector tools"
                    } else {
                        &tool
                    };
                    let group = format!("results of {what}{}", if image { " (images)" } else { "" });
                    let label = Some(label(&tool, &input));
                    t.pending.push(Pending {
                        group,
                        label,
                        chars: chars + 40,
                        cut: cut.min(chars),
                        shrunk: shrunk.min(chars - cut.min(chars)),
                        inside: false,
                        image,
                    });
                }
            }
        }
        talks.values_mut().for_each(|t| self.end(t));
        self.logs += 1;
        self.chats += usize::from(any);
        if start.tokens > 0.0 && !start.parts.is_empty() && start.time >= self.start.time {
            self.start = start;
        }
    }

    /// Reads every log under `dir`, as written by Claude Code or by Codex.
    pub fn of(dir: &Path, host: Host) -> Report {
        let mut files = Vec::new();
        logs(dir, &mut files);
        files.sort_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok());
        // The report counts what making large output smaller would have saved, without
        // writing anything.
        let shrink = limits().zip(data_dir(host)).map(|(limits, data)| Shrink {
            dir: Shrink::store(&data),
            write: false,
            limits,
        });
        let mut r = Report {
            host,
            shrink,
            ..Report::default()
        };
        let mut counted = HashSet::new();
        for f in &files {
            match host {
                Host::Claude => r.file(f, &mut counted),
                Host::Codex => r.codex_file(f, &mut counted),
            }
        }
        r
    }

    /// Connectors of the newest chat: name, tokens at the start, calls in all logs.
    fn connectors(&self, per_token: f64) -> Vec<(String, f64, u64)> {
        let mut out: BTreeMap<String, (f64, u64)> = BTreeMap::new();
        for (key, n) in &self.start.connectors {
            let name = match self.host {
                Host::Claude => self.names.get(key).unwrap_or(key).clone(),
                Host::Codex => key.strip_prefix("codex_apps__").unwrap_or(key).to_string(),
            };
            let c = out.entry(name).or_default();
            c.0 += *n as f64 / per_token;
            c.1 += match self.host {
                Host::Claude => self.connector_calls.get(key).copied().unwrap_or(0),
                Host::Codex => self.codex_calls(key),
            };
        }
        let mut out: Vec<_> = out.into_iter().map(|(k, v)| (k, v.0, v.1)).collect();
        out.sort_by(|a, b| b.1.total_cmp(&a.1));
        out
    }

    pub fn text(&self, top: usize) -> String {
        let big = |n: f64| match n {
            n if n >= 1e9 => format!("{:.1}B", n / 1e9),
            n if n >= 1e6 => format!("{:.1}M", n / 1e6),
            n if n >= 1e4 => format!("{:.0}K", n / 1e3),
            n if n >= 1e3 => format!("{:.1}K", n / 1e3),
            n => format!("{n:.0}"),
        };
        let total: f64 = self.groups.values().sum::<f64>().max(1.0);
        let pct = |n: f64| 100.0 * n / total;
        let per_token = if self.ratio.1 > 0.0 {
            self.ratio.0 / self.ratio.1
        } else {
            CHARS_PER_TOKEN
        };
        let helpers = match self.helpers {
            0 => String::new(),
            1 => " and 1 helper agent".to_string(),
            n => format!(" and {n} helper agents"),
        };
        let mut o = format!(
            "{} chats{helpers}, {} turns, {} input tokens, {} output tokens\n\
             Every turn sends the whole chat again: {} tokens per turn on average.\n\n\
             where the input went\n",
            self.chats,
            self.turns,
            big(self.input),
            big(self.output as f64),
            big(self.input / self.turns.max(1) as f64)
        );
        let mut groups: Vec<_> = self.groups.iter().filter(|g| pct(*g.1) >= 0.5).collect();
        groups.sort_by(|a, b| b.1.total_cmp(a.1));
        for (g, n) in &groups {
            o += &format!("  {:>4.0}%  {g}\n", pct(**n));
        }
        o += &format!(
            "  {:.0}% of all input came from turns with more than 200K tokens in the chat\n",
            100.0 * self.long / self.input.max(1.0),
        );
        if self.over[0] > 0.0 {
            let share = |n: f64| 100.0 * n / self.input.max(1.0);
            o += &format!(
                "  the part of each turn beyond 200K was {:.0}% of all input, and beyond 400K {:.0}%\n",
                share(self.over[0]),
                share(self.over[1])
            );
            let mut sizes = self.restarts.clone();
            sizes.sort_by(f64::total_cmp);
            if let Some(restart) = sizes.get(sizes.len() / 2) {
                o += &format!(
                    "  after compacting, chats came back at about {} tokens\n",
                    big(*restart)
                );
            }
            if self.host == Host::Claude {
                o += "  (`claude --autocompact <tokens>` makes Claude Code compact at a size you choose)\n";
            }
        }
        o += &format!(
            "\nwhat norepeat does by itself would have saved {:.1}% of the input\n\
             \x20 {:>4.1}%  repeated output replaced by a pointer ({} of {} results)\n",
            pct(self.cut_tokens + self.shrink_tokens),
            pct(self.cut_tokens),
            self.cuts,
            self.results
        );
        if self.host == Host::Claude {
            o += &format!(
                "  {:>4.1}%  large command output made smaller ({} results, {:.0}% of their text left out)\n",
                pct(self.shrink_tokens),
                self.shrinks,
                100.0 * self.shrink_chars.1 as f64 / self.shrink_chars.0.max(1) as f64
            );
        }
        if self.inside > 0 {
            o += &format!(
                "  another {:.1}% was repeated output inside Codex's script tool, which a plugin \
                 can't change ({} results)\n",
                pct(self.inside_tokens),
                self.inside
            );
        }

        if self.start.tokens > 0.0 {
            // The parts can't add up to more than the whole. If they would, instructions and
            // tool descriptions take fewer tokens for their size than tool output does.
            let start = &self.start;
            let listed: usize = start.parts.values().chain(start.connectors.values()).sum();
            let per_token = per_token.max(listed as f64 / start.tokens);
            let connectors = self.connectors(per_token);
            o += &format!(
                "\nyour newest chat started with {} tokens, about:\n",
                big(self.start.tokens)
            );
            let mut parts: Vec<(String, f64)> = self
                .start
                .parts
                .iter()
                .map(|(k, n)| (k.to_string(), *n as f64 / per_token))
                .collect();
            parts.push((
                format!("{} connectors and plugins with tools", connectors.len()),
                connectors.iter().map(|c| c.1).sum(),
            ));
            let known: f64 = parts.iter().map(|p| p.1).sum();
            parts.push((
                "everything else, mostly the built-in tools".into(),
                self.start.tokens - known,
            ));
            parts.sort_by(|a, b| b.1.total_cmp(&a.1));
            for (k, n) in parts.iter().filter(|p| p.1 >= 100.0) {
                o += &format!("  {:>6}  {k}\n", big(*n));
            }
            if !connectors.is_empty() {
                o += "\nconnectors: tokens in every chat, calls in all these logs\n";
            }
            for (name, n, calls) in connectors.iter().filter(|c| c.1 >= 100.0).take(top.max(12)) {
                o += &format!("  {:>6}  {calls:>5}  {name}\n", big(*n));
            }
            let rare: Vec<f64> = connectors.iter().filter(|c| c.2 < 10).map(|c| c.1).collect();
            if !rare.is_empty() && self.turns > 0 {
                let n: f64 = rare.iter().sum();
                o += &format!(
                    "  the {} called fewer than 10 times take about {} tokens of every turn, {:.1}% of an average one\n",
                    rare.len(),
                    big(n),
                    100.0 * n * self.turns as f64 / self.input.max(1.0)
                );
            }
            let used = |s: &&String| self.skill_uses.contains_key(*s);
            let skills = &self.start.skills;
            if !skills.is_empty() {
                let n = skills.iter().filter(used).count();
                o += &format!("\nskills: {n} of {} were ever used in these logs\n", skills.len());
                let idle: usize = skills
                    .iter()
                    .filter(|s| !used(s))
                    .filter_map(|s| start.skill_chars.get(s))
                    .sum();
                if idle > 0 {
                    let idle = idle as f64 / per_token;
                    o += &format!(
                        "  the other {} take about {} tokens of every turn, {:.1}% of an average one\n",
                        skills.len() - n,
                        big(idle),
                        100.0 * idle * self.turns as f64 / self.input.max(1.0)
                    );
                }
            }
        }

        let mut labels: Vec<_> = self.labels.iter().collect();
        labels.sort_by(|a, b| b.1 .1.total_cmp(&a.1 .1).then(a.0.cmp(b.0)));
        if top > 0 && !labels.is_empty() {
            o += "\nsingle results that cost the most (tokens, over all turns they stayed)\n";
        }
        for (label, (n, c)) in labels.into_iter().take(top) {
            o += &format!("  {:>6}  {n}x {label}\n", big(*c));
        }
        o
    }
}
