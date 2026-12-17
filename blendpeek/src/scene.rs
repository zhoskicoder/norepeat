//! Parser for scene text: the same one-line-per-thing style the summary
//! prints, used the other way round to describe a scene to build.
//!
//! [`parse`] checks the text and returns a plan (JSON) in which copies, `±`
//! placements, random ranges and scattering are already worked out. The plan is
//! plain data: `build_runtime.py` turns it into datablocks inside Blender.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

/// Something wrong in the text, with the line it is on (1-based).
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub line: usize,
    pub msg: String,
}

type Res<T> = Result<T, String>;

/// More copies than this in one scene is a typo, not a plan.
const MAX_COPIES: usize = 20_000;

// ------------------------------------------------------------------ lexing

/// Calls `f(byte index, char, depth)` for every char outside quotes; `depth`
/// counts open brackets. Returns the final depth and whether a quote is open.
fn scan(s: &str, mut f: impl FnMut(usize, char, i32) -> bool) -> (i32, bool) {
    let (mut depth, mut quoted, mut escaped) = (0i32, false, false);
    for (i, c) in s.char_indices() {
        if quoted {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => quoted = false,
                _ => {}
            }
            continue;
        }
        if matches!(c, ')' | ']' | '}') {
            depth -= 1;
        }
        if f(i, c, depth) {
            break;
        }
        match c {
            '"' => quoted = true,
            '(' | '[' | '{' => depth += 1,
            _ => {}
        }
    }
    (depth, quoted)
}

/// Drops a comment: `#` at the start of a line, or `#` with space around it.
/// `#cc2200` is a color, so a `#` next to text is kept.
fn strip_comment(s: &str) -> &str {
    let mut cut = s.len();
    let mut prev = ' ';
    scan(s, |i, c, _| {
        let spaced = s[i + c.len_utf8()..].chars().next().is_none_or(char::is_whitespace);
        if c == '#' && prev.is_whitespace() && (spaced || s[..i].trim().is_empty()) {
            cut = i;
            return true;
        }
        prev = c;
        false
    });
    &s[..cut]
}

/// Splits at `sep` outside quotes and brackets; parts are trimmed, empty ones dropped.
fn split_top(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    scan(s, |i, c, d| {
        if c == sep && d == 0 {
            out.push(s[start..i].trim());
            start = i + c.len_utf8();
        }
        false
    });
    out.push(s[start..].trim());
    out.retain(|p| !p.is_empty());
    out
}

/// Byte index of the first `pat` outside quotes and brackets.
fn find_top(s: &str, pat: &str) -> Option<usize> {
    let mut at = None;
    scan(s, |i, _, d| {
        if d == 0 && s[i..].starts_with(pat) {
            at = Some(i);
        }
        at.is_some()
    });
    at
}

/// Words separated by spaces or commas; brackets and quotes stay in one word.
/// `at(0, 1)` is read as `at (0, 1)`.
fn words(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut prev = ' ';
    scan(s, |i, c, d| {
        if d == 0 && (c.is_whitespace() || c == ',') {
            out.push(&s[start..i]);
            start = i + c.len_utf8();
        } else if d == 0 && matches!(c, '(' | '[') && prev.is_alphabetic() {
            out.push(&s[start..i]);
            start = i;
        }
        prev = c;
        false
    });
    out.push(&s[start..]);
    out.retain(|p| !p.is_empty());
    out
}

/// A name as written: quoted names are unescaped.
fn name_of(s: &str) -> Res<String> {
    let s = s.trim();
    if s.starts_with('"') {
        return serde_json::from_str::<String>(s).map_err(|_| format!("badly quoted name {s}"));
    }
    Ok(s.to_string())
}

/// The text inside one pair of brackets, if `s` is exactly that.
fn inside(s: &str, open: char, close: char) -> Option<&str> {
    let s = s.trim();
    s.strip_prefix(open)?.strip_suffix(close)
}

struct Line {
    no: usize,
    indent: usize,
    text: String,
}

struct Stmt {
    line: usize,
    text: String,
    children: Vec<Stmt>,
}

/// Logical lines: comments and blanks dropped, open brackets continue the line.
fn logical_lines(src: &str, problems: &mut Vec<Problem>) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    let mut open = false;
    for (i, raw) in src.lines().enumerate() {
        let text = strip_comment(raw.trim_start_matches('\u{feff}')).trim_end();
        if text.trim().is_empty() {
            continue;
        }
        if open {
            let l = out.last_mut().expect("an open line exists");
            l.text.push(' ');
            l.text.push_str(text.trim());
        } else {
            let indent = text.chars().take_while(|c| c.is_whitespace()).map(|c| if c == '\t' { 4 } else { 1 }).sum();
            out.push(Line { no: i + 1, indent, text: text.trim().to_string() });
        }
        let l = out.last().expect("a line was pushed");
        let mut deepest = 0;
        let (depth, quoted) = scan(&l.text, |_, _, d| {
            deepest = deepest.max(d);
            false
        });
        // Reading is recursive, so nesting needs a limit; real scenes use a few levels.
        if deepest > 20 || l.indent > 200 {
            problems.push(Problem { line: l.no, msg: "nested too deeply".into() });
            out.pop();
            open = false;
            continue;
        }
        if quoted || depth < 0 {
            let what = if quoted { "a quote is not closed" } else { "a closing bracket has no opening one" };
            problems.push(Problem { line: l.no, msg: what.into() });
            out.pop();
            open = false;
            continue;
        }
        open = depth > 0;
    }
    if open {
        let l = out.pop().expect("an open line exists");
        problems.push(Problem { line: l.no, msg: "a bracket is not closed".into() });
    }
    out
}

/// Nests lines by indentation.
fn nest(lines: &[Line], i: &mut usize, indent: usize, problems: &mut Vec<Problem>) -> Vec<Stmt> {
    let mut out: Vec<Stmt> = Vec::new();
    while let Some(l) = lines.get(*i) {
        if l.indent < indent {
            break;
        }
        if l.indent > indent {
            let children = nest(lines, i, l.indent, problems);
            match out.last_mut() {
                Some(s) if s.children.is_empty() => s.children = children,
                Some(_) => problems.push(Problem { line: l.no, msg: "indentation matches no line above".into() }),
                None => out.extend(children),
            }
            continue;
        }
        out.push(Stmt { line: l.no, text: l.text.clone(), children: Vec::new() });
        *i += 1;
    }
    out
}

// ------------------------------------------------------------------ values

/// One number: fixed, `±x` (one copy per sign), or `a..b` (random per copy).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Num {
    Fixed(f64),
    /// `±x`, or `c±x` around a center; the flag is true for `∓x`, the opposite side.
    Sides(f64, f64, bool),
    Range(f64, f64),
}

#[derive(Debug, Clone, PartialEq)]
enum Val {
    /// A number; true if written with `deg`.
    Num(Num, bool),
    Dims(Vec<f64>),
    Color([f64; 4]),
    Str(String),
    Word(String),
    List(Vec<Val>),
}

fn plain_number(s: &str) -> Option<f64> {
    // `inf` and `nan` parse as floats but never make sense here.
    s.parse::<f64>().ok().filter(|v| v.is_finite() && !s.contains(|c: char| c.is_alphabetic() && c != 'e' && c != 'E'))
}

fn number(s: &str) -> Option<(Num, bool)> {
    let (s, deg) = match s.strip_suffix("deg").or_else(|| s.strip_suffix('°')) {
        Some(r) => (r, true),
        None => (s, false),
    };
    for (sign, flip) in [("±", false), ("+-", false), ("∓", true), ("-+", true)] {
        if let Some((mid, r)) = s.split_once(sign) {
            let mid = if mid.trim().is_empty() { 0.0 } else { plain_number(mid.trim())? };
            return plain_number(r.trim()).map(|v| (Num::Sides(mid, v, flip), deg));
        }
    }
    if let Some((a, b)) = s.split_once("..") {
        let a = plain_number(a.strip_suffix("deg").unwrap_or(a))?;
        return Some((Num::Range(a, plain_number(b)?), deg));
    }
    plain_number(s).map(|v| (Num::Fixed(v), deg))
}

/// `2x1x0.1` -> `[2, 1, 0.1]`.
fn dims(s: &str) -> Option<Vec<f64>> {
    let v: Option<Vec<f64>> = s.split('x').map(plain_number).collect();
    v.filter(|v| (2..=3).contains(&v.len()))
}

/// `#rgb`, `#rrggbb` or `#rrggbbaa` (sRGB) as linear RGBA.
fn hex(s: &str) -> Option<[f64; 4]> {
    let h = s.strip_prefix('#')?;
    if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let full: String = match h.len() {
        3 => h.chars().flat_map(|c| [c, c]).collect(),
        6 | 8 => h.to_string(),
        _ => return None,
    };
    let mut out = [1.0; 4];
    for (i, o) in out.iter_mut().enumerate().take(full.len() / 2) {
        let c = u8::from_str_radix(&full[i * 2..i * 2 + 2], 16).ok()? as f64 / 255.0;
        let linear = if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        *o = if i == 3 { c } else { (linear * 1e5).round() / 1e5 };
    }
    Some(out)
}

fn value(s: &str) -> Res<Val> {
    let s = s.trim();
    if s.starts_with('"') {
        return Ok(Val::Str(name_of(s)?));
    }
    for (o, c) in [('(', ')'), ('[', ']')] {
        if let Some(inner) = inside(s, o, c) {
            return Ok(Val::List(split_top(inner, ',').into_iter().map(value).collect::<Res<_>>()?));
        }
    }
    if s.starts_with('#') {
        return hex(s).map(Val::Color).ok_or_else(|| format!("bad color '{s}'; write #rgb or #rrggbb"));
    }
    if let Some((n, deg)) = number(s) {
        return Ok(Val::Num(n, deg));
    }
    if let Some(d) = dims(s) {
        return Ok(Val::Dims(d));
    }
    Ok(Val::Word(s.to_string()))
}

impl Val {
    /// For Blender properties and node inputs, where each value is one fixed value.
    /// Words, colors and degrees are tagged so the runtime can tell them apart.
    fn json(&self) -> Res<Value> {
        Ok(match self {
            Val::Num(Num::Fixed(v), false) => json!(v),
            Val::Num(Num::Fixed(v), true) => json!({ "deg": v }),
            Val::Num(..) => return Err("± and a..b only work in at, rot and scale".into()),
            Val::Dims(d) => json!(d),
            Val::Color(c) => json!({ "color": c }),
            Val::Str(s) => json!(s),
            Val::Word(w) if w.eq_ignore_ascii_case("true") => json!(true),
            Val::Word(w) if w.eq_ignore_ascii_case("false") => json!(false),
            Val::Word(w) => json!({ "word": w }),
            Val::List(l) => Value::Array(l.iter().map(Val::json).collect::<Res<_>>()?),
        })
    }

    fn fixed(&self) -> Option<f64> {
        match self {
            Val::Num(Num::Fixed(v), _) => Some(*v),
            _ => None,
        }
    }

    fn fixed_list(&self) -> Option<Vec<f64>> {
        match self {
            Val::List(l) => l.iter().map(Val::fixed).collect(),
            Val::Dims(d) => Some(d.clone()),
            _ => None,
        }
    }

    fn nums(&self) -> Option<Vec<Num>> {
        match self {
            Val::List(l) => l.iter().map(|v| if let Val::Num(n, _) = v { Some(*n) } else { None }).collect(),
            _ => None,
        }
    }

    /// A color written `#hex` or `(r, g, b)`.
    fn color(&self) -> Option<[f64; 4]> {
        match self {
            Val::Color(c) => Some(*c),
            v => match v.fixed_list()?[..] {
                [r, g, b] => Some([r, g, b, 1.0]),
                [r, g, b, a] => Some([r, g, b, a]),
                _ => None,
            },
        }
    }
}

/// Edit distance, for "did you mean".
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let sub = diag + usize::from(ca != *cb);
            diag = row[j + 1];
            row[j + 1] = sub.min(diag + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

/// `; did you mean 'x'?`, or nothing if no option is close.
fn did_you_mean<'a>(word: &str, options: impl IntoIterator<Item = &'a str>) -> String {
    let w = word.to_lowercase();
    options
        .into_iter()
        .map(|o| (distance(&w, &o.to_lowercase()), o))
        .filter(|(d, _)| *d <= 1 + w.chars().count() / 4 && *d < w.chars().count())
        .min_by_key(|(d, _)| *d)
        .map(|(_, o)| format!("; did you mean '{o}'?"))
        .unwrap_or_default()
}

/// SplitMix64: small, and the same on every machine, so a scene builds the same everywhere.
struct Rng(u64);

impl Rng {
    fn new(name: &str, seed: u64) -> Rng {
        let h = name.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
        Rng(h ^ seed.wrapping_mul(0x9e37_79b9_7f4a_7c15))
    }

    fn unit(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn between(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.unit()
    }
}

// ------------------------------------------------------------------ objects

const MESHES: &[&str] = &[
    "cube",
    "plane",
    "grid",
    "circle",
    "sphere",
    "icosphere",
    "cylinder",
    "cone",
    "torus",
    "monkey",
    "prism",
    "lathe",
    "mesh",
];
const OTHER_KINDS: &[&str] = &["tube", "text", "empty", "camera", "light", "copy"];
const OBJECT_WORDS: &[&str] = &[
    "at",
    "rot",
    "scale",
    "size",
    "on",
    "aim",
    "step",
    "ring",
    "scatter",
    "gap",
    "clear",
    "seed",
    "sides",
    "top",
    "hole",
    "height",
    "axis",
    "radius",
    "closed",
    "smooth",
    "strength",
    "color",
    "cone",
    "ortho",
    "lens",
    "clip",
    "dof",
    "extrude",
    "bevel",
    "align",
    "font",
    "instancing",
    "verts",
    "faces",
    "hidden",
    "hide_render",
    "hide_viewport",
    "hide_select",
];
const FLAGS: &[&str] = &["hidden", "hide_render", "hide_viewport", "hide_select"];
const SECTIONS: &[&str] = &["mods", "mats", "parent", "constraints", "props", "keys", "set"];

struct Object {
    line: usize,
    name: String,
    /// Copies from `x4`, `x5x3`.
    counts: Vec<usize>,
    kind: String,
    data: Map<String, Value>,
    at: Vec<Num>,
    rot: Vec<Num>,
    scale: Vec<Num>,
    step: Vec<f64>,
    ring: Option<f64>,
    scatter: Option<Vec<f64>>,
    gap: f64,
    /// Scattered copies stay this far from the middle.
    clear: f64,
    seed: u64,
    parent: Option<String>,
    /// Names of other objects this one refers to, with the word that did.
    refs: Vec<(&'static str, String)>,
    out: Map<String, Value>,
}

struct Cursor<'a> {
    words: Vec<&'a str>,
    i: usize,
}

impl<'a> Cursor<'a> {
    fn next(&mut self) -> Option<&'a str> {
        self.i += 1;
        self.words.get(self.i - 1).copied()
    }

    fn peek(&self) -> Option<Val> {
        self.words.get(self.i).and_then(|w| value(w).ok())
    }

    fn val(&mut self, what: &str) -> Res<Val> {
        value(self.next().ok_or_else(|| format!("'{what}' needs a value"))?)
    }

    fn num(&mut self, what: &str) -> Res<f64> {
        let w = self.words.get(self.i).copied().unwrap_or("nothing");
        self.val(what)?.fixed().ok_or_else(|| format!("'{what}' needs a number, not {w}"))
    }

    fn color(&mut self, what: &str) -> Res<[f64; 4]> {
        self.val(what)?.color().ok_or_else(|| format!("'{what}' needs a color: #rrggbb or (r, g, b)"))
    }

    /// 2 or 3 numbers in brackets; a missing z is 0.
    fn vec(&mut self, what: &str) -> Res<Vec<Num>> {
        let mut v = self
            .val(what)?
            .nums()
            .filter(|v| (2..=3).contains(&v.len()))
            .ok_or_else(|| format!("'{what}' needs (x, y, z)"))?;
        v.resize(3, Num::Fixed(0.0));
        Ok(v)
    }

    fn fixed_vec(&mut self, what: &str) -> Res<Vec<f64>> {
        let v = self.vec(what)?;
        v.iter()
            .map(|n| if let Num::Fixed(f) = n { Ok(*f) } else { Err(format!("'{what}' can't use ± or a..b")) })
            .collect()
    }

    /// A list of points, each with `n` numbers.
    fn points(&mut self, what: &str, n: usize) -> Res<Value> {
        let bad = || {
            format!("'{what}' needs a list of points with {n} numbers each, like [({}), ...]", ["0"; 3][..n].join(", "))
        };
        let Val::List(l) = self.val(what)? else { return Err(bad()) };
        let pts: Option<Vec<Vec<f64>>> = l.iter().map(|v| v.fixed_list().filter(|p| p.len() == n)).collect();
        pts.map(|p| json!(p)).ok_or_else(bad)
    }

    /// A name: one word, or several in quotes. Datablock prefixes are dropped.
    fn name(&mut self, what: &str) -> Res<String> {
        let w = self.next().ok_or_else(|| format!("'{what}' needs a name"))?;
        name_of(w.strip_prefix("object:").or_else(|| w.strip_prefix("collection:")).unwrap_or(w))
    }
}

/// `Leg x4` -> `("Leg", [4])`, `Post x5x3` -> `("Post", [5, 3])`.
fn split_count(name: &str) -> (&str, Vec<usize>) {
    if let Some((base, last)) = name.trim().rsplit_once(' ') {
        if let Some(r) = last.strip_prefix('x') {
            let n: Option<Vec<usize>> = r.split('x').map(|p| p.parse().ok().filter(|n| *n > 0)).collect();
            if let Some(n) = n.filter(|n| n.len() <= 3) {
                return (base.trim(), n);
            }
        }
    }
    (name.trim(), Vec::new())
}

fn parse_object(line: usize, head: &str, rest: &str) -> Res<Object> {
    let (base, counts) = if head.starts_with('"') && head.ends_with('"') { (head, vec![]) } else { split_count(head) };
    let sections = split_top(rest, '|');
    let mut c = Cursor { words: words(sections.first().copied().unwrap_or("")), i: 0 };
    let kinds = || MESHES.iter().chain(OTHER_KINDS).copied();
    let kind = c.next().ok_or_else(|| format!("what is it? Use one of: {}", kinds().collect::<Vec<_>>().join(", ")))?;
    if !kinds().any(|k| k == kind) {
        let hint = match did_you_mean(kind, kinds()) {
            h if h.is_empty() => format!("; use one of: {}", kinds().collect::<Vec<_>>().join(", ")),
            h => h,
        };
        return Err(format!("unknown kind '{kind}'{hint}"));
    }
    let mut o = Object {
        line,
        name: name_of(base)?,
        counts,
        kind: kind.to_string(),
        data: Map::new(),
        at: vec![Num::Fixed(0.0); 3],
        rot: vec![Num::Fixed(0.0); 3],
        scale: vec![Num::Fixed(1.0)],
        step: vec![],
        ring: None,
        scatter: None,
        gap: 0.0,
        clear: 0.0,
        seed: 0,
        parent: None,
        refs: Vec::new(),
        out: Map::new(),
    };
    match kind {
        "prism" => {
            let p = c.points("prism", 2)?;
            o.data.insert("points".into(), p);
        }
        "lathe" => {
            let p = c.points("lathe", 2)?;
            o.data.insert("points".into(), p);
        }
        "tube" => {
            let p = c.points("tube", 3)?;
            o.data.insert("points".into(), p);
        }
        "text" => {
            let Val::Str(s) = c.val("text")? else {
                return Err("text needs its words in quotes: text \"Hello\"".into());
            };
            o.data.insert("body".into(), json!(s));
        }
        "copy" => {
            let n = c.name("copy")?;
            o.refs.push(("copy", n.clone()));
            o.data.insert("of".into(), json!(n));
        }
        "light" => {
            let k = c.next().unwrap_or("");
            if !["point", "sun", "spot", "area"].contains(&k) {
                return Err("light needs a type: light point, light sun, light spot or light area".into());
            }
            o.data.insert("light".into(), json!(k));
        }
        "grid" => {
            if let Some(Val::Dims(d)) = c.peek() {
                c.next();
                o.data.insert("sides".into(), json!(d));
            }
        }
        _ => {}
    }
    object_words(&mut o, &mut c)?;
    for s in &sections[1..] {
        object_section(&mut o, s)?;
    }
    if o.scatter.is_some() && o.ring.is_some() {
        return Err("use either ring or scatter, not both".into());
    }
    if o.counts.is_empty() && (!o.step.is_empty() || o.ring.is_some() || o.scatter.is_some()) {
        return Err(format!("step, ring and scatter need a number of copies: {} x4: ...", o.name));
    }
    if o.counts.len() > 1 && o.step.is_empty() {
        return Err("a grid of copies needs 'step (x, y, z)'".into());
    }
    if !o.counts.is_empty() && o.step.is_empty() && o.ring.is_none() && o.scatter.is_none() {
        // `Bench x2: ... at (0, ±2, 0)` only says how many the ± makes.
        let sided = |n: &&Num| matches!(n, Num::Sides(_, v, _) if *v != 0.0);
        let turned = o.rot.iter().chain(&o.scale).any(|n| sided(&n));
        let sides = o.at.iter().filter(sided).count().max(usize::from(turned));
        let mut places = o.at.iter().chain(&o.rot).chain(&o.scale);
        if sides > 0 && o.counts.len() == 1 && o.counts[0] as u64 == 1 << sides {
            o.counts.clear();
        } else if !places.any(|n| matches!(n, Num::Range(..))) {
            return Err("copies need 'step', 'ring', 'scatter' or a random 'at', or they all land in one place".into());
        }
    }
    if o.out.contains_key("on") && o.parent.is_some() {
        return Err("'on' and 'parent' can't be combined; give z in 'at' instead".into());
    }
    if o.out.contains_key("aim") && !matches!(kind, "camera" | "light") {
        return Err("'aim' is for cameras and lights; for other objects use constraints TrackTo(-> Name)".into());
    }
    Ok(o)
}

/// The first section: `cube, size 2, at (0, 0, 1), ...`.
fn object_words(o: &mut Object, c: &mut Cursor<'_>) -> Res<()> {
    let is_mesh = MESHES.contains(&o.kind.as_str());
    while let Some(w) = c.next() {
        // Units that say what a bare number is.
        if let Some(v) = w.strip_suffix("mm").and_then(plain_number).filter(|_| o.kind == "camera") {
            o.data.insert("lens".into(), json!(v));
            continue;
        }
        if let Some(v) = w.strip_suffix('W').and_then(plain_number).filter(|_| o.kind == "light") {
            o.data.insert("strength".into(), json!(v));
            continue;
        }
        match w {
            "at" => o.at = c.vec("at")?,
            "rot" => {
                // `rot 30` and `rot z 30` turn about Z.
                let axis = match c.peek() {
                    Some(Val::Word(w)) => ["x", "y", "z"].iter().position(|a| w.eq_ignore_ascii_case(a)),
                    _ => None,
                };
                if axis.is_some() {
                    c.next();
                }
                o.rot = match c.peek() {
                    Some(Val::Num(n, _)) => {
                        c.next();
                        let mut r = vec![Num::Fixed(0.0); 3];
                        r[axis.unwrap_or(2)] = n;
                        r
                    }
                    _ if axis.is_some() => return Err("'rot' needs an angle after the axis, like rot z 30".into()),
                    _ => c.vec("rot")?,
                }
            }
            // `ortho scale 6` is how the summary writes an orthographic camera.
            "scale" => {
                o.scale = match c.peek() {
                    Some(Val::Num(n, _)) => {
                        c.next();
                        vec![n]
                    }
                    _ => c.vec("scale")?,
                }
            }
            "size" => {
                let v = c.val("size")?;
                let d = v.fixed().map(|s| vec![s]).or_else(|| v.fixed_list());
                let d = d.ok_or("'size' needs a number or WxDxH, like 2x1x0.1")?;
                if o.kind == "text" && d.len() > 1 {
                    return Err(
                        "the size of a text is its letter height, one number; 'extrude 0.1' makes it thick".into()
                    );
                }
                if d.iter().any(|x| *x < 0.0) {
                    return Err("'size' can't be negative".into());
                }
                o.data.insert("size".into(), json!(d));
            }
            "on" => {
                let target = match c.peek() {
                    Some(Val::Num(Num::Fixed(z), _)) => {
                        c.next();
                        json!(z)
                    }
                    _ => {
                        let n = c.name("on")?;
                        if n == "ground" || n == "floor" {
                            json!(0.0)
                        } else {
                            o.refs.push(("on", n.clone()));
                            json!(n)
                        }
                    }
                };
                o.out.insert("on".into(), target);
            }
            "aim" => {
                let target = match c.peek() {
                    Some(Val::List(_)) => json!(c.fixed_vec("aim")?),
                    _ => {
                        let n = c.name("aim")?;
                        o.refs.push(("aim", n.clone()));
                        json!(n)
                    }
                };
                o.out.insert("aim".into(), target);
            }
            "step" => o.step = c.fixed_vec("step")?,
            "ring" => o.ring = Some(c.num("ring")?),
            "scatter" => {
                let d = match c.val("scatter")? {
                    Val::Dims(d) => Some(d),
                    v => v.fixed().map(|s| vec![s, s]),
                };
                o.scatter = Some(d.ok_or("'scatter' needs an area, like 20x20")?);
            }
            "gap" => o.gap = c.num("gap")?,
            "clear" => o.clear = c.num("clear")?,
            "seed" => o.seed = c.num("seed")? as u64,
            "instancing" if o.kind == "empty" => {
                let n = c.name("instancing")?;
                o.refs.push(("instancing", n.clone()));
                o.data.insert("instancing".into(), json!(n));
            }
            "sides" => {
                let v = c.val("sides")?;
                let d = v.fixed().map(|s| vec![s]).or_else(|| v.fixed_list()).ok_or("'sides' needs a number")?;
                if d.iter().any(|x| *x < 1.0 || *x > 4096.0) {
                    return Err("'sides' must be between 1 and 4096".into());
                }
                o.data.insert("sides".into(), json!(d));
            }
            "verts" if o.kind == "mesh" => {
                let p = c.points("verts", 3)?;
                o.data.insert("verts".into(), p);
            }
            "faces" if o.kind == "mesh" => {
                let Val::List(l) = c.val("faces")? else { return Err("'faces' needs [(0, 1, 2), ...]".into()) };
                let n = o.data.get("verts").and_then(Value::as_array).map_or(0, Vec::len);
                let mut faces = Vec::new();
                for f in &l {
                    let idx =
                        f.fixed_list().filter(|f| f.len() >= 3).ok_or("each face needs at least 3 vertex numbers")?;
                    if let Some(bad) = idx.iter().find(|i| **i < 0.0 || **i >= n as f64 || i.fract() != 0.0) {
                        return Err(format!("face uses vertex {bad}, but verts has 0 to {}", n.saturating_sub(1)));
                    }
                    faces.push(idx.iter().map(|i| *i as usize).collect::<Vec<_>>());
                }
                o.data.insert("faces".into(), json!(faces));
            }
            "top" | "height" | "hole" if is_mesh => {
                let v = c.num(w)?;
                o.data.insert(w.into(), json!(v));
            }
            "axis" if o.kind == "prism" => {
                let a = c.next().unwrap_or("").to_lowercase();
                if !["x", "y", "z"].contains(&a.as_str()) {
                    return Err("'axis' is x, y or z".into());
                }
                o.data.insert("axis".into(), json!(a));
            }
            "radius" | "bevel" | "extrude" if !is_mesh => {
                let v = c.num(w)?;
                o.data.insert(w.into(), json!(v));
            }
            "closed" if o.kind == "tube" => {
                o.data.insert("closed".into(), json!(true));
            }
            "align" if o.kind == "text" => {
                let a = c.next().unwrap_or("").to_uppercase();
                o.data.insert("align".into(), json!(a));
            }
            "font" if o.kind == "text" => {
                let f = c.name("font")?;
                o.data.insert("font".into(), json!(f));
            }
            "smooth" => {
                let angle = match c.peek() {
                    Some(Val::Num(Num::Fixed(a), _)) => {
                        c.next();
                        a
                    }
                    _ => 180.0,
                };
                o.out.insert("smooth".into(), json!(angle));
            }
            "strength" | "cone" | "blend" if o.kind == "light" => {
                let v = c.num(w)?;
                o.data.insert(w.into(), json!(v));
            }
            "color" if o.kind == "light" => {
                let v = c.color("color")?;
                o.data.insert("color".into(), json!(v));
            }
            "ortho" if o.kind == "camera" => {
                if c.words.get(c.i) == Some(&"scale") {
                    c.next();
                }
                let v = c.num("ortho")?;
                o.data.insert("ortho".into(), json!(v));
            }
            "lens" if o.kind == "camera" => {
                let v = c.num("lens")?;
                o.data.insert("lens".into(), json!(v));
            }
            "clip" if o.kind == "camera" => {
                let v = [c.num("clip")?, c.num("clip")?];
                o.data.insert("clip".into(), json!(v));
            }
            "dof" if o.kind == "camera" => {
                // `dof Hero 1.8`: focus object and f-stop.
                let n = c.name("dof")?;
                o.refs.push(("dof", n.clone()));
                let stop = if let Some(Val::Num(Num::Fixed(f), _)) = c.peek() {
                    c.next();
                    f
                } else {
                    2.8
                };
                o.data.insert("dof".into(), json!([n, stop]));
            }
            f if FLAGS.contains(&f) => {
                o.out.insert(f.into(), json!(true));
            }
            "cube" | "sphere" | "arrows" | "single_arrow" | "circle" if o.kind == "empty" => {
                o.data.insert("display".into(), json!(w));
            }
            _ => {
                let what = match value(w) {
                    Ok(Val::Word(_)) if OBJECT_WORDS.contains(&w) => format!("'{w}' doesn't apply to a {}", o.kind),
                    Ok(Val::Word(_)) => {
                        let hint = did_you_mean(w, OBJECT_WORDS.iter().copied());
                        if SECTIONS.contains(&w) {
                            format!("put '|' before '{w}'")
                        } else {
                            format!("unknown word '{w}'{hint}")
                        }
                    }
                    _ => format!("'{w}' has no word before it saying what it is (at, size, rot, ...)"),
                };
                return Err(what);
            }
        }
    }
    Ok(())
}

/// One `|` section: `mods ...`, `mats ...`, `parent X`, ...
fn object_section(o: &mut Object, s: &str) -> Res<()> {
    let (word, rest) = s.split_once(char::is_whitespace).unwrap_or((s, ""));
    let rest = rest.trim();
    let flags = words(s.strip_prefix("flags ").unwrap_or(s));
    if flags.first().is_some_and(|f| FLAGS.contains(f)) {
        for f in flags {
            if !FLAGS.contains(&f) {
                return Err(format!("unknown flag '{f}'"));
            }
            o.out.insert(f.into(), json!(true));
        }
        return Ok(());
    }
    if rest.is_empty() && SECTIONS.contains(&word) {
        return Err(format!("'{word}' is empty"));
    }
    match word {
        "mods" | "constraints" => {
            let list: Vec<Value> = split_top(rest, ',').into_iter().map(|p| call(p, o)).collect::<Res<_>>()?;
            o.out.insert(word.into(), json!(list));
        }
        "mats" => {
            let list: Vec<Value> = split_top(rest, ',')
                .into_iter()
                .map(|m| {
                    if m.starts_with('#') {
                        let c = hex(m).ok_or_else(|| format!("bad color '{m}'"))?;
                        return Ok(json!({ "name": m.trim_start_matches('#'), "color": c }));
                    }
                    name_of(m.strip_prefix("material:").unwrap_or(m)).map(|n| json!({ "name": n }))
                })
                .collect::<Res<_>>()?;
            o.out.insert("mats".into(), json!(list));
        }
        "parent" => o.parent = Some(name_of(rest.strip_prefix("object:").unwrap_or(rest))?),
        "props" | "set" => {
            let mut m = Map::new();
            for p in split_top(rest, ',') {
                let (k, v) = p.split_once('=').ok_or_else(|| format!("'{word}' needs name=value, not '{p}'"))?;
                m.insert(name_of(k)?, value(v)?.json()?);
            }
            o.out.insert(word.into(), json!(m));
        }
        "keys" => {
            let k = keys(rest)?;
            o.out.insert("keys".into(), k);
        }
        _ => {
            return Err(format!(
                "unknown section '{word}'{}; after '|' use {}, or hidden, hide_render",
                did_you_mean(word, SECTIONS.iter().copied()),
                SECTIONS.join(", ")
            ))
        }
    }
    Ok(())
}

/// `Bevel(width 0.1, segments 3)`, `Boolean(difference, -> Cutter)`, `Track To(-> X)`.
fn call(s: &str, o: &mut Object) -> Res<Value> {
    let (name, args) = match find_top(s, "(") {
        Some(i) => {
            let inner = inside(&s[i..], '(', ')').ok_or_else(|| format!("unexpected text after ')' in '{s}'"))?;
            (s[..i].trim(), inner)
        }
        None => (s, ""),
    };
    let mut out = Vec::new();
    for a in split_top(args, ',') {
        if let Some(r) = a.strip_prefix("->") {
            let r = r.trim();
            let (kind, n) = match r.split_once(':') {
                Some((k, n)) if ["object", "collection", "nodegroup", "material", "image"].contains(&k) => (k, n),
                _ => ("", r),
            };
            // `-> object:Rig:Bone` names a bone as well.
            let n = name_of(n)?;
            if matches!(kind, "" | "object") {
                o.refs.push(("->", n.clone()));
            }
            out.push(json!({ "ref": n, "kind": kind }));
        } else if let Some((k, v)) = find_top(a, "=").map(|i| (&a[..i], &a[i + 1..])) {
            out.push(json!({ "key": name_of(k)?, "value": value(v)?.json()? }));
        } else {
            let w: Vec<Value> = words(a).into_iter().map(|w| value(w)?.json()).collect::<Res<_>>()?;
            out.push(json!({ "words": w }));
        }
    }
    Ok(json!({ "type": name_of(name)?, "args": out }))
}

/// `at 1:(0,0,0) 60:(0,0,3), rot 1:0 60:360 linear loop`.
fn keys(s: &str) -> Res<Value> {
    let mut out = Vec::new();
    for ch in split_top(s, ',') {
        let mut path: Option<&str> = None;
        let mut pts = Vec::new();
        let (mut interp, mut cycle) = (None, false);
        for w in words(ch) {
            let pair = w.split_once(':').and_then(|(f, v)| Some((plain_number(f)?, v)));
            match (pair, path) {
                (Some((frame, v)), Some(p)) => {
                    let v = value(v)?;
                    let v = match (p, &v) {
                        ("rot", Val::Num(Num::Fixed(z), _)) => json!([0.0, 0.0, z]),
                        ("scale", Val::Num(Num::Fixed(s), _)) => json!([s, s, s]),
                        ("at" | "rot" | "scale", _) => {
                            json!(v
                                .fixed_list()
                                .filter(|l| l.len() == 3)
                                .ok_or_else(|| format!("'{p}' keys need (x, y, z)"))?)
                        }
                        _ => v.json()?,
                    };
                    pts.push(json!([frame, v]));
                }
                (None, None) => path = Some(w),
                (None, Some(_)) => match w {
                    "linear" | "constant" | "bezier" => interp = Some(w.to_uppercase()),
                    "loop" => cycle = true,
                    _ => return Err(format!("'{w}' in keys: expected frame:value, linear, constant, bezier or loop")),
                },
                (Some(_), None) => return Err("keys need a channel first: at, rot, scale or a property path".into()),
            }
        }
        let path = path.ok_or("empty keys")?;
        if pts.is_empty() {
            return Err(format!("no keys for '{path}'; write {path} 1:... 60:..."));
        }
        out.push(json!({ "path": path, "keys": pts, "interp": interp, "loop": cycle }));
    }
    Ok(json!(out))
}

impl Object {
    /// Works out where every copy goes.
    fn place(&self) -> Res<Vec<Value>> {
        let mut rng = Rng::new(&self.name, self.seed);
        let mut spots: Vec<([f64; 3], f64)> = Vec::new();
        let count = self.counts.iter().try_fold(1usize, |a, b| a.checked_mul(*b)).unwrap_or(usize::MAX);
        if count > MAX_COPIES {
            return Err(format!("{count} copies is too many (at most {MAX_COPIES})"));
        }
        if let Some(area) = &self.scatter {
            let half = |i: usize| area.get(i).copied().unwrap_or(0.0) / 2.0;
            let mut tries = 0;
            while spots.len() < count {
                tries += 1;
                if tries > 2000 + count * 200 {
                    return Err(format!(
                        "only {} of {count} copies fit with gap {}; use fewer, a larger area or a smaller gap",
                        spots.len(),
                        self.gap
                    ));
                }
                let p = [0, 1, 2].map(|i| rng.between(-half(i), half(i)));
                if p[0].hypot(p[1]) < self.clear {
                    continue;
                }
                let clear = |q: &[f64; 3]| (0..3).map(|i| (p[i] - q[i]).powi(2)).sum::<f64>().sqrt() >= self.gap;
                if self.gap <= 0.0 || spots.iter().all(|(q, _)| clear(q)) {
                    spots.push((p, 0.0));
                }
            }
        } else if let Some(r) = self.ring {
            for i in 0..count {
                let a = std::f64::consts::TAU * i as f64 / count as f64;
                let up = self.step.get(2).copied().unwrap_or(0.0) * i as f64;
                spots.push(([r * a.cos(), r * a.sin(), up], a.to_degrees()));
            }
        } else if self.counts.len() > 1 {
            let n = |i: usize| self.counts.get(i).copied().unwrap_or(1);
            for k in 0..n(2) {
                for j in 0..n(1) {
                    for i in 0..n(0) {
                        let p = [i, j, k];
                        spots.push(([0, 1, 2].map(|a| p[a] as f64 * self.step[a]), 0.0));
                    }
                }
            }
        } else {
            let s = |a: usize| self.step.get(a).copied().unwrap_or(0.0);
            spots.extend((0..count).map(|i| ([0, 1, 2].map(|a| i as f64 * s(a)), 0.0)));
        }

        // One copy per combination of signs; `±0` would only make duplicates.
        let sided: Vec<usize> = (0..3).filter(|&i| matches!(self.at[i], Num::Sides(_, v, _) if v != 0.0)).collect();
        let turned = self.rot.iter().chain(&self.scale).any(|n| matches!(n, Num::Sides(_, v, _) if *v != 0.0));
        // Without one in `at`, ± in rot or scale makes two copies in the same place, like crossed logs.
        let alone = turned && sided.is_empty();
        let signs = if alone { 1 } else { sided.len() };
        if spots.len() << signs > MAX_COPIES {
            return Err(format!("too many copies (at most {MAX_COPIES})"));
        }
        let mut out = Vec::new();
        for (p, turn) in spots {
            for combo in 0..1usize << signs {
                let mut sign = [1.0f64; 3];
                for (b, &axis) in sided.iter().enumerate() {
                    if combo >> b & 1 == 1 {
                        sign[axis] = -1.0;
                    }
                }
                let side = |axis: usize| match sided.first() {
                    None if alone && combo == 1 => -1.0,
                    None => 1.0,
                    Some(_) if sided.contains(&axis) => sign[axis],
                    Some(&first) => sign[first],
                };
                let mut num = |n: Num, side: f64| match n {
                    Num::Fixed(v) => v,
                    Num::Sides(mid, v, flip) => mid + v * side * if flip { -1.0 } else { 1.0 },
                    Num::Range(a, b) => rng.between(a, b),
                };
                let at: Vec<f64> = (0..3).map(|i| num(self.at[i], sign[i]) + p[i]).collect();
                // Turning about X leans along Y, and the other way round.
                let lean = |i: usize| side([1, 0, 0][i]);
                let mut rot: Vec<f64> = (0..3).map(|i| num(self.rot[i], lean(i))).collect();
                rot[2] += turn;
                let scale: Vec<f64> = match self.scale[..] {
                    [s] => vec![num(s, side(0)); 3],
                    _ => (0..3).map(|i| num(self.scale[i], side(i))).collect(),
                };
                let clean = |v: Vec<f64>| v.into_iter().map(crate::fmt::round6).collect::<Vec<_>>();
                out.push(json!({ "at": clean(at), "rot": clean(rot), "scale": clean(scale) }));
            }
        }
        Ok(out)
    }
}

// ------------------------------------------------------------------ nodes

/// `key=value` / `key<-Node.Socket` text, split into key and optional `[i]` index.
fn socket_key(s: &str) -> Res<(String, Option<usize>)> {
    let s = s.trim();
    if let Some((base, i)) = s.strip_suffix(']').and_then(|k| k.rsplit_once('[')) {
        if let Ok(i) = i.parse() {
            return Ok((name_of(base)?, Some(i)));
        }
    }
    Ok((name_of(s)?, None))
}

/// Removes a trailing `(word)` if it is there.
fn take_tag(s: &mut &str, tag: &str) -> bool {
    match s.strip_suffix(tag) {
        Some(r) => {
            *s = r.trim_end();
            true
        }
        None => false,
    }
}

/// `Name: Type(SETTING)[datablock] "label" (muted) | Input=1, Input<-Other.Socket`
fn node(line: usize, text: &str, names: &[String]) -> Res<Value> {
    let i = find_top(text, ":").ok_or("expected 'Name: NodeType(SETTINGS) | Input=value, Input<-Node.Output'")?;
    let name = name_of(&text[..i])?;
    let body = text[i + 1..].trim();
    let (head, inputs) = match find_top(body, "|") {
        Some(b) => (body[..b].trim(), body[b + 1..].trim()),
        None => (body, ""),
    };
    let mut head = head;
    let active = take_tag(&mut head, "(active)");
    let mut label = None;
    if head.ends_with('"') {
        let mut quote = None;
        scan(head, |i, c, d| {
            if c == '"' && d == 0 {
                quote = Some(i);
            }
            false
        });
        if let Some(q) = quote {
            label = Some(name_of(&head[q..])?);
            head = head[..q].trim_end();
        }
    }
    let muted = take_tag(&mut head, "(muted)");
    let mut uses = None;
    if head.ends_with(']') {
        if let Some(b) = find_top(head, "[") {
            uses = Some(name_of(&head[b + 1..head.len() - 1])?);
            head = head[..b].trim_end();
        }
    }
    let mut settings = Vec::new();
    if let Some(b) = find_top(head, "(") {
        let inner = inside(&head[b..], '(', ')').ok_or_else(|| format!("unexpected text after ')' in '{head}'"))?;
        let mut inner = words(inner).into_iter().peekable();
        while let Some(w) = inner.next() {
            if w == "stops" {
                // A color ramp: `stops 0:#000 0.4:(1, 0.5, 0)`
                let mut stops = Vec::new();
                while let Some((at, color)) = inner.peek().and_then(|w| w.split_once(':')) {
                    let bad = || format!("a color stop is position:color, like 0.5:#ffaa00, not '{at}:{color}'");
                    let at = plain_number(at).ok_or_else(bad)?;
                    stops.push(json!([at, value(color)?.color().ok_or_else(bad)?]));
                    inner.next();
                }
                if stops.is_empty() {
                    return Err("'stops' needs position:color pairs, like stops 0:#000 1:#fff".into());
                }
                settings.push(json!({ "stops": stops }));
                continue;
            }
            settings.push(match find_top(w, "=") {
                Some(e) => json!({ "key": name_of(&w[..e])?, "value": value(&w[e + 1..])?.json()? }),
                None => json!({ "word": value(w)?.json()? }),
            });
        }
        head = head[..b].trim_end();
    }
    if head.is_empty() {
        return Err("the node has no type; write 'Name: NodeType | ...'".into());
    }
    let mut ins = Vec::new();
    for part in split_top(inputs, ',') {
        let mut part = part;
        if let Some(a) = find_top(part, "<-") {
            let muted = take_tag(&mut part, "(muted)");
            let (key, index) = socket_key(&part[..a])?;
            let (from, socket) = link_source(part[a + 2..].trim(), names)?;
            let (socket, si) = socket_key(socket)?;
            ins.push(json!({ "key": key, "index": index, "from": from, "socket": socket, "socket_index": si, "muted": muted }));
        } else if let Some(e) = find_top(part, "=") {
            let (key, index) = socket_key(&part[..e])?;
            ins.push(json!({ "key": key, "index": index, "value": value(&part[e + 1..])?.json()? }));
        } else {
            return Err(format!("'{part}': expected Input=value or Input<-Node.Output"));
        }
    }
    Ok(json!({
        "line": line, "name": name, "type": head, "settings": settings, "uses": uses,
        "label": label, "muted": muted, "active": active, "inputs": ins,
    }))
}

/// Splits `Node.Socket`. Node names may contain dots (`Math.001.Value`), so the
/// longest name in the tree that fits wins. The socket may be left out.
fn link_source<'a>(s: &'a str, names: &[String]) -> Res<(String, &'a str)> {
    if s.starts_with('"') {
        let mut end = 1;
        let mut escaped = false;
        for (i, c) in s.char_indices().skip(1) {
            if !escaped && c == '"' {
                end = i + 1;
                break;
            }
            escaped = !escaped && c == '\\';
        }
        let n = name_of(&s[..end])?;
        return Ok((n, s[end..].strip_prefix('.').unwrap_or("")));
    }
    let fits = |n: &&String| s == n.as_str() || s.strip_prefix(n.as_str()).is_some_and(|r| r.starts_with('.'));
    if let Some(n) = names.iter().filter(fits).max_by_key(|n| n.len()) {
        return Ok((n.clone(), s[n.len()..].strip_prefix('.').unwrap_or("")));
    }
    let guess = s.rsplit_once('.').map_or(s, |(n, _)| n);
    Err(format!("no node '{guess}' in this tree{}", did_you_mean(guess, names.iter().map(String::as_str))))
}

/// `Geometry, Density:Float=10, Panel{...}` as a list of sockets.
fn interface(s: &str) -> Res<Value> {
    let mut out = Vec::new();
    for p in split_top(s, ',') {
        if let Some(b) = find_top(p, "{") {
            let inner = inside(&p[b..], '{', '}').ok_or_else(|| format!("unexpected text after '}}' in '{p}'"))?;
            out.push(json!({ "panel": name_of(&p[..b])?, "items": interface(inner)? }));
            continue;
        }
        let (decl, default) = match find_top(p, "=") {
            Some(e) => (&p[..e], Some(value(&p[e + 1..])?)),
            None => (p, None),
        };
        let (n, ty) = match find_top(decl, ":") {
            Some(c) => (name_of(&decl[..c])?, decl[c + 1..].trim().to_string()),
            None => {
                let n = name_of(decl)?;
                let ty = match &default {
                    Some(Val::Color(_)) => "Color",
                    Some(Val::List(_)) => "Vector",
                    Some(Val::Str(_)) => "String",
                    Some(Val::Word(w)) if w == "true" || w == "false" => "Bool",
                    None if ["Geometry", "Mesh", "Curve", "Points", "Instances"].contains(&n.as_str()) => "Geometry",
                    None if n == "Color" => "Color",
                    _ => "Float",
                };
                (n, ty.to_string())
            }
        };
        let default = default.map(|d| d.json()).transpose()?;
        out.push(json!({ "name": n, "type": ty, "default": default }));
    }
    Ok(json!(out))
}

/// `in [...] out [...]` anywhere in a node group header or `interface:` line.
fn read_interface(s: &str, out: &mut Map<String, Value>) -> Res<()> {
    for dir in ["in", "out"] {
        let w = words(s);
        if let Some(i) = w.iter().position(|x| *x == dir) {
            let list = w.get(i + 1).and_then(|l| inside(l, '[', ']')).ok_or_else(|| format!("'{dir}' needs [...]"))?;
            out.insert(dir.into(), interface(list)?);
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ the file

#[derive(Default)]
struct Parser {
    problems: Vec<Problem>,
    scene: Option<Value>,
    world: Option<Value>,
    materials: Vec<Value>,
    node_groups: Vec<Value>,
    collections: Vec<Value>,
    objects: Vec<(Object, Option<usize>)>,
    /// Names of things whose own line has a problem; using them is not another one.
    broken: HashSet<String>,
}

/// A `scene`/`world`/`material`/`nodegroup` header: name (may be empty) and the rest.
fn header<'a>(text: &'a str, word: &str) -> Option<Res<(String, &'a str)>> {
    let r = text.strip_prefix(word)?;
    let (name, rest) = if let Some(r) = r.strip_prefix(':') {
        if r.is_empty() || r.starts_with(char::is_whitespace) {
            ("", r)
        } else {
            (r, "") // `material:Rock (shader tree, ...)`, as printed by `nodes`
        }
    } else if r.is_empty() {
        ("", "")
    } else if r.starts_with(char::is_whitespace) {
        match find_top(r, ":") {
            Some(i) => (&r[..i], &r[i + 1..]),
            None => (r, ""),
        }
    } else {
        return None;
    };
    // A trailing `(active)`, `(geometry)`, `(shader tree, 3 nodes, ...)`.
    let name = match name.trim().strip_suffix(')').and_then(|n| n.rfind(" (")) {
        Some(i) if !name.trim().starts_with('"') || name.trim()[..i].ends_with('"') => &name.trim()[..i],
        _ => name,
    };
    Some(name_of(name).map(|n| (n, rest.trim())))
}

/// `color #c22, roughness 0.4` or `Base Color=#c22` as `[name, [values]]`.
fn settings(s: &str) -> Res<Vec<Value>> {
    let mut out = Vec::new();
    for p in split_top(s, ',') {
        if let Some(e) = find_top(p, "=") {
            out.push(json!([name_of(&p[..e])?, [value(&p[e + 1..])?.json()?]]));
            continue;
        }
        let w = words(p);
        let vals: Vec<Val> = w.iter().map(|x| value(x)).collect::<Res<_>>()?;
        let names = vals.iter().take_while(|v| matches!(v, Val::Word(x) if x != "true" && x != "false")).count();
        if names == 0 {
            return Err(format!("'{p}' has no name; write e.g. 'roughness 0.4'"));
        }
        let vals: Vec<Value> = vals[names..].iter().map(Val::json).collect::<Res<_>>()?;
        out.push(json!([w[..names].join(" "), vals]));
    }
    Ok(out)
}

impl Parser {
    fn problem(&mut self, line: usize, msg: impl Into<String>) {
        self.problems.push(Problem { line, msg: msg.into() });
    }

    fn keep<T>(&mut self, line: usize, r: Res<T>) -> Option<T> {
        r.map_err(|e| self.problem(line, e)).ok()
    }

    fn statements(&mut self, v: &[Stmt], coll: Option<usize>) {
        for s in v {
            let text = s.text.as_str();
            let plural = text.split([' ', ':']).next().unwrap_or("");
            if matches!(plural, "materials") && text.ends_with(':') {
                for m in &s.children {
                    let (name, rest) = match find_top(&m.text, ":") {
                        Some(i) => (name_of(&m.text[..i]), m.text[i + 1..].trim()),
                        None => (name_of(&m.text), ""),
                    };
                    if let Some(n) = self.keep(m.line, name) {
                        self.material(m, n, rest);
                    }
                }
                continue;
            }
            if let Some(h) = header(text, "scene") {
                if let Some((name, rest)) = self.keep(s.line, h) {
                    self.scene(s, &name, rest);
                }
            } else if let Some(h) = header(text, "world") {
                if let Some((name, rest)) = self.keep(s.line, h) {
                    self.world(s, &name, rest);
                }
            } else if let Some(h) = header(text, "material") {
                if let Some((name, rest)) = self.keep(s.line, h) {
                    self.material(s, name, rest);
                }
            } else if let Some(h) = header(text, "nodegroup") {
                if let Some((name, rest)) = self.keep(s.line, h) {
                    self.node_group(s, name, rest);
                }
            } else if let Some((name, flags)) = collection_head(text) {
                self.collection(s, name, flags, coll);
            } else {
                self.object(s, coll);
            }
        }
    }

    fn collection(&mut self, s: &Stmt, name: &str, flags: &str, parent: Option<usize>) {
        if name == "Scene Collection" {
            return self.statements(&s.children, parent);
        }
        let Some(name) = self.keep(s.line, name_of(name)) else { return };
        let flags: Vec<String> = words(flags).into_iter().map(str::to_string).collect();
        const KNOWN: &[&str] = &["exclude", "hidden", "hide_render", "hide_viewport", "hide_select"];
        for f in &flags {
            if !KNOWN.contains(&f.as_str()) {
                self.problem(s.line, format!("unknown collection flag '{f}'; use {}", KNOWN.join(", ")));
            }
        }
        // The same name again adds to the collection.
        let found = self.collections.iter().position(|c| c["name"] == json!(name));
        let i = found.unwrap_or_else(|| {
            self.collections.push(json!({ "line": s.line, "name": name, "parent": parent, "flags": flags }));
            self.collections.len() - 1
        });
        self.statements(&s.children, Some(i));
    }

    fn object(&mut self, s: &Stmt, coll: Option<usize>) {
        let Some(i) = find_top(&s.text, ":") else {
            let hint = "expected 'Name: kind ...', 'Collection/', or scene, world, material, nodegroup";
            return self.problem(s.line, format!("can't read '{}'; {hint}", s.text));
        };
        let r = parse_object(s.line, s.text[..i].trim(), s.text[i + 1..].trim());
        let Some(o) = self.keep(s.line, r) else {
            // Remember what it would have made, so one mistake is one message.
            self.broken.extend(name_of(split_count(s.text[..i].trim()).0).ok());
            let from = self.objects.len();
            self.statements(&s.children, coll);
            self.broken.extend(self.objects.drain(from..).map(|(o, _)| o.name));
            return;
        };
        // Indented objects are children of the object above them.
        let parent = o.name.clone();
        self.objects.push((o, coll));
        let from = self.objects.len();
        self.statements(&s.children, coll);
        for (c, _) in &mut self.objects[from..] {
            if c.parent.is_none() {
                if c.out.contains_key("on") {
                    self.problems.push(Problem {
                        line: c.line,
                        msg: format!("'on' can't be used on a child of '{parent}'; give z in 'at' instead"),
                    });
                }
                c.parent = Some(parent.clone());
            }
        }
    }

    fn scene(&mut self, s: &Stmt, name: &str, rest: &str) {
        if self.scene.is_some() {
            return self.problem(s.line, "only one scene can be built per file");
        }
        let mut m = Map::new();
        m.insert("line".into(), json!(s.line));
        if !name.is_empty() {
            m.insert("name".into(), json!(name));
        }
        let mut c = Cursor { words: words(rest), i: 0 };
        while let Some(w) = c.next() {
            let r = scene_word(&mut m, w, &mut c);
            self.keep(s.line, r);
        }
        self.scene = Some(json!(m));
        // The summary indents the collection tree under the scene.
        self.statements(&s.children, None);
    }

    fn world(&mut self, s: &Stmt, name: &str, rest: &str) {
        if self.world.is_some() {
            return self.problem(s.line, "only one world can be built per file");
        }
        let name = if name.is_empty() { "World" } else { name };
        // The summary writes `color (...) strength 2`, without a comma.
        let rest = rest.replace(") strength", "), strength");
        let Some(inputs) = self.keep(s.line, settings(&rest)) else { return };
        let nodes = self.nodes(&s.children);
        self.world = Some(json!({ "line": s.line, "name": name, "inputs": inputs, "nodes": nodes }));
    }

    fn material(&mut self, s: &Stmt, name: String, rest: &str) {
        if name.is_empty() {
            return self.problem(s.line, "the material needs a name");
        }
        if self.materials.iter().any(|m| m["name"] == json!(name)) {
            return self.problem(s.line, format!("material '{name}' is defined twice"));
        }
        let Some(inputs) = self.keep(s.line, settings(rest)) else {
            self.broken.insert(name);
            return;
        };
        let nodes = self.nodes(&s.children);
        self.materials.push(json!({ "line": s.line, "name": name, "inputs": inputs, "nodes": nodes }));
    }

    fn node_group(&mut self, s: &Stmt, name: String, rest: &str) {
        if name.is_empty() {
            return self.problem(s.line, "the node group needs a name");
        }
        if self.node_groups.iter().any(|m| m["name"] == json!(name)) {
            return self.problem(s.line, format!("node group '{name}' is defined twice"));
        }
        if s.text.contains("(compositor") {
            return self.problem(s.line, "compositor node groups can't be built, only geometry and shader ones");
        }
        let kind = if s.text.contains("(shader") { "shader" } else { "geometry" };
        let mut m = Map::new();
        let r = read_interface(rest, &mut m);
        self.keep(s.line, r);
        if let Some(i) = s.children.iter().find(|c| c.text.starts_with("interface:")) {
            let r = read_interface(&i.text["interface:".len()..], &mut m);
            self.keep(i.line, r);
        }
        m.insert("line".into(), json!(s.line));
        m.insert("name".into(), json!(name));
        m.insert("kind".into(), json!(kind));
        m.insert("nodes".into(), self.nodes(&s.children));
        self.node_groups.push(json!(m));
    }

    fn nodes(&mut self, v: &[Stmt]) -> Value {
        let v: Vec<&Stmt> = v.iter().filter(|s| !s.text.starts_with("interface:")).collect();
        let mut names: Vec<String> =
            v.iter().filter_map(|s| find_top(&s.text, ":").and_then(|i| name_of(&s.text[..i]).ok())).collect();
        let mut seen = HashSet::new();
        for (s, n) in v.iter().zip(&names) {
            if !seen.insert(n.clone()) {
                self.problem(s.line, format!("node '{n}' is defined twice"));
            }
        }
        // `Group Input` may be used without being declared.
        if !names.iter().any(|n| n == "Group Input") {
            names.push("Group Input".into());
        }
        let mut out = Vec::new();
        for s in v {
            if let Some(c) = s.children.first() {
                self.problem(c.line, "nothing can be nested under a node");
            }
            if let Some(n) = self.keep(s.line, node(s.line, &s.text, &names)) {
                out.push(n);
            }
        }
        json!(out)
    }

    fn finish(mut self) -> Result<Value, Vec<Problem>> {
        let mut first: HashMap<String, usize> = HashMap::new();
        let mut twice = Vec::new();
        for (i, (o, _)) in self.objects.iter().enumerate() {
            if let Some(j) = first.get(&o.name) {
                let (l, n) = (self.objects[*j].0.line, &o.name);
                twice.push(Problem { line: o.line, msg: format!("object '{n}' is already defined on line {l}") });
            } else {
                first.insert(o.name.clone(), i);
            }
        }
        self.problems.extend(twice);
        // Longer names are cut by Blender before version 5, and then nothing finds them.
        const NAME_MAX: usize = 63;
        let named = self.objects.iter().map(|(o, _)| (o.line, o.name.clone()));
        let others = [&self.materials, &self.node_groups, &self.collections];
        let others = others
            .into_iter()
            .flatten()
            .map(|v| (v["line"].as_u64().unwrap_or(0) as usize, v["name"].as_str().unwrap_or("").to_string()));
        let mut names = Vec::new();
        for (line, n) in named.chain(others) {
            if n.is_empty() {
                names.push(Problem { line, msg: "the name is missing".into() });
            } else if n.len() + 4 > NAME_MAX {
                names.push(Problem { line, msg: format!("the name is too long (at most {} bytes)", NAME_MAX - 4) });
            }
        }
        self.problems.extend(names);

        // Copies, then names. A child of something with copies goes on every copy.
        let mut taken: HashSet<String> = first.keys().cloned().collect();
        let mut placed: Vec<Option<Vec<Value>>> = (0..self.objects.len()).map(|_| None).collect();
        let mut total = 0usize;
        for start in 0..self.objects.len() {
            let mut chain = vec![start];
            while let Some(p) = self.objects[chain[chain.len() - 1]].0.parent.as_ref().and_then(|p| first.get(p)) {
                if chain.contains(p) {
                    let o = &self.objects[start].0;
                    self.problems.push(Problem { line: o.line, msg: format!("'{}' is its own ancestor", o.name) });
                    return Err(sorted(self.problems));
                }
                chain.push(*p);
            }
            for &i in chain.iter().rev() {
                if placed[i].is_some() {
                    continue;
                }
                let o = &self.objects[i].0;
                let own = match o.place() {
                    Ok(v) => v,
                    Err(msg) => {
                        self.problems.push(Problem { line: o.line, msg });
                        vec![]
                    }
                };
                let moves =
                    o.out.get("keys").and_then(Value::as_array).is_some_and(|k| k.iter().any(|c| c["path"] == "at"));
                if moves && own.len() > 1 {
                    let msg = "'keys at' would move every copy to one place; animate a parent empty instead".into();
                    self.problems.push(Problem { line: o.line, msg });
                }
                let parents: Vec<Value> = match &o.parent {
                    None => vec![Value::Null],
                    Some(p) => match first.get(p) {
                        Some(j) => placed[*j].iter().flatten().map(|c| c["name"].clone()).collect(),
                        None => vec![json!(p)], // one named copy (`Lamp.001`), checked below
                    },
                };
                total = total.saturating_add(own.len().saturating_mul(parents.len()));
                if total > MAX_COPIES {
                    self.problems
                        .push(Problem { line: o.line, msg: format!("more than {MAX_COPIES} objects in total") });
                    return Err(sorted(self.problems));
                }
                let mut list = Vec::new();
                let mut n = 0;
                for p in &parents {
                    for c in &own {
                        let mut name = o.name.clone();
                        while !list.is_empty() && taken.contains(&name) {
                            n += 1;
                            name = format!("{}.{n:03}", o.name);
                        }
                        taken.insert(name.clone());
                        let mut c = c.clone();
                        c["name"] = json!(name);
                        c["parent"] = p.clone();
                        list.push(c);
                    }
                }
                placed[i] = Some(list);
            }
        }

        // References.
        let colls: Vec<&str> = self.collections.iter().filter_map(|c| c["name"].as_str()).collect();
        let groups: Vec<&str> = self.node_groups.iter().filter_map(|c| c["name"].as_str()).collect();
        let mats: Vec<&str> = self.materials.iter().filter_map(|c| c["name"].as_str()).collect();
        let mut bad = Vec::new();
        let object_names = || first.keys().map(String::as_str);
        for (o, _) in &self.objects {
            let mut miss = |what: &str, n: &str, kind: &str, hint: String| {
                if self.broken.contains(n.split(':').next().unwrap_or(n)) {
                    return;
                }
                bad.push(Problem { line: o.line, msg: format!("{what} '{n}': no such {kind}{hint}") });
            };
            for (what, n) in &o.refs {
                // `-> Rig:Bone`
                let ob = n.split(':').next().unwrap_or(n);
                match *what {
                    "instancing" => {
                        if !colls.contains(&n.as_str()) {
                            miss(what, n, "collection", did_you_mean(n, colls.iter().copied()));
                        }
                    }
                    "->" if colls.contains(&n.as_str())
                        || groups.contains(&n.as_str())
                        || mats.contains(&n.as_str()) => {}
                    _ if !taken.contains(ob) && !taken.contains(n) => {
                        miss(what, n, "object", did_you_mean(n, object_names()));
                    }
                    _ => {}
                }
            }
            if let Some(p) = o.parent.as_ref().filter(|p| !taken.contains(*p)) {
                miss("parent", p, "object", did_you_mean(p, object_names()));
            }
            for m in o.out.get("mats").and_then(Value::as_array).into_iter().flatten() {
                let n = m["name"].as_str().unwrap_or("");
                if m.get("color").is_none() && !mats.contains(&n) {
                    miss("material", n, "material", did_you_mean(n, mats.iter().copied()));
                }
            }
        }
        if let Some(c) = self.scene.as_ref().and_then(|s| s["camera"].as_str()) {
            let line = self.scene.as_ref().and_then(|s| s["line"].as_u64()).unwrap_or(1) as usize;
            if !self.broken.contains(c) && !self.objects.iter().any(|(o, _)| o.name == c && o.kind == "camera") {
                let cams = self.objects.iter().filter(|(o, _)| o.kind == "camera").map(|(o, _)| o.name.as_str());
                bad.push(Problem { line, msg: format!("camera '{c}': no such camera{}", did_you_mean(c, cams)) });
            }
        }
        self.problems.extend(bad);
        if self.world.is_none()
            && self.objects.is_empty()
            && self.materials.is_empty()
            && self.node_groups.is_empty()
            && self.problems.is_empty()
        {
            self.problems.push(Problem { line: 1, msg: "nothing to build".into() });
        }
        if !self.problems.is_empty() {
            return Err(sorted(self.problems));
        }

        let objects: Vec<Value> = self
            .objects
            .into_iter()
            .zip(placed)
            .map(|((o, coll), copies)| {
                let mut m = o.out;
                m.insert("line".into(), json!(o.line));
                m.insert("name".into(), json!(o.name));
                m.insert("kind".into(), json!(o.kind));
                m.insert("data".into(), json!(o.data));
                m.insert("collection".into(), json!(coll));
                m.insert("copies".into(), json!(copies.unwrap_or_default()));
                json!(m)
            })
            .collect();
        Ok(json!({
            "scene": self.scene,
            "world": self.world,
            "materials": self.materials,
            "node_groups": self.node_groups,
            "collections": self.collections,
            "objects": objects,
        }))
    }
}

fn sorted(mut v: Vec<Problem>) -> Vec<Problem> {
    v.sort_by_key(|p| p.line);
    v.dedup();
    v
}

/// `Props/` or `Props/ [hide_render]`.
fn collection_head(text: &str) -> Option<(&str, &str)> {
    if let Some(n) = text.strip_suffix('/') {
        return find_top(n, ":").is_none().then_some((n, ""));
    }
    let i = find_top(text, "/ [")?;
    let flags = inside(&text[i + 2..], '[', ']')?;
    Some((&text[..i], flags))
}

/// One word of a `scene` line, as the summary writes it.
/// The render engine, in any spelling: `EEVEE`, `cycles`, `BLENDER_EEVEE`.
fn engine(w: &str) -> Option<&'static str> {
    let w = w.to_uppercase();
    let w = w.strip_prefix("BLENDER_").unwrap_or(&w);
    ["EEVEE", "Cycles", "Workbench"]
        .into_iter()
        .find(|e| w == e.to_uppercase() || w == format!("{}_NEXT", e.to_uppercase()))
}

fn scene_word(m: &mut Map<String, Value>, w: &str, c: &mut Cursor<'_>) -> Res<()> {
    let set = |m: &mut Map<String, Value>, k: &str, v: Value| {
        m.insert(k.into(), v);
    };
    match w {
        "frames" => {
            let r = c.next().unwrap_or("");
            let f = r.split_once('-').and_then(|(a, b)| Some((a.parse::<i32>().ok()?, b.parse::<i32>().ok()?)));
            let (a, b) = f.filter(|(a, b)| a <= b).ok_or("'frames' needs a range, like 1-120")?;
            set(m, "frames", json!([a, b]));
        }
        _ if engine(w).is_some() => set(m, "engine", json!(engine(w))),
        "camera" => {
            let n = c.name("camera")?;
            set(m, "camera", json!(n));
        }
        "no" if c.words.get(c.i) == Some(&"camera") => {
            c.next();
        }
        "world" => {
            c.next(); // the world block says the rest
        }
        "view" | "look" => {
            let v = c.name(w)?;
            set(m, w, json!(v));
        }
        "exposure" => {
            let v = c.num(w)?;
            set(m, w, json!(v));
        }
        "transparent" => set(m, w, json!(true)),
        "units" => {
            let v = c.name(w)?;
            set(m, w, json!(v));
        }
        "unit" if c.words.get(c.i) == Some(&"scale") => {
            c.next();
            let v = c.num("unit scale")?;
            set(m, "unit_scale", json!(v));
        }
        _ => {
            if let Some(fps) = w.strip_prefix('@').and_then(|f| plain_number(f.strip_suffix("fps").unwrap_or(f))) {
                set(m, "fps", json!(fps));
            } else if let Some([x, y]) = dims(w).as_deref() {
                set(m, "resolution", json!([x, y]));
            } else if let (Some(n), Some(&"samples")) = (plain_number(w), c.words.get(c.i)) {
                c.next();
                set(m, "samples", json!(n));
            } else {
                let known =
                    ["frames", "EEVEE", "Cycles", "Workbench", "camera", "view", "look", "exposure", "transparent"];
                return Err(format!("unknown scene setting '{w}'{}", did_you_mean(w, known)));
            }
        }
    }
    Ok(())
}

/// Scene text from file bytes: UTF-8, or UTF-16 as Windows PowerShell's `>` writes it.
pub fn decode(b: &[u8]) -> Option<String> {
    let utf16 = |b: &[u8], read: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = b.chunks_exact(2).map(|c| read([c[0], c[1]])).collect();
        String::from_utf16(&units).ok()
    };
    match b {
        [0xff, 0xfe, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => std::str::from_utf8(b).ok().map(str::to_string),
    }
}

/// Parses scene text into a build plan, or lists everything wrong with it.
pub fn parse(src: &str) -> Result<Value, Vec<Problem>> {
    let mut p = Parser::default();
    let lines = logical_lines(src, &mut p.problems);
    let first = lines.first().map_or(0, |l| l.indent);
    let mut i = 0;
    let mut tree = nest(&lines, &mut i, first, &mut p.problems);
    while i < lines.len() {
        // A line left of the first one.
        p.problem(lines[i].no, "indentation matches no line above");
        let indent = lines[i].indent;
        tree.extend(nest(&lines, &mut i, indent, &mut p.problems));
    }
    p.statements(&tree, None);
    p.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(s: &str) -> Value {
        parse(s).unwrap_or_else(|e| panic!("{e:?}"))
    }

    fn errors(s: &str) -> Vec<String> {
        parse(s).expect_err("should not parse").into_iter().map(|p| format!("{}: {}", p.line, p.msg)).collect()
    }

    fn at(plan: &Value, object: usize) -> Vec<Vec<f64>> {
        let copies = plan["objects"][object]["copies"].as_array().unwrap();
        copies.iter().map(|c| c["at"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect()).collect()
    }

    #[test]
    fn comments_and_colors() {
        assert_eq!(strip_comment("a: cube | mats #c22 # red"), "a: cube | mats #c22 ");
        assert_eq!(strip_comment("#note"), "");
        assert_eq!(strip_comment("t: text \"a # b\""), "t: text \"a # b\"");
        assert_eq!(hex("#fff"), Some([1.0; 4]));
        assert_eq!(hex("#80808080").map(|c| (c[0] * 1e3).round()), Some(216.0));
        assert_eq!(hex("#12345"), None);
    }

    #[test]
    fn one_object() {
        let p = plan("Box: cube size 2x1x0.5, at (1, 2), rot 45 | mats #c22 | mods Bevel(width 0.1, segments 3)");
        let o = &p["objects"][0];
        assert_eq!(o["kind"], "cube");
        assert_eq!(o["data"]["size"], json!([2.0, 1.0, 0.5]));
        assert_eq!(o["copies"][0]["at"], json!([1.0, 2.0, 0.0]));
        assert_eq!(o["copies"][0]["rot"], json!([0.0, 0.0, 45.0]));
        assert_eq!(o["mods"][0]["type"], "Bevel");
        assert_eq!(o["mods"][0]["args"][0]["words"], json!([{ "word": "width" }, 0.1]));
    }

    #[test]
    fn sides_make_copies() {
        let p = plan("Leg: cube size 0.1x0.1x0.7, at (±0.9, ±0.4, 0.35), rot (±5, ∓5, 0)");
        assert_eq!(at(&p, 0), [[0.9, 0.4, 0.35], [-0.9, 0.4, 0.35], [0.9, -0.4, 0.35], [-0.9, -0.4, 0.35]]);
        let c = &p["objects"][0]["copies"];
        // X rotation follows the Y side, Y rotation the opposite of the X side.
        assert_eq!(c[1]["rot"], json!([5.0, 5.0, 0.0]));
        assert_eq!(c[2]["rot"], json!([-5.0, -5.0, 0.0]));
        assert_eq!(c[3]["name"], "Leg.003");
        assert_eq!(plan("A: cube at (+-1, 0, 0)")["objects"][0]["copies"].as_array().unwrap().len(), 2);
        // A count that only repeats what ± says is fine.
        assert_eq!(at(&plan("Bench x2: cube, at (0, ±2, 0)"), 0), [[0.0, 2.0, 0.0], [0.0, -2.0, 0.0]]);
        assert_eq!(at(&plan("Leg x4: cube, at (±1, ±2, 0)"), 0).len(), 4);
        assert_eq!(at(&plan("A: cube, rot (0, 0, ±0)"), 0).len(), 1);
        // In the same place, but turned: crossed logs.
        for text in ["Log: cylinder, rot (80, 0, ±45)", "Log x2: cylinder, rot (80, 0, ±45)"] {
            let p = plan(text);
            let c = p["objects"][0]["copies"].as_array().unwrap();
            assert_eq!(
                (c.len(), &c[0]["rot"], &c[1]["rot"]),
                (2, &json!([80.0, 0.0, 45.0]), &json!([80.0, 0.0, -45.0]))
            );
        }
        assert_eq!(at(&plan("Log x4: cylinder, rot (80, 0, 0..180)"), 0).len(), 4);
    }

    #[test]
    fn steps_grids_and_rings() {
        assert_eq!(at(&plan("S x3: cube, at (0, 0, 1), step (0, 0.5, 0.2)"), 0)[2], [0.0, 1.0, 1.4]);
        let g = at(&plan("P x2x3: cube, step (2, 3, 0)"), 0);
        assert_eq!((g.len(), g[1].clone(), g[5].clone()), (6, vec![2.0, 0.0, 0.0], vec![2.0, 6.0, 0.0]));
        let r = plan("C x4: cube, ring 2");
        assert_eq!(at(&r, 0)[1], [0.0, 2.0, 0.0]);
        assert_eq!(r["objects"][0]["copies"][1]["rot"], json!([0.0, 0.0, 90.0]));
    }

    #[test]
    fn scatter_is_repeatable_and_keeps_its_gap() {
        let s = "T x40: cone, scatter 20x10 gap 1, scale 0.5..1.5, rot 0..360";
        let (a, b) = (plan(s), plan(s));
        assert_eq!(a, b);
        assert_ne!(a, plan(&format!("{s}, seed 2")));
        let pts = at(&a, 0);
        assert_eq!(pts.len(), 40);
        for (i, p) in pts.iter().enumerate() {
            assert!(p[0].abs() <= 10.0 && p[1].abs() <= 5.0 && p[2] == 0.0);
            assert!(pts[..i].iter().all(|q| ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)).sqrt() > 0.999));
        }
        assert!(errors("T x400: cone, scatter 2x2 gap 1")[0].contains("copies fit with gap 1"));
    }

    #[test]
    fn rotations_and_centers() {
        let rot = |s: &str| plan(s)["objects"][0]["copies"][0]["rot"].clone();
        assert_eq!(rot("A: cube, rot z -30"), rot("A: cube, rot -30"));
        assert_eq!(rot("A: cube, rot x 90"), json!([90.0, 0.0, 0.0]));
        assert!(errors("A: cube, rot z")[0].contains("rot z 30"));
        let p = plan("A: cube, at (7.6, -9 ± 0.8, 0), rot z ±90");
        assert_eq!(at(&p, 0), [[7.6, -8.2, 0.0], [7.6, -9.8, 0.0]]);
        assert_eq!(p["objects"][0]["copies"][1]["rot"], json!([0.0, 0.0, -90.0]));
        assert!(errors("A: text \"Hi\" size 8x1x0.2")[0].contains("extrude 0.1"));
    }

    #[test]
    fn scatter_keeps_the_middle_clear() {
        let p = plan("T x40: cone, at (100, 0, 0), scatter 30x30 gap 1 clear 6");
        assert!(at(&p, 0).iter().all(|v| (v[0] - 100.0).hypot(v[1]) >= 6.0));
        assert!(errors("T x4: cone, scatter 10x10 clear 20")[0].contains("only 0 of 4 copies fit"));
    }

    #[test]
    fn flags_and_engines_in_any_form() {
        for s in ["A: cube, hidden, hide_render", "A: cube | hidden, hide_render", "A: cube | flags hidden hide_render"]
        {
            let o = &plan(s)["objects"][0];
            assert_eq!((&o["hidden"], &o["hide_render"]), (&json!(true), &json!(true)), "{s}");
        }
        for (s, want) in [("CYCLES", "Cycles"), ("eevee", "EEVEE"), ("BLENDER_EEVEE", "EEVEE")] {
            assert_eq!(plan(&format!("scene A: {s}\nB: cube"))["scene"]["engine"], want);
        }
    }

    #[test]
    fn one_mistake_is_one_problem() {
        let e = errors(
            "material M: color\nA: cube wat\n  B: cube\nC: cube | mats M | mods Boolean(-> A)\n\
             D: cube, aim B | parent A\nCam: camera wat\nscene S: camera Cam",
        );
        assert_eq!(e.len(), 3, "{e:?}");
    }

    #[test]
    fn children_follow_every_copy() {
        let p = plan("Lamp x3: cylinder, step (2, 0, 0)\n  Bulb: sphere, at (0, 0, 1)\n    Glow: light point 10W");
        let names = |i: usize| -> Vec<(String, String)> {
            let c = p["objects"][i]["copies"].as_array().unwrap();
            c.iter().map(|c| (c["name"].as_str().unwrap().into(), c["parent"].as_str().unwrap_or("-").into())).collect()
        };
        assert_eq!(names(1)[2], ("Bulb.002".to_string(), "Lamp.002".to_string()));
        assert_eq!(names(2)[1], ("Glow.001".to_string(), "Bulb.001".to_string()));
    }

    #[test]
    fn collections_nest() {
        let p = plan("Room/\n  Walls/ [hide_render]\n    W: cube\n  Table: cube\nFloor: plane");
        assert_eq!(p["collections"][1]["parent"], 0);
        assert_eq!(p["collections"][1]["flags"], json!(["hide_render"]));
        let c: Vec<_> = p["objects"].as_array().unwrap().iter().map(|o| o["collection"].clone()).collect();
        assert_eq!(c, [json!(1), json!(0), Value::Null]);
    }

    #[test]
    fn nodes_read_what_the_nodes_command_prints() {
        let p = plan(
            "material:Mixed (shader tree, 3 nodes, 2 links)\n  \
             Principled BSDF: BsdfPrincipled | Roughness<-Math.001.Value, Normal<-Bump.Normal (muted), Metallic=1\n  \
             Math.001: Math(MULTIPLY clamp) \"wear\" | Value[0]<-Noise Texture.Factor, Value[1]=2\n  \
             Noise Texture: TexNoise (muted)\n  \
             Bump: Bump[Grime]\n  \
             Material Output: OutputMaterial (active) | Surface<-Principled BSDF.BSDF",
        );
        let n = &p["materials"][0]["nodes"];
        assert_eq!(n[0]["inputs"][0]["from"], "Math.001");
        assert_eq!(n[0]["inputs"][1]["muted"], true);
        assert_eq!(n[1]["label"], "wear");
        assert_eq!(n[1]["settings"], json!([{ "word": { "word": "MULTIPLY" } }, { "word": { "word": "clamp" } }]));
        assert_eq!(n[1]["inputs"][1], json!({ "key": "Value", "index": 1, "value": 2.0 }));
        assert_eq!((&n[2]["muted"], &n[3]["uses"], &n[4]["active"]), (&json!(true), &json!("Grime"), &json!(true)));
    }

    #[test]
    fn node_group_interfaces() {
        let p =
            plan("nodegroup Scatter (geometry): in [Geometry, Density=10, Seed:Int=3, Look{Tint=#fff}] out [Geometry]");
        let i = &p["node_groups"][0]["in"];
        assert_eq!(i[0]["type"], "Geometry");
        assert_eq!((&i[1]["type"], &i[1]["default"]), (&json!("Float"), &json!(10.0)));
        assert_eq!(i[2]["type"], "Int");
        assert_eq!(i[3]["items"][0]["type"], "Color");
    }

    #[test]
    fn scene_line_as_printed_by_the_summary() {
        let p = plan("scene Main (active): frames 1-120 @24fps, 1280x720, Cycles 64 samples, camera Cam, world Sky\n  Scene Collection/\n    Cam: camera 50mm, at (7, -7, 5), aim (0, 0, 1)");
        let s = &p["scene"];
        assert_eq!((&s["name"], &s["frames"], &s["fps"]), (&json!("Main"), &json!([1, 120]), &json!(24.0)));
        assert_eq!((&s["samples"], &s["engine"], &s["camera"]), (&json!(64.0), &json!("Cycles"), &json!("Cam")));
        assert_eq!(p["objects"][0]["data"]["lens"], 50.0);
    }

    #[test]
    fn keys_read() {
        let p = plan("A: cube | keys at 1:(0,0,0) 60:(0,0,3) linear, rot 1:0 120:360 loop, data.x 1:5");
        let k = &p["objects"][0]["keys"];
        assert_eq!(k[0]["interp"], "LINEAR");
        assert_eq!(k[1]["keys"][1], json!([120.0, [0.0, 0.0, 360.0]]));
        assert_eq!((&k[1]["loop"], &k[2]["path"]), (&json!(true), &json!("data.x")));
    }

    #[test]
    fn every_problem_is_listed_with_its_line() {
        let e = errors("A: cub\nB: cube | mats Wod\nmaterial Wood: color #852\nC: cube, size big\nD: cube | parent E");
        assert_eq!(e.len(), 4, "{e:?}");
        assert!(e[0].starts_with("1: unknown kind 'cub'; did you mean 'cube'?"), "{e:?}");
        assert_eq!(e[1], "2: material 'Wod': no such material; did you mean 'Wood'?");
        assert!(e[2].starts_with("4: 'size' needs"));
        assert_eq!(e[3], "5: parent 'E': no such object");
    }

    #[test]
    fn mistakes_are_explained() {
        for (text, want) in [
            ("A x3: cube", "copies need 'step'"),
            ("A: cube, step (1, 0, 0)", "need a number of copies"),
            ("A: cube mods Bevel", "put '|' before 'mods'"),
            ("A: cube (1, 2, 3)", "has no word before it"),
            ("A: cube, at (1, 2", "a bracket is not closed"),
            ("A: cube, ortho 3", "doesn't apply to a cube"),
            ("A: cube\nA: cube", "already defined on line 1"),
            ("A: cube | parent B\nB: cube | parent A", "its own ancestor"),
            ("A x3: cube, at (±1, 0, 0)", "copies need 'step'"),
            ("A: mesh verts [(0,0,0), (1,0,0), (0,1,0)], faces [(0, 1, 3)]", "face uses vertex 3"),
            ("A x9000x9000: cube, step (1, 1, 0)", "too many"),
            (
                "material M:\n  A: Math | Value<-Mat.Value\n  Math: Math",
                "no node 'Mat' in this tree; did you mean 'Math'?",
            ),
            (&"(".repeat(100_000), "nested too deeply"),
            (&format!("{}A: cube", " ".repeat(300)), "nested too deeply"),
            ("hello", "can't read 'hello'"),
            (": cube", "the name is missing"),
            (&format!("{}: cube", "long".repeat(20)), "the name is too long"),
            ("", "nothing to build"),
            ("A: light", "light needs a type"),
            ("A x2: cube, step (1,0,0) | keys at 1:(0,0,0)", "would move every copy"),
        ] {
            let e = errors(text);
            assert!(e.iter().any(|m| m.contains(want)), "{text:?} gave {e:?}");
        }
    }

    #[test]
    fn text_encodings() {
        let s = "A: cube, at (±1, 0, 0)";
        let le: Vec<u8> = [0xff, 0xfe].into_iter().chain(s.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let be: Vec<u8> = [0xfe, 0xff].into_iter().chain(s.encode_utf16().flat_map(u16::to_be_bytes)).collect();
        assert_eq!(decode(&le).as_deref(), Some(s));
        assert_eq!(decode(&be).as_deref(), Some(s));
        assert_eq!(plan(&decode(format!("\u{feff}{s}").as_bytes()).unwrap()), plan(s));
        assert_eq!(decode(b"\xb11"), None);
    }

    #[test]
    fn random_text_never_panics() {
        const BITS: &[&str] = &[
            "A",
            ":",
            " ",
            "cube",
            "(",
            ")",
            "[",
            "]",
            "{",
            "}",
            "\"",
            "\\",
            "|",
            "mods",
            "±",
            "..",
            "x3",
            ",",
            "\n",
            "  ",
            "#",
            "#c22",
            "at",
            "size",
            "1",
            "-",
            "<-",
            "=",
            "material",
            "nodegroup",
            "in",
            "/",
            "é",
            "->",
            "keys",
            "ring",
            "scatter",
            "scene",
            "world",
            "°",
            "deg",
            "0x",
            "1e999",
            "prism",
            "mesh",
            "verts",
            "faces",
            "(1,2,3)",
            "∓",
            "materials:",
        ];
        let mut rng = Rng::new("fuzz", 7);
        for _ in 0..30_000 {
            let n = (rng.unit() * 24.0) as usize;
            let s: String = (0..n).map(|_| BITS[(rng.unit() * BITS.len() as f64) as usize]).collect();
            let _ = parse(&s);
        }
    }
}
