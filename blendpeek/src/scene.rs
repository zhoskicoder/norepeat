//! Parser for scene text: the same one-line-per-thing style the summary
//! prints, used the other way round to describe a scene to build.
//!
//! [`parse`] checks the text and returns a plan (JSON) in which copies, `±`
//! placements, random ranges and scattering are already worked out. The plan is
//! plain data: `build_runtime.py` turns it into datablocks inside Blender.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde_json::{json, Map, Value};

use crate::model::{CollectionNode, Summary};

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
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut rows = vec![(0..=b.len()).collect::<Vec<_>>()];
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let mut d =
                (rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1])).min(rows[i - 1][j] + 1).min(row[j - 1] + 1);
            // Two letters the wrong way round are one mistake.
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(rows[i - 2][j - 2] + 1);
            }
            row.push(d);
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}

/// `; did you mean 'x'?`, or nothing if no option is close.
fn did_you_mean<'a>(word: &str, options: impl IntoIterator<Item = &'a str>) -> String {
    let w = word.to_lowercase();
    options
        .into_iter()
        .map(|o| (distance(&w, &o.to_lowercase()), o))
        .filter(|(d, _)| *d <= 1 + w.chars().count() / 6 && *d < w.chars().count())
        .min_by_key(|(d, _)| *d)
        .map(|(_, o)| format!("; did you mean '{o}'?"))
        .unwrap_or_default()
}

const NO_OBJECT: &str = "the file has no object";

/// The objects of a file that `Chair_*`, `Kitchen/*` or `Table, Lamp` stand for.
pub fn find_objects(s: &Summary, what: &str) -> Result<Vec<String>, String> {
    let there = Existing::of(s);
    there.pick(what, None).map(|(names, _)| names).or_else(|e| match there.of_kind(what) {
        list if list.is_empty() => Err(e),
        list => Ok(list),
    })
}

/// What can stand in the line of an object, for "did you mean".
fn all_words<'a>() -> impl Iterator<Item = &'a str> {
    let ready = ready_made().iter().flat_map(|r| &r.words);
    OBJECT_WORDS.iter().chain(STEPS).chain(SECTIONS).chain(LOOKS).chain(ready).copied()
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
    "leaf",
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
    "from",
    "closed",
    "smooth",
    "flat",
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
const LIGHTS: &[&str] = &["point", "sun", "spot", "area"];
const FLAGS: &[&str] = &["hidden", "hide_render", "hide_viewport", "hide_select"];
/// A mesh of a file is only its points.
const KEPT: &str = "a shape that is in the file has only its size, like size 1x1x.5; for another shape, \
     delete it with '- Name' and write it anew";
const SECTIONS: &[&str] = &["mods", "mats", "parent", "constraints", "props", "keys", "set"];
/// What can be done to a shape after `|`. Steps run in the order they are written.
const STEPS: &[&str] = &["add", "cut", "keep", "hole", "bevel", "shell", "mirror", "noise", "puff", "move"];
/// Shapes that can lie along another axis: `cylinder x r0.5 h2`.
const TURNED: &[&str] = &["cylinder", "cone", "torus", "circle", "plane", "prism", "lathe", "hole"];
/// Shapes given by a list of points, with the numbers each point has.
const POINTED: &[(&str, usize)] = &[("prism", 2), ("lathe", 2), ("tube", 3)];

/// The kind a word stands for, including a few names other tools use.
fn kind_of(w: &str) -> Option<&'static str> {
    let w = match w {
        "box" | "cuboid" => "cube",
        "cyl" => "cylinder",
        "ball" => "sphere",
        "revolve" => "lathe",
        // `sun 3` for `light sun 3`
        w if LIGHTS.contains(&w) => "light",
        w => w,
    };
    MESHES.iter().chain(OTHER_KINDS).find(|k| **k == w).copied()
}

/// Colors that can be used by name, as `#rgb`, metallic and roughness.
const COLORS: &[(&str, &str, f64, f64)] = &[
    ("red", "#d01c1c", 0.0, 0.5),
    ("green", "#2e9e3a", 0.0, 0.5),
    ("blue", "#1f5fd0", 0.0, 0.5),
    ("yellow", "#f2c21a", 0.0, 0.5),
    ("orange", "#f07a1a", 0.0, 0.5),
    ("purple", "#7a3fc0", 0.0, 0.5),
    ("pink", "#f08ab0", 0.0, 0.5),
    ("cyan", "#20b8c8", 0.0, 0.5),
    ("brown", "#6b4423", 0.0, 0.6),
    ("black", "#101010", 0.0, 0.5),
    ("white", "#f0f0f0", 0.0, 0.5),
    ("gray", "#808080", 0.0, 0.5),
    ("grey", "#808080", 0.0, 0.5),
    ("gold", "#ffc356", 1.0, 0.25),
    ("silver", "#d8d8dc", 1.0, 0.25),
    ("steel", "#9a9da3", 1.0, 0.35),
    ("iron", "#5c5e63", 1.0, 0.5),
    ("metal", "#a8abb0", 1.0, 0.35),
    ("chrome", "#e4e6ea", 1.0, 0.05),
    ("copper", "#d97f52", 1.0, 0.3),
    ("bronze", "#b0763c", 1.0, 0.35),
    ("brass", "#d9b04a", 1.0, 0.3),
    ("wood", "#8a5a2b", 0.0, 0.6),
    ("stone", "#85827c", 0.0, 0.85),
    ("concrete", "#9b9a96", 0.0, 0.9),
    ("rubber", "#1a1a1a", 0.0, 0.9),
    ("grass", "#4a7a2c", 0.0, 0.9),
];
/// Words that describe a material: `#555 metal rough .4`.
const LOOKS: &[&str] = &["metal", "metallic", "rough", "roughness", "glow", "emission", "glass", "alpha", "coat"];

/// A material that comes with a texture: `wood #b98a56 rough .4`.
struct Ready {
    words: Vec<&'static str>,
    color: Value,
    rough: f64,
    nodes: Vec<&'static str>,
}

/// What all of them start with: places in meters, with the longest side of the part along X, and a number that is
/// different for each object.
const READY_START: &[&str] = &[
    "Part: ObjectInfo",
    "Where: TexCoord",
    "Along: Attribute(attribute_name=\".grain\")",
    "Here: Mix(VECTOR) | Factor<-Along.Alpha, A<-Where.Object, B<-Along.Vector",
    "Size: VectorMath(SCALE) | Vector<-Here.Result, Scale=%1",
    "Own: Math(MULTIPLY) | Value[0]<-Part.Random, Value[1]=57",
];

/// The materials in `materials.txt`: a line with the words for it, its color and roughness, then its nodes.
fn ready_made() -> &'static [Ready] {
    static ALL: OnceLock<Vec<Ready>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all: Vec<Ready> = Vec::new();
        for l in include_str!("materials.txt").lines().filter(|l| !l.is_empty()) {
            if let (true, Some(r)) = (l.starts_with(' '), all.last_mut()) {
                r.nodes.push(l.trim());
            } else if let Some((words, look)) = l.split_once(':') {
                let (color, rough) = look.trim().split_once(' ').unwrap_or((look.trim(), ".5"));
                let color = json!({ "color": hex(color) });
                let (words, rough) = (words.split(' ').collect(), plain_number(rough).unwrap_or(0.5));
                all.push(Ready { words, color, rough, nodes: READY_START.to_vec() });
            }
        }
        all
    })
}

fn is_ready(w: &str) -> bool {
    ready_made().iter().any(|r| r.words.contains(&w))
}

/// The numbers of a ready-made material: `@2` is a length, `%2` one over a length, `~.1` as rough as asked for and .1 more.
fn fill_in(line: &str, size: f64, rough: f64) -> String {
    let (mut out, mut rest) = (String::new(), line);
    while let Some(i) = rest.find(['@', '%', '~']) {
        let end =
            rest[i + 1..].find(|c: char| !c.is_ascii_digit() && !".-".contains(c)).map_or(rest.len(), |e| i + 1 + e);
        let n = plain_number(&rest[i + 1..end]).unwrap_or(0.0);
        let v = match rest.as_bytes()[i] {
            b'@' => n * size,
            b'%' => n / size,
            _ => (rough + n).clamp(0.0, 1.0),
        };
        out.push_str(&rest[..i]);
        out.push_str(&v.to_string());
        rest = &rest[end..];
    }
    out + rest
}

/// Takes `wood`, its color and roughness out of the settings. Gives its nodes, and the color and roughness for where
/// nodes can't be shown.
fn textured(line: usize, looks: &mut Vec<Value>, color: Option<Value>) -> Option<(Value, Value)> {
    let mut take = |names: &[&str]| {
        let i = looks.iter().position(|l| {
            let name = l[0].as_str().unwrap_or("").to_lowercase().replace([' ', '_'], "");
            names.contains(&name.as_str())
        })?;
        Some(looks.remove(i)[1].take())
    };
    let asked = take(&["ready"])?;
    let made = ready_made().iter().find(|r| r.words.iter().any(|w| asked[0] == json!(w)))?;
    let color = take(&["color", "basecolor"]).map(|v| v[0].clone()).or(color).unwrap_or_else(|| made.color.clone());
    let rough = take(&["rough", "roughness"]).and_then(|v| v[0].as_f64()).unwrap_or(made.rough);
    let size = asked[1].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0);
    let names: Vec<String> = made.nodes.iter().filter_map(|l| Some(l.split_once(':')?.0.to_string())).collect();
    let mut nodes: Vec<Value> =
        made.nodes.iter().filter_map(|l| node(line, &fill_in(l, size, rough), &names).ok()).collect();
    for i in nodes.iter_mut().filter_map(|n| n["inputs"].as_array_mut()).flatten() {
        if i["value"] == json!({ "word": "COLOR" }) {
            i["value"] = color.clone();
        }
    }
    if let Some(paint) = nodes.iter_mut().find(|n| n["name"] == "Paint") {
        paint["label"] = json!(made.words[0]);
    }
    Some((json!(nodes), json!({ "color": color, "rough": rough })))
}

/// `Red` as a material of that name, if it is a color.
fn bad_color(w: &str) -> String {
    format!("bad color '{w}'; write #rgb or #rrggbb")
}

fn named_color(w: &str) -> Option<Value> {
    let word = w.to_lowercase();
    if let Some((nodes, plain)) = textured(0, &mut vec![json!(["ready", [word]])], None) {
        return Some(
            json!({ "name": w, "color": plain["color"]["color"], "looks": [], "nodes": nodes, "plain": plain }),
        );
    }
    let (_, code, metallic, roughness) = COLORS.iter().find(|c| w.eq_ignore_ascii_case(c.0))?;
    let looks = [("metallic", metallic), ("roughness", roughness)].map(|(k, v)| json!([k, [v]]));
    Some(json!({ "name": w, "color": hex(code), "looks": looks }))
}

/// Something done to the shape of a line.
enum Step {
    /// `add`, `cut`, `keep` or `hole`, with the shape it uses.
    With(&'static str, Box<Object>),
    /// `bevel`, `shell`, `mirror` or `noise`, ready for Blender.
    Plain(Value),
}

struct Object {
    line: usize,
    name: String,
    /// The name as written, when an object above has it already and this one got a number.
    called: Option<String>,
    /// Whether the parent is the line it is indented under.
    nested: bool,
    /// Copies from `x4`, `x5x3`.
    counts: Vec<usize>,
    kind: String,
    data: Map<String, Value>,
    at: Vec<Num>,
    /// Which of x, y and z were written.
    given: [bool; 3],
    /// Both ends, from `from 0 0 0 to 0 0 2`.
    span: Option<[Vec<Num>; 2]>,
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
    /// Words that can be names of materials, which may be defined further down.
    loose: Vec<String>,
    steps: Vec<Step>,
    /// `move` and `rot` after the steps, for the finished part.
    moved: [f64; 3],
    turned: [f64; 3],
    /// Copies in a row or grid lie around `at` instead of starting there.
    centered: bool,
    /// The line changes an object that is already in the file.
    old: bool,
    /// Whether `rot` and `scale` were written.
    wrote: [bool; 2],
    out: Map<String, Value>,
}

impl Object {
    fn new(line: usize, name: String, counts: Vec<usize>, kind: &str) -> Object {
        Object {
            line,
            name,
            called: None,
            nested: false,
            counts,
            kind: kind.to_string(),
            data: Map::new(),
            at: vec![Num::Fixed(0.0); 3],
            given: [false; 3],
            span: None,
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
            loose: Vec::new(),
            steps: Vec::new(),
            moved: [0.0; 3],
            turned: [0.0; 3],
            centered: false,
            old: false,
            wrote: [false; 2],
            out: Map::new(),
        }
    }
}

impl Object {
    /// The name it has in the text.
    fn written(&self) -> &str {
        self.called.as_deref().unwrap_or(&self.name)
    }

    /// Makes what refers to `from` refer to `to`.
    fn point(&mut self, what: &str, from: &str, to: &str) {
        let same = |n: &str| n == from || n.strip_prefix(from).is_some_and(|r| r.starts_with(':'));
        let put = |v: &mut Value| {
            if let Some(n) = v.as_str().filter(|n| same(n)) {
                *v = json!(format!("{to}{}", &n[from.len()..]));
            }
        };
        for (_, n) in self.refs.iter_mut().filter(|r| r.0 == what && same(&r.1)) {
            *n = format!("{to}{}", &n[from.len()..]);
        }
        match what {
            "copy" => self.data.get_mut("of").map(put),
            "aim" => self.out.get_mut("aim").map(put),
            "dof" => self.data.get_mut("dof").map(|d| put(&mut d[0])),
            "on" => {
                self.out.get_mut("rest").map(put);
                self.out.get_mut("on").map(put)
            }
            _ => {
                for k in ["mods", "constraints"] {
                    let list = self.out.get_mut(k).and_then(Value::as_array_mut).into_iter().flatten();
                    for a in list.filter_map(|m| m["args"].as_array_mut()).flatten() {
                        if a.get("ref").is_some() && ["", "object"].contains(&a["kind"].as_str().unwrap_or("")) {
                            put(&mut a["ref"]);
                        }
                    }
                }
                None
            }
        };
    }
}

/// Where the copies go and, for a line with steps, how its first shape is placed in them.
struct Placed {
    copies: Vec<Value>,
    /// Which one each copy is along x, y and z of a grid, or just which one.
    spots: Vec<[usize; 3]>,
    home: [f64; 3],
    rot: [f64; 3],
    scale: [f64; 3],
}

struct Cursor<'a> {
    words: Vec<&'a str>,
    i: usize,
    /// How many numbers the last `vec` had.
    read: usize,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Cursor<'a> {
        Cursor { words: words(text), i: 0, read: 0 }
    }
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

    /// The next plain number, if there is one.
    fn maybe(&mut self) -> Option<f64> {
        let v = self.peek()?.fixed()?;
        self.i += 1;
        Some(v)
    }

    /// The next numbers, at most `max`.
    fn numbers(&mut self, max: usize) -> Vec<Num> {
        let mut v = Vec::new();
        while v.len() < max {
            let Some(Val::Num(n, _)) = self.peek() else { break };
            self.i += 1;
            v.push(n);
        }
        v
    }

    fn color(&mut self, what: &str) -> Res<[f64; 4]> {
        let named = |w: &&str| COLORS.iter().find(|c| w.eq_ignore_ascii_case(c.0)).and_then(|c| hex(c.1));
        if let Some(c) = self.words.get(self.i).and_then(named) {
            self.i += 1;
            return Ok(c);
        }
        self.val(what)?.color().ok_or_else(|| format!("'{what}' needs a color: #rrggbb or (r, g, b)"))
    }

    /// `1 2 3` or `(1, 2, 3)`; a missing z is 0.
    fn vec(&mut self, what: &str) -> Res<Vec<Num>> {
        let mut v = match self.peek() {
            Some(Val::Num(..)) => self.numbers(3),
            _ => self.val(what)?.nums().unwrap_or_default(),
        };
        if !(2..=3).contains(&v.len()) {
            return Err(format!("'{what}' needs x y z"));
        }
        self.read = v.len();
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

/// `x4` -> `[4]`, `x5x3` -> `[5, 3]`.
fn count(w: &str) -> Option<Vec<usize>> {
    let n: Option<Vec<usize>> = w.strip_prefix('x')?.split('x').map(|p| p.parse().ok().filter(|n| *n > 0)).collect();
    n.filter(|n| n.len() <= 3)
}

/// `Leg x4` -> `("Leg", [4])`, `Post x5x3` -> `("Post", [5, 3])`.
fn split_count(name: &str) -> (&str, Vec<usize>) {
    match name.trim().rsplit_once(' ').and_then(|(base, last)| Some((base.trim(), count(last)?))) {
        Some(r) => r,
        None => (name.trim(), Vec::new()),
    }
}

/// `r.5`, `d2`, `h1.2`: a letter right before a number.
fn lettered(w: &str) -> Option<(&str, f64)> {
    let (k, v) = w.split_at_checked(1)?;
    (["r", "d", "h"].contains(&k) && v.starts_with(|c: char| c.is_ascii_digit() || c == '.'))
        .then(|| plain_number(v))?
        .map(|v| (k, v))
}

/// `x`, `-y`, `Z`: the axis, and whether it points the other way.
fn axis(w: &str) -> Option<(usize, bool)> {
    let (name, back) = match w.strip_prefix('-') {
        Some(n) => (n, true),
        None => (w, false),
    };
    ["x", "y", "z"].iter().position(|a| name.eq_ignore_ascii_case(a)).map(|i| (i, back))
}

/// The text of a shape with `=` and the space after a `±` left out: `r=.5`, `± 2`.
fn tidy(s: &str) -> String {
    let (mut equals, mut gaps, mut signed) = (Vec::new(), Vec::new(), false);
    scan(s, |i, c, d| {
        if c == '=' && d == 0 {
            equals.push(i);
        }
        if c == ' ' && signed {
            gaps.push(i);
        } else {
            signed = matches!(c, '±' | '∓');
        }
        false
    });
    s.char_indices()
        .filter(|(i, _)| !gaps.contains(i))
        .map(|(i, c)| if equals.contains(&i) { ' ' } else { c })
        .collect()
}

/// One object: `cube 2x1x0.5 at 0 0 1 | cut ... | mats Wood`.
fn parse_object(line: usize, name: String, counts: Vec<usize>, rest: &str) -> Res<Object> {
    let sections = split_top(rest, '|');
    let mut o = shape(line, name, counts, sections.first().copied().unwrap_or(""), "")?;
    for s in sections.iter().skip(1) {
        object_section(&mut o, s)?;
    }
    o.complete("")?;
    if o.out.contains_key("on") && o.parent.is_some() {
        return Err("'on' and 'parent' can't be combined; give z in 'at' instead".into());
    }
    if o.out.contains_key("aim") && !matches!(o.kind.as_str(), "camera" | "light") {
        return Err("'aim' is for cameras and lights; for other objects use constraints TrackTo(-> Name)".into());
    }
    if !o.steps.is_empty() && !has_surface(&o.kind) {
        return Err(format!("a {} has no shape to cut, add to or bevel", o.kind));
    }
    o.lift();
    Ok(o)
}

/// A line about objects that are in the file already: `Table: at 0 0 1 | mods Bevel(width 0.05)`.
fn parse_change(line: usize, name: String, kind: &str, rest: &str) -> Res<Object> {
    let mut o = Object::new(line, name, vec![], kind);
    o.old = true;
    let mut rest = rest;
    // What it is may be said again, as in the summary: `Key: light sun strength 4`.
    if OTHER_KINDS.contains(&kind) {
        rest = rest.strip_prefix(kind).filter(|r| r.is_empty() || r.starts_with(' ')).unwrap_or(rest).trim();
    }
    if kind == "light" {
        let (word, after) = rest.split_once(' ').unwrap_or((rest, ""));
        if LIGHTS.contains(&word) {
            o.data.insert("light".into(), json!(word));
            rest = after;
        }
    }
    for (i, s) in split_top(rest, '|').into_iter().enumerate() {
        let first = s.split_whitespace().next().unwrap_or("");
        if i == 0 && !SECTIONS.contains(&first) && first != "move" {
            let text = tidy(s);
            object_words(&mut o, &mut Cursor::new(&text))?;
        } else {
            object_section(&mut o, s)?;
        }
    }
    let name = crate::fmt::q(&o.name);
    if !o.counts.is_empty() || o.ring.is_some() || o.scatter.is_some() || !o.step.is_empty() || o.span.is_some() {
        return Err(if o.name.contains(['*', '?', '{', ',']) {
            format!(
                "these are in the file already; to lay them out anew, write '- {}' and then this line with its shape",
                o.name
            )
        } else {
            format!("{name} is one object in the file; for more of it write 'NewName x3: copy {name} at 2 0 0 step 2'")
        });
    }
    if [&o.at, &o.rot, &o.scale].into_iter().flatten().any(|n| matches!(n, Num::Sides(..))) {
        return Err("± makes one copy on each side; write a line per object here".into());
    }
    let allowed: &[&str] = match kind {
        "text" => &["body", "size", "extrude", "bevel", "align", "font"],
        "tube" => &["radius", "size", "bevel", "extrude"],
        "light" => &["light", "strength", "color", "size", "cone", "blend"],
        "camera" => &["lens", "ortho", "clip", "dof", "fit"],
        "empty" => &["size", "display", "instancing"],
        _ => &["size"],
    };
    if let Some(k) = o.data.keys().find(|k| !allowed.contains(&k.as_str())) {
        let k = ["radius", "height"].into_iter().find(|w| w.starts_with(k.as_str())).unwrap_or(k);
        return Err(format!(
            "can't change the {k} of a {kind}; for another shape write '- {name}' and then '{name}: cylinder r0.5 h2 at 0 0 1'"
        ));
    }
    o.lift();
    Ok(o)
}

/// Kinds with a surface, which can have materials and steps.
fn has_surface(kind: &str) -> bool {
    MESHES.contains(&kind) || matches!(kind, "tube" | "text" | "hole")
}

/// The words before the first `|`, or the shape of a step.
fn shape(line: usize, name: String, counts: Vec<usize>, text: &str, step: &'static str) -> Res<Object> {
    let text = tidy(text);
    let mut c = Cursor::new(&text);
    let kinds = || MESHES.iter().chain(OTHER_KINDS).copied();
    let list = || kinds().collect::<Vec<_>>().join(", ");
    let mut w = "hole";
    let kind = if step == "hole" {
        "hole"
    } else {
        w = c.next().ok_or_else(|| format!("what is it? Use one of: {}", list()))?;
        kind_of(w).ok_or_else(|| {
            let hint = match did_you_mean(w, kinds()) {
                h if h.is_empty() => format!("; use one of: {}", list()),
                h => h,
            };
            format!("unknown kind '{w}'{hint}")
        })?
    };
    let mut o = Object::new(line, name, counts, kind);
    match kind {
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
            let k = if LIGHTS.contains(&w) { w } else { c.next().unwrap_or("") };
            if !LIGHTS.contains(&k) {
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
    Ok(o)
}

impl Object {
    /// Checks that nothing is missing once all words are read.
    fn complete(&mut self, step: &str) -> Res<()> {
        let kind = self.kind.clone();
        let kind = kind.as_str();
        // An outline that can't be closed to the axis is that of a ring: its ends are equally high,
        // or it begins and ends with a flat side that stops short of the axis.
        let solid = self.data.get("closed") == Some(&json!(true));
        if let ("lathe", true, Some(Value::Array(p))) = (kind, solid, self.data.get_mut("points")) {
            let at = |i: usize| [0, 1].map(|k| p[i].get(k).and_then(Value::as_f64).unwrap_or(0.0));
            if let Some(n) = p.len().checked_sub(1).filter(|n| *n > 1) {
                let (a, b, c, d) = (at(0), at(1), at(n - 1), at(n));
                let flat = a[1] == b[1] && b[0] > a[0] && c[1] == d[1] && c[0] > d[0];
                if a[0] > 0.0 && d[0] > 0.0 && a != d && (a[1] == d[1] || flat) {
                    let first = p[0].clone();
                    p.push(first);
                }
            }
        }
        // An outline that comes back to its first point is closed.
        if let ("prism" | "tube", Some(Value::Array(p))) = (kind, self.data.get_mut("points")) {
            if p.len() > 3 && p.first() == p.last() {
                p.pop();
                if kind == "tube" {
                    self.data.entry("closed").or_insert(json!(true));
                }
            }
        }
        let numbers = |v: Option<&Value>| -> Vec<f64> {
            v.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_f64).collect()
        };
        if let Some([a, b]) = &self.span {
            if self.given.contains(&true) || self.rot.iter().any(|n| *n != Num::Fixed(0.0)) {
                return Err("'from ... to ...' already says where it is; leave out 'at' and 'rot'".into());
            }
            let plus = |v: &[Num]| -> Res<Vec<f64>> {
                v.iter()
                    .map(|n| match n {
                        Num::Fixed(v) => Ok(*v),
                        Num::Sides(mid, v, flip) => Ok(mid + if *flip { -v } else { *v }),
                        Num::Range(..) => Err("'from ... to ...' can't use a..b".to_string()),
                    })
                    .collect()
            };
            let (a, b) = (plus(a)?, plus(b)?);
            let d: Vec<f64> = a.iter().zip(&b).map(|(a, b)| crate::fmt::round6(b - a)).collect();
            let long = d.iter().map(|v| v * v).sum::<f64>().sqrt();
            if long == 0.0 {
                return Err("'from' and 'to' are the same point".into());
            }
            match kind {
                "cube" => {
                    self.data.insert("size".into(), json!(d.iter().map(|v| v.abs()).collect::<Vec<_>>()));
                }
                "cylinder" | "cone" => {
                    self.data.insert("h".into(), json!(long));
                    // A cylinder along an axis needs no rotation.
                    let along: Vec<usize> = (0..3).filter(|i| d[*i] != 0.0).collect();
                    if kind == "cylinder" && along.len() == 1 && numbers(self.data.get("r")).len() == 1 {
                        self.data.insert("axis".into(), json!(["x", "y", "z"][along[0]]));
                    }
                }
                _ => return Err(format!("'from ... to ...' is for cylinder, cone and cube, not {kind}")),
            }
            self.given = [true; 3];
        }
        if self.kind == "camera" && self.given == [false; 3] {
            self.data.insert("fit".into(), json!(true));
        }
        let turned = self.rot.iter().any(|n| *n != Num::Fixed(0.0)) || self.out.contains_key("aim");
        if self.data.get("light").is_some_and(|l| l == "sun") && !turned {
            self.rot = [45.0, 10.0, 25.0].map(Num::Fixed).to_vec();
        }
        let r = numbers(self.data.get("r"));
        if !r.is_empty() && self.data.contains_key("size") {
            return Err("give either a radius or a size, not both".into());
        }
        if !r.is_empty() && self.data.contains_key("top") {
            return Err(format!("with r, write the top radius second: {kind} r1 0.3 h2"));
        }
        let tall = self.data.contains_key("h");
        match kind {
            "cylinder" | "cone" if !r.is_empty() && !tall => {
                if step != "cut" {
                    return Err(format!("the {kind} needs its height too: {kind} r{} h2", crate::fmt::num(r[0])));
                }
                self.data.insert("through".into(), json!(true));
            }
            "cylinder" | "cone" if r.is_empty() && tall => {
                return Err(format!("the {kind} needs its radius too: {kind} r0.5 h{}", self.data["h"]));
            }
            "torus" if r.len() == 1 => return Err("a torus needs two radii, ring and tube: torus r1 0.2".into()),
            "cube" if tall => {
                // `cube 4x2 h0.5`
                let mut size = numbers(self.data.get("size"));
                if size.len() != 2 {
                    return Err("write all three sizes of a cube: cube 2x1x0.5".into());
                }
                size.extend(self.data.remove("h").and_then(|h| h.as_f64()));
                self.data.insert("size".into(), json!(size));
            }
            "hole" if r.is_empty() && numbers(self.data.get("size")).len() != 2 => {
                return Err("a hole needs its radius, hole r0.1 at 1 0, or its size, hole 0.4x0.2 at 1 0".into());
            }
            _ => {}
        }
        if let Some((_, n)) = POINTED.iter().find(|p| p.0 == kind && !self.data.contains_key("points")) {
            let sample = ["0,0 2,0 1,1 h0.5", "0,0 1,0 0.5,1 0,1", "0,0,0 0,0,1 1,0,1 r0.05"];
            let i = POINTED.iter().position(|p| p.0 == kind).unwrap_or(0);
            return Err(format!("{kind} needs its points, {n} numbers each: {kind} {}", sample[i]));
        }

        // Round shapes look round, unless the text asks for few sides.
        let round = matches!(kind, "sphere" | "icosphere" | "cylinder" | "cone" | "torus" | "lathe" | "leaf");
        // Their points say where they are; a prism's not along the way it goes.
        if !step.is_empty() && self.given == [false; 3] && matches!(kind, "lathe" | "tube" | "prism") {
            let along = ["x", "y", "z"].map(|a| kind == "prism" && self.direction().unwrap_or("z") == a);
            self.given = along.map(|a| !a);
        }
        let bumpy = self.steps.iter().any(|s| matches!(s, Step::Plain(v) if v["op"] == "noise" || v["op"] == "puff"));
        if !self.out.contains_key("smooth") && (round && !self.data.contains_key("sides") || !self.steps.is_empty()) {
            self.out.insert("shade".into(), json!(if bumpy { 60 } else { 30 }));
        }

        if self.scatter.is_some() && self.ring.is_some() {
            return Err("use either ring or scatter, not both".into());
        }
        if self.counts.is_empty() && (!self.step.is_empty() || self.ring.is_some() || self.scatter.is_some()) {
            return Err("step, ring and scatter need a number of copies, like x4".into());
        }
        if self.counts.len() > 1 && self.step.is_empty() {
            return Err("a grid of copies needs 'step (x, y, z)'".into());
        }
        if !self.counts.is_empty() && self.step.is_empty() && self.ring.is_none() && self.scatter.is_none() {
            // `Bench x2: ... at (0, ±2, 0)` only says how many the ± makes.
            let sided = |n: &&Num| matches!(n, Num::Sides(_, v, _) if *v != 0.0);
            let turned = self.rot.iter().chain(&self.scale).any(|n| sided(&n));
            let sides = self.sided().len().max(usize::from(turned));
            let mut places = self.at.iter().chain(&self.rot).chain(&self.scale);
            if sides > 0 && self.counts.len() == 1 && self.counts[0] as u64 == 1 << sides {
                self.counts.clear();
            } else if !places.any(|n| matches!(n, Num::Range(..))) {
                return Err(
                    "copies need 'step', 'ring', 'scatter' or a random 'at', or they all land in one place".into()
                );
            }
        }
        Ok(())
    }

    /// The axes where a `±` puts copies on both sides; `±0` would only make duplicates.
    fn sided(&self) -> Vec<usize> {
        let both = |n: &Num| matches!(n, Num::Sides(_, v, _) if *v != 0.0);
        (0..3)
            .filter(|&i| match &self.span {
                Some(ends) => ends.iter().any(|e| both(&e[i])),
                None => both(&self.at[i]),
            })
            .collect()
    }
}

/// One or two radii: a cone has bottom and top, a torus its ring and its tube.
fn radius(o: &mut Object, v: f64, share: f64, c: &mut Cursor<'_>) -> Res<()> {
    let most = if matches!(o.kind.as_str(), "cylinder" | "cone" | "torus") { 2 } else { 1 };
    let mut r: Vec<f64> =
        o.data.get("r").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_f64).collect();
    r.push(v * share);
    if r.len() < most {
        r.extend(c.maybe().map(|v| v * share));
    }
    if r.len() > most || r.iter().any(|r| *r < 0.0) || r.iter().all(|r| *r == 0.0) {
        return Err(format!("a {} can't have these radii", o.kind));
    }
    match o.kind.as_str() {
        "sphere" | "icosphere" | "circle" | "cylinder" | "cone" | "torus" | "hole" => {
            o.data.insert("r".into(), json!(r))
        }
        "tube" => o.data.insert("radius".into(), json!(r[0])),
        "light" if o.data.get("light").is_some_and(|l| l == "area") => {
            o.data.insert("size".into(), json!([2.0 * r[0]]))
        }
        "light" | "empty" => o.data.insert("size".into(), json!(r)),
        _ if o.old => return Err(KEPT.into()),
        k => return Err(format!("'r' doesn't apply to a {k}")),
    };
    Ok(())
}

fn height(o: &mut Object, v: f64) -> Res<()> {
    if v <= 0.0 {
        return Err("the height must be more than 0".into());
    }
    let key = match o.kind.as_str() {
        "prism" => "height",
        "hole" => "depth",
        "cylinder" | "cone" | "cube" => "h",
        _ if o.old => return Err(KEPT.into()),
        k => return Err(format!("'h' doesn't apply to a {k}")),
    };
    o.data.insert(key.into(), json!(v));
    Ok(())
}

/// Puts in the points of the arcs that pass through the marked points.
fn with_arcs(points: &[(Vec<f64>, bool)], closed: bool) -> Res<Vec<Vec<f64>>> {
    let n = points.len();
    let mut out: Vec<Vec<f64>> = Vec::new();
    for (i, (p, arc)) in points.iter().enumerate() {
        if !arc {
            out.push(p.clone());
            continue;
        }
        let before = if i > 0 { Some(i - 1) } else { closed.then_some(n - 1) };
        let after = if i + 1 < n { Some(i + 1) } else { closed.then_some(0) };
        let ends = before.zip(after).map(|(a, b)| (&points[a], &points[b])).filter(|(a, b)| !a.1 && !b.1);
        let ((a, _), (b, _)) =
            ends.ok_or("a point in brackets is passed by an arc, so it needs a plain point before and after it")?;
        let at = |p: &[f64]| [p[0], p[1], p.get(2).copied().unwrap_or(0.0)];
        out.extend(arc_points(at(a), at(p), at(b)).into_iter().map(|q| q[..p.len()].to_vec()));
    }
    Ok(out)
}

/// The points between `a` and `b` on the circle through `a`, `m` and `b`.
fn arc_points(a: [f64; 3], m: [f64; 3], b: [f64; 3]) -> Vec<[f64; 3]> {
    let sub = |p: [f64; 3], q: [f64; 3]| [0, 1, 2].map(|i| p[i] - q[i]);
    let dot = |p: [f64; 3], q: [f64; 3]| p[0] * q[0] + p[1] * q[1] + p[2] * q[2];
    let mix = |p: [f64; 3], x: f64, q: [f64; 3], y: f64| [0, 1, 2].map(|i| p[i] * x + q[i] * y);
    let (u, v) = (sub(m, a), sub(b, a));
    let (uu, uv, vv) = (dot(u, u), dot(u, v), dot(v, v));
    let det = uu * vv - uv * uv;
    if det <= 1e-12 * uu * vv {
        return vec![m]; // in line: no circle
    }
    // The center, from `a`, is as far from `a` as from both other points.
    let center = mix(u, (uu * vv - vv * uv) / (2.0 * det), v, (vv * uu - uu * uv) / (2.0 * det));
    let r = dot(center, center).sqrt();
    let out = mix(center, -1.0 / r, center, 0.0); // from the center to `a`
    let side = mix(u, 1.0, out, -dot(u, out));
    let side = mix(side, 1.0 / dot(side, side).sqrt(), side, 0.0);
    let angle = |p: [f64; 3]| {
        let d = sub(p, center);
        let t = dot(d, side).atan2(dot(d, out));
        if t < -1e-9 {
            t + std::f64::consts::TAU
        } else {
            t
        }
    };
    let (middle, end) = (angle(u), angle(v));
    // `side` points towards `m`, so going there first is going up, unless `b` comes before it.
    let turn = if middle <= end { end } else { end - std::f64::consts::TAU };
    let steps = (turn.abs() / (std::f64::consts::TAU / 48.0)).ceil().max(2.0) as usize;
    (1..steps)
        .map(|i| {
            let t = turn * i as f64 / steps as f64;
            let p = mix(out, r * t.cos(), side, r * t.sin());
            [0, 1, 2].map(|i| crate::fmt::round6(a[i] + center[i] + p[i]))
        })
        .collect()
}

/// `#c33/#3a6/#36c`: colors that copies take in turn.
fn turns(w: &str) -> Option<Value> {
    let each = w.split('/').map(|c| Some(json!({ "name": c.strip_prefix('#')?, "color": hex(c)? })));
    let each = each.collect::<Option<Vec<_>>>().filter(|v| v.len() > 1)?;
    Some(json!({ "name": w, "color": each[0]["color"], "turns": each }))
}

/// Adds a material written as a color.
fn paint(o: &mut Object, w: &str) -> Res<()> {
    if has_surface(&o.kind) || o.kind == "copy" {
        if let Some(m) = turns(w) {
            o.out.entry("mats").or_insert(json!([])).as_array_mut().expect("a list").push(m);
            return Ok(());
        }
        if w.contains('/') {
            o.loose.push(w.to_string());
            return Ok(());
        }
    }
    let named = named_color(w.trim_start_matches('#')).and_then(|c| serde_json::from_value(c["color"].clone()).ok());
    let Some(color) = hex(w).or(named.filter(|_| o.kind == "light")) else {
        if !has_surface(&o.kind) && o.kind != "copy" {
            return Err(bad_color(w));
        }
        // `#Red`: perhaps the name of a material, or of a color.
        o.loose.push(w.to_string());
        return Ok(());
    };
    if o.kind == "light" {
        o.data.insert("color".into(), json!(color));
    } else if has_surface(&o.kind) || o.kind == "copy" {
        let m = json!({ "name": w.trim_start_matches('#'), "color": color });
        o.out.entry("mats").or_insert(json!([])).as_array_mut().expect("a list").push(m);
    } else {
        return Err(format!("a {} has no color", o.kind));
    }
    Ok(())
}

/// `metal rough .4` after a color, or alone for a gray one.
fn look(o: &mut Object, c: &mut Cursor<'_>) -> Res<()> {
    let from = c.i - 1;
    let of_look = |w: &&str| LOOKS.contains(w) || is_ready(w) || matches!(value(w), Ok(Val::Num(..) | Val::Color(_)));
    while c.words.get(c.i).is_some_and(of_look) {
        c.i += 1;
    }
    let text = c.words[from..c.i].join(" ");
    let looks = settings(&text)?;
    let ready = looks.iter().any(|l| l[0] == "ready");
    if o.old && !ready && !o.out.contains_key("mats") {
        return Err(format!("say it about the material: material NAME: {text}"));
    }
    let mats = o.out.entry("mats").or_insert(json!([])).as_array_mut().expect("a list");
    let mut given = true;
    if mats.last().is_none_or(|m| m.get("color").is_none() || m.get("looks").is_some()) {
        given = false;
        // Glass is clear, unless it gets a color.
        let clear = looks.iter().any(|l| l[0] == "transmission");
        let (name, color) = if clear { ("clear", "#ffffff") } else { ("gray", "#808080") };
        let name = if ready || looks.iter().any(|l| l[0] == "color") { "" } else { name };
        mats.push(json!({ "name": name, "color": hex(color) }));
    }
    let m = mats.last_mut().expect("just added");
    let dress = |m: &mut Value| {
        m["name"] = json!(format!("{} {text}", m["name"].as_str().unwrap_or("")).trim());
        let mut looks = looks.clone();
        let color = given.then(|| json!({ "color": m["color"] }));
        if let Some((nodes, plain)) = textured(o.line, &mut looks, color) {
            m["color"] = plain["color"]["color"].clone();
            m["nodes"] = nodes;
            m["plain"] = plain;
        }
        m["looks"] = json!(looks);
    };
    for t in m.get_mut("turns").and_then(Value::as_array_mut).into_iter().flatten() {
        dress(t);
    }
    dress(m);
    Ok(())
}

/// Words that say what they are by their form: `2x1x0.5`, `r0.5`, `x6`, `#c22`, `y`. False if `w` isn't one.
fn short_word(o: &mut Object, w: &str, c: &mut Cursor<'_>) -> Res<bool> {
    // Units that say what a bare number is.
    if let Some(v) = w.strip_suffix("mm").and_then(plain_number).filter(|_| o.kind == "camera") {
        o.data.insert("lens".into(), json!(v));
        return Ok(true);
    }
    if let Some(v) = w.strip_suffix('W').and_then(plain_number).filter(|_| o.kind == "light") {
        o.data.insert("strength".into(), json!(v));
        return Ok(true);
    }
    if let Some((k, v)) = lettered(w) {
        match k {
            "r" => radius(o, v, 1.0, c)?,
            "d" => radius(o, v, 0.5, c)?,
            _ => height(o, v)?,
        }
        return Ok(true);
    }
    if let Some((i, back)) = axis(w) {
        // `z 0.5` is a place, `cylinder z` a direction, and so is `prism y 0,0 2,0 1,1`.
        let points_next = POINTED.iter().any(|p| p.0 == o.kind) && !o.data.contains_key("points");
        if let (false, false, Some(Val::Num(n, _))) = (back, points_next, c.peek()) {
            c.next();
            o.at[i] = n;
            o.given[i] = true;
            return Ok(true);
        }
        if !TURNED.contains(&o.kind.as_str()) {
            return Err(format!("'{w}' needs a number here, or use rot to turn a {}", o.kind));
        }
        o.data.insert("axis".into(), json!(["x", "y", "z"][i]));
        if back {
            o.data.insert("back".into(), json!(true));
        }
        return Ok(true);
    }
    if let Some(n) = count(w) {
        if !o.counts.is_empty() && o.counts != n {
            return Err("the number of copies is given twice".into());
        }
        o.counts = n;
        return Ok(true);
    }
    if w.starts_with('#') {
        paint(o, w)?;
        return Ok(true);
    }
    let per_point = POINTED.iter().find(|p| p.0 == o.kind).map(|p| p.1);
    match (value(w)?, per_point) {
        (Val::Dims(_), None) => {
            c.i -= 1;
            size(o, c)?;
        }
        // `prism 0,0 2,0 1,1`, with or without brackets.
        (Val::Num(Num::Fixed(_), _) | Val::List(_), Some(n)) if !o.data.contains_key("points") => {
            let nested = matches!(value(w)?, Val::List(l) if matches!(l.first(), Some(Val::List(_))));
            c.i -= 1;
            if nested {
                let p = c.points(&o.kind, n)?;
                o.data.insert("points".into(), p);
                return Ok(true);
            }
            // Points as they come; those in brackets are passed by an arc.
            let mut points: Vec<(Vec<f64>, bool)> = Vec::new();
            while let Some(v) = c.peek() {
                match (v.fixed(), v.fixed_list()) {
                    (Some(v), _) => match points.last_mut() {
                        Some((p, false)) if p.len() < n => p.push(v),
                        _ => points.push((vec![v], false)),
                    },
                    (_, Some(l)) if l.len() == n => points.push((l, true)),
                    _ => break,
                }
                c.next();
            }
            if let Some((p, _)) = points.iter().find(|(p, _)| p.len() < n) {
                return Err(format!("{} takes {n} numbers per point, and {} of them are left over", o.kind, p.len()));
            }
            let points = if points.iter().all(|p| p.1) {
                points.into_iter().map(|p| p.0).collect()
            } else {
                with_arcs(&points, o.kind == "prism")?
            };
            o.data.insert("points".into(), json!(points));
            if o.kind == "lathe" && !o.data.contains_key("closed") {
                o.data.insert("closed".into(), json!(true));
            }
        }
        (Val::Num(Num::Fixed(v), _), None) => match o.kind.as_str() {
            "cube" | "plane" | "monkey" | "text" if !o.data.contains_key("size") => {
                c.i -= 1;
                size(o, c)?;
            }
            "light" if !o.data.contains_key("strength") => {
                o.data.insert("strength".into(), json!(v));
            }
            "camera" if !o.data.contains_key("lens") => {
                o.data.insert("lens".into(), json!(v));
            }
            "sphere" | "icosphere" | "circle" | "hole" => {
                return Err(format!("is {w} the radius or the width? Write r{w} or d{w}"));
            }
            _ => return Ok(false),
        },
        _ => return Ok(false),
    }
    Ok(true)
}

fn size(o: &mut Object, c: &mut Cursor<'_>) -> Res<()> {
    let d = match c.peek() {
        Some(Val::Num(Num::Fixed(_), _)) => std::iter::from_fn(|| c.maybe()).take(3).collect(),
        _ => c.val("size")?.fixed_list().ok_or("'size' needs a number or WxDxH, like 2x1x0.1")?,
    };
    if o.kind == "text" && d.len() > 1 {
        return Err("the size of a text is its letter height, one number; 'extrude 0.1' makes it thick".into());
    }
    if d.iter().any(|x| *x < 0.0) {
        return Err("'size' can't be negative".into());
    }
    o.data.insert("size".into(), json!(d));
    Ok(())
}

/// `rot 30` and `rot z 30` turn about Z, `rot x 90 z 30` about both, `rot 90 0 30` is x y z.
fn rotation(c: &mut Cursor<'_>) -> Res<Vec<Num>> {
    let mut r = vec![Num::Fixed(0.0); 3];
    let mut named = false;
    while let Some((i, false)) = c.words.get(c.i).and_then(|w| axis(w)) {
        let Some(Val::Num(n, _)) = c.words.get(c.i + 1).and_then(|w| value(w).ok()) else {
            if named {
                break;
            }
            return Err("'rot' needs an angle after the axis, like rot z 30".into());
        };
        c.i += 2;
        r[i] = n;
        named = true;
    }
    if !named {
        r = match c.numbers(3)[..] {
            [z] => vec![Num::Fixed(0.0), Num::Fixed(0.0), z],
            [] => c.vec("rot")?,
            [x, y] => vec![x, y, Num::Fixed(0.0)],
            [x, y, z, ..] => vec![x, y, z],
        };
    }
    Ok(r)
}

/// The words of a shape: `cube 2x1x0.5 at 0 0 1 rot 30 x4 ring 2 Wood`.
fn object_words(o: &mut Object, c: &mut Cursor<'_>) -> Res<()> {
    let is_mesh = MESHES.contains(&o.kind.as_str());
    // Names of materials can have spaces: words in a row are kept together.
    let mut last_loose = usize::MAX;
    while let Some(w) = c.next() {
        if short_word(o, w, c)? {
            continue;
        }
        match w {
            "at" | "pos" | "position" | "loc" | "location" => {
                o.at = c.vec("at")?;
                o.given = [true, true, c.read == 3];
            }
            "from" => {
                let a = c.vec("from")?;
                if c.next() != Some("to") {
                    return Err("'from x y z' needs 'to x y z' after it".into());
                }
                o.span = Some([a, c.vec("to")?]);
            }
            "rot" | "rotate" | "rotation" => {
                o.rot = rotation(c)?;
                o.wrote[0] = true;
            }
            // `ortho scale 6` is how the summary writes an orthographic camera.
            "scale" => {
                o.wrote[1] = true;
                o.scale = match c.numbers(3)[..] {
                    [] => c.vec("scale")?,
                    [s] => vec![s],
                    [x, y] => vec![x, y, Num::Fixed(1.0)],
                    [x, y, z, ..] => vec![x, y, z],
                }
            }
            "size" => size(o, c)?,
            "r" | "radius" => {
                let v = c.num(w)?;
                radius(o, v, 1.0, c)?;
            }
            "d" | "diameter" => {
                let v = c.num(w)?;
                radius(o, v, 0.5, c)?;
            }
            "h" | "height" | "depth" => {
                let v = c.num(w)?;
                height(o, v)?;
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
                // After the steps, the finished part is what rests there.
                o.out.insert(if o.steps.is_empty() && !o.old { "on" } else { "rest" }.into(), target);
            }
            "aim" => {
                let target = match c.peek() {
                    Some(Val::List(_) | Val::Num(..)) => json!(c.fixed_vec("aim")?),
                    _ => {
                        let n = c.name("aim")?;
                        o.refs.push(("aim", n.clone()));
                        json!(n)
                    }
                };
                o.out.insert("aim".into(), target);
            }
            "step" => {
                // `step 2` is along x.
                let mut v: Vec<f64> = std::iter::from_fn(|| c.maybe()).take(3).collect();
                if v.is_empty() {
                    v = c.fixed_vec("step")?;
                }
                v.resize(3, 0.0);
                o.step = v;
            }
            "centered" | "centred" => o.centered = true,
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
            "sides" | "segments" | "segs" => {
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
            "top" if is_mesh => {
                let v = c.num(w)?;
                o.data.insert(w.into(), json!(v));
            }
            "hole" if o.kind == "torus" => {
                let v = c.num(w)?;
                o.data.insert(w.into(), json!(v));
            }
            "axis" if TURNED.contains(&o.kind.as_str()) => {
                let (i, back) = c.next().and_then(axis).ok_or("'axis' is x, y or z")?;
                o.data.insert("axis".into(), json!(["x", "y", "z"][i]));
                if back {
                    o.data.insert("back".into(), json!(true));
                }
            }
            "bevel" | "extrude" if !is_mesh => {
                let v = c.num(w)?;
                o.data.insert(w.into(), json!(v));
            }
            "closed" | "open" if matches!(o.kind.as_str(), "tube" | "lathe") => {
                o.data.insert("closed".into(), json!(w == "closed"));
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
                let angle = c.maybe().unwrap_or(180.0);
                o.out.insert("smooth".into(), json!(angle));
            }
            "flat" if has_surface(&o.kind) => {
                o.out.insert("smooth".into(), json!(0));
            }
            "strength" | "cone" | "blend" if o.kind == "light" => {
                let v = c.num(w)?;
                o.data.insert(w.into(), json!(v));
            }
            "energy" | "power" | "intensity" if o.kind == "light" => {
                let v = c.num(w)?;
                o.data.insert("strength".into(), json!(v));
            }
            "color" if o.kind == "light" => {
                let v = c.color("color")?;
                o.data.insert("color".into(), json!(v));
            }
            "color" if matches!(c.peek(), Some(Val::Color(_))) => {
                let v = c.next().unwrap_or("");
                paint(o, v)?;
            }
            "color" if matches!(c.peek(), Some(Val::Word(_))) && (has_surface(&o.kind) || o.kind == "light") => {}
            // `wood` alone may be the name of a material.
            _ if is_ready(w)
                && (has_surface(&o.kind) || o.kind == "copy")
                && (o
                    .out
                    .get("mats")
                    .and_then(Value::as_array)
                    .and_then(|m| m.last())
                    .is_some_and(|m| m.get("looks").is_none())
                    || c.words.get(c.i).is_some_and(|n| {
                        LOOKS.contains(n) || matches!(value(n), Ok(Val::Num(..) | Val::Color(_)))
                    })) =>
            {
                look(o, c)?;
            }
            // `glass` alone may be the name of a material.
            _ if LOOKS.contains(&w)
                && (has_surface(&o.kind) || o.kind == "copy")
                && (w != "metal"
                    || o.out.contains_key("mats")
                    || matches!(c.peek(), Some(Val::Num(..) | Val::Color(_)))) =>
            {
                look(o, c)?;
            }
            "mat" | "material" if has_surface(&o.kind) || o.kind == "copy" => {
                let n = c.name("material")?;
                o.loose.push(n);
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
                let stop = c.maybe().unwrap_or(2.8);
                o.data.insert("dof".into(), json!([n, stop]));
            }
            f if FLAGS.contains(&f) => {
                o.out.insert(f.into(), json!(true));
            }
            "visible" | "show" | "unhide" if o.old => {
                o.out.insert("visible".into(), json!(true));
            }
            "name" | "rename" if o.old => {
                if c.words.get(c.i) == Some(&"to") {
                    c.next();
                }
                let n = c.name(w)?;
                o.out.insert("rename".into(), json!(n));
            }
            "frame" | "fit" if o.old && o.kind == "camera" => {
                o.data.insert("fit".into(), json!(true));
            }
            "cube" | "sphere" | "arrows" | "single_arrow" | "circle" if o.kind == "empty" => {
                o.data.insert("display".into(), json!(w));
            }
            // `cube 1x1x1 bevel 0.1`: a step without its `|`.
            _ if has_surface(&o.kind) && o.kind != "hole" && STEPS.contains(&w)
                || SECTIONS.contains(&w)
                || FLAGS.contains(&w) =>
            {
                c.i -= 1;
                let rest = c.words[c.i..].join(" ");
                c.i = c.words.len();
                object_section(o, &rest)?;
            }
            _ => {
                let named = has_surface(&o.kind) || o.kind == "copy";
                match value(w) {
                    Ok(Val::Word(_)) if OBJECT_WORDS.contains(&w) => {
                        return Err(format!("'{w}' doesn't apply to a {}", o.kind));
                    }
                    Ok(Val::Word(_)) if named => {
                        match o.loose.last_mut() {
                            Some(l) if last_loose == c.i.wrapping_sub(1) => {
                                l.push(' ');
                                l.push_str(w);
                            }
                            _ => o.loose.push(w.to_string()),
                        }
                        last_loose = c.i;
                    }
                    Ok(Val::Word(_)) if o.kind == "light" && named_color(w).is_some() => paint(o, w)?,
                    Ok(Val::Str(s)) if o.old && o.kind == "text" => {
                        o.data.insert("body".into(), json!(s));
                    }
                    Ok(Val::Str(s)) if named => o.loose.push(s),
                    Ok(Val::Word(_)) => {
                        return Err(format!("unknown word '{w}'{}", did_you_mean(w, OBJECT_WORDS.iter().copied())));
                    }
                    _ => {
                        let before = o.loose.last().filter(|_| last_loose == c.i.wrapping_sub(1));
                        let hints = before.into_iter().flat_map(|b| b.split(' '));
                        let mut hints = hints.map(|b| (b, did_you_mean(b, all_words())));
                        return Err(match hints.find(|h| !h.1.is_empty()) {
                            Some((b, hint)) => format!("unknown word '{b}'{hint}"),
                            None => format!("'{w}' has no word before it saying what it is (at, size, rot, ...)"),
                        });
                    }
                }
            }
        }
    }
    Ok(())
}

/// `add cylinder r1 h2 at 0 0 1`, `bevel 0.1 seg 3 vertical`, `shell 0.1`. False if `word` is no step.
fn object_step(o: &mut Object, word: &str, rest: &str) -> Res<bool> {
    let text = tidy(rest);
    let mut c = Cursor::new(&text);
    let known = |w: &str, options: &[&'static str]| options.iter().find(|o| **o == w).copied();
    const SIDES: &[&str] = &["top", "bottom", "left", "right", "front", "back"];
    let step = match word {
        "add" | "union" | "join" => "add",
        "cut" | "subtract" | "remove" => "cut",
        "keep" | "intersect" => "keep",
        "hole" => "hole",
        "bevel" | "chamfer" | "round" | "fillet" => {
            let (mut width, mut seg) = (None, if word.starts_with(['r', 'f']) { 4.0 } else { 1.0 });
            let mut edges = Vec::new();
            while let Some(w) = c.next() {
                match w {
                    "width" | "radius" | "r" => width = Some(c.num(w)?),
                    "seg" | "segs" | "segments" => seg = c.num(w)?,
                    "all" | "edges" | "edge" | "rim" | "sharp" => {}
                    "vertical" => edges.push("z"),
                    _ => match (plain_number(w).or(lettered(w).map(|l| l.1)), axis(w)) {
                        (Some(v), _) if width.is_none() => width = Some(v),
                        (Some(v), _) => seg = v,
                        (_, Some((i, _))) => edges.push(["x", "y", "z"][i]),
                        _ => edges.push(known(w, SIDES).ok_or_else(|| {
                            format!("bevel can't use '{w}'; say which edges with vertical, {}", SIDES.join(", "))
                        })?),
                    },
                }
            }
            let width = width.filter(|w| *w > 0.0).ok_or("bevel needs its width: bevel 0.05")?;
            if !(1.0..=100.0).contains(&seg) {
                return Err("bevel takes 1 to 100 segments".into());
            }
            o.steps.push(Step::Plain(json!({ "op": "bevel", "width": width, "seg": seg as u32, "edges": edges })));
            return Ok(true);
        }
        "shell" | "hollow" => {
            let (mut wall, mut floor, mut open, mut closed) = (None, None, Vec::new(), false);
            while let Some(w) = c.next() {
                match w {
                    "open" | "wall" | "thickness" => {}
                    "closed" => closed = true,
                    "floor" => floor = Some(c.num(w)?),
                    _ => match plain_number(w) {
                        Some(v) => wall = Some(v),
                        None => open.push(known(w, SIDES).ok_or_else(|| {
                            format!("shell can't use '{w}'; say which side is open: {}, or closed", SIDES.join(", "))
                        })?),
                    },
                }
            }
            let wall = wall.filter(|w| *w > 0.0).ok_or("shell needs the thickness of the wall: shell 0.1")?;
            if open.is_empty() && !closed {
                open.push("top");
            }
            o.steps.push(Step::Plain(json!({ "op": "shell", "wall": wall, "floor": floor, "open": open })));
            return Ok(true);
        }
        "mirror" => {
            let (i, _) = c.next().and_then(axis).ok_or("mirror needs an axis: mirror x")?;
            let at = c.maybe();
            o.steps.push(Step::Plain(json!({ "op": "mirror", "axis": i, "at": at })));
            return Ok(true);
        }
        "puff" => {
            let high = c.num(word)?;
            if let Some(w) = c.next().or((high == 0.0).then_some("0")) {
                return Err(format!("puff can't use '{w}'; write how far the sides swell out: puff .03"));
            }
            o.steps.push(Step::Plain(json!({ "op": "puff", "height": high })));
            return Ok(true);
        }
        "noise" => {
            let (mut high, mut wide, mut clear, mut seed, mut side) = (None, None, None, 0, None);
            while let Some(w) = c.next() {
                match w {
                    "size" => wide = Some(c.num(w)?),
                    "clear" => clear = Some(c.num(w)?),
                    "seed" => seed = c.num(w)? as u64,
                    _ => match plain_number(w).or(lettered(w).map(|l| l.1)) {
                        Some(v) if high.is_none() => high = Some(v),
                        Some(v) if wide.is_none() => wide = Some(v),
                        _ if known(w, SIDES).is_some() => side = known(w, SIDES),
                        _ => return Err(format!("noise can't use '{w}'; write it like noise 2 size 10 clear 5")),
                    },
                }
            }
            let high = high.filter(|h| *h != 0.0).ok_or("noise needs how high it goes: noise 2 size 10")?;
            if wide.is_some_and(|w| w <= 0.0) {
                return Err("the size of the noise must be more than 0".into());
            }
            // Where in the endless noise this piece is from.
            let mut rng = Rng::new(&o.name, seed);
            let from = [0; 3].map(|_| crate::fmt::round6(rng.between(0.0, 256.0)));
            o.steps.push(Step::Plain(
                json!({ "op": "noise", "height": high, "size": wide, "clear": clear, "from": from, "side": side }),
            ));
            return Ok(true);
        }
        _ => return Ok(false),
    };
    let mut t = shape(o.line, String::new(), Vec::new(), rest, step)?;
    if step != "hole" && !has_surface(&t.kind) {
        return Err(format!("can't {step} a {}", t.kind));
    }
    if let Some((what, n)) = t.refs.first() {
        return Err(format!("in a step, '{what}' takes a height, not '{n}'"));
    }
    // In a shape that leans, what has no place and no turn of its own leans with it: a hole in a wheel, a hub on it.
    // The same shape once more is for a cross.
    let round = ["cylinder", "cone", "torus"].contains(&t.kind.as_str());
    let plain = t.given == [false; 3]
        && t.span.is_none()
        && !t.wrote[0]
        && !t.data.contains_key("axis")
        && !t.data.contains_key("depth")
        && (round || t.kind == "hole" || t.kind == "cube" && step != "add");
    let leans = plain && o.leans() && (step != "add" || t.kind != o.kind || t.data != o.data);
    if leans {
        t.out.insert("leans".into(), json!(true));
    }
    // A hole goes the way the shape it is made in points. With X and Y it goes along Z.
    if step == "hole" && !t.data.contains_key("axis") && t.given != [true, true, false] {
        let own = o.data.get("axis").and_then(Value::as_str);
        if let Some(a) = if leans { own } else { o.direction() } {
            t.data.insert("axis".into(), json!(a));
        }
    }
    if step == "hole" && t.given == [true, true, false] && t.data.get("axis").is_some_and(|a| a != "z") {
        return Err("a hole along x or y needs all of 'at x y z'".into());
    }
    t.complete(step)?;
    o.steps.push(Step::With(step, Box::new(t)));
    Ok(true)
}

impl Object {
    /// Whether the shape isn't straight up, and all copies are turned the same way.
    fn leans(&self) -> bool {
        let fixed = |n: &Num| matches!(n, Num::Fixed(_));
        let lies = self.data.get("axis").is_some_and(|a| a != "z");
        match &self.span {
            Some([a, b]) => !lies && a.iter().chain(b).all(fixed) && a[..2] != b[..2],
            None => {
                let turned = |n: &Num| matches!(n, Num::Fixed(v) if v % 180.0 != 0.0);
                self.rot.iter().all(fixed) && (self.rot[..2].iter().any(turned) || lies && turned(&self.rot[2]))
            }
        }
    }

    /// The axis a round shape or an outline points along, if it isn't Z.
    fn direction(&self) -> Option<&'static str> {
        const AXES: [&str; 3] = ["x", "y", "z"];
        if !TURNED.contains(&self.kind.as_str()) {
            return None;
        }
        let own = self.data.get("axis").and_then(Value::as_str).and_then(|a| AXES.iter().position(|b| *b == a));
        let mut way = [0, 1, 2].map(|i| f64::from(i == own.unwrap_or(2)));
        for (i, n) in self.rot.iter().enumerate() {
            let Num::Fixed(angle) = n else { return None };
            let (sin, cos) = angle.to_radians().sin_cos();
            let (a, b) = ((i + 1) % 3, (i + 2) % 3);
            (way[a], way[b]) = (way[a] * cos - way[b] * sin, way[a] * sin + way[b] * cos);
        }
        AXES.into_iter().zip(way).take(2).find(|(_, v)| v.abs() > 0.9999).map(|(a, _)| a)
    }
}

/// One `|` section: a step, `mods ...`, `mats ...`, `parent X`, or more words about the object.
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
            let (mut list, mut gone) = (Vec::new(), Vec::new());
            for p in split_top(rest, ',') {
                // `mods -Bevel` and `mods none` take them off something that is in the file.
                match p.strip_prefix('-').filter(|r| o.old && !r.starts_with('>')) {
                    Some(n) => gone.push(name_of(n)?),
                    None if o.old && p == "none" => gone.push("*".into()),
                    None => list.push(call(p, o)?),
                }
            }
            o.out.insert(word.into(), json!(list));
            if !gone.is_empty() {
                o.out.insert(format!("no_{word}"), json!(gone));
            }
        }
        "mats" if o.old && rest == "none" => {
            o.out.insert("mats".into(), json!([]));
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
        "material" | "mat" if !rest.is_empty() && !rest.starts_with('#') => o.loose.push(name_of(rest)?),
        "parent" if o.old && rest == "none" => {
            o.out.insert("no_parent".into(), json!(true));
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
        _ if object_step(o, word, rest)? => {}
        _ => {
            let text = tidy(s);
            let mut c = Cursor::new(&text);
            let place = |c: &mut Cursor<'_>| -> Res<[f64; 3]> {
                let v = c.fixed_vec(word)?;
                Ok([v[0], v[1], v[2]])
            };
            match word {
                // Once there are steps, these are about the finished part.
                "move" | "at" if !o.steps.is_empty() || o.old && word == "move" => {
                    c.next();
                    let by = place(&mut c)?;
                    o.moved = [0, 1, 2].map(|i| o.moved[i] + by[i]);
                }
                "move" => {
                    c.next();
                    let by = place(&mut c)?;
                    let shift = |n: Num, by: f64| match n {
                        Num::Fixed(v) => Num::Fixed(v + by),
                        Num::Sides(mid, v, flip) => Num::Sides(mid + by, v, flip),
                        Num::Range(a, b) => Num::Range(a + by, b + by),
                    };
                    o.at = (0..3).map(|i| shift(o.at[i], by[i])).collect();
                    o.given = [true; 3];
                }
                "rot" if !o.steps.is_empty() && !o.old => {
                    c.next();
                    for (i, n) in rotation(&mut c)?.into_iter().enumerate() {
                        let Num::Fixed(v) = n else { return Err("'rot' after a step takes plain numbers".into()) };
                        o.turned[i] += v;
                    }
                }
                _ => {
                    let first = c.words.first().copied().unwrap_or("");
                    let shape_word = o.old
                        || OBJECT_WORDS.contains(&first)
                        || first.starts_with('#')
                        || count(first).is_some()
                        || lettered(first).is_some()
                        || named_color(first).is_some();
                    if !shape_word {
                        let known = || STEPS.iter().chain(SECTIONS).copied();
                        let mut hint = did_you_mean(word, known());
                        if hint.is_empty() {
                            let list = known().collect::<Vec<_>>().join(", ");
                            hint = format!("; after '|' use {list}, or hidden, hide_render");
                        }
                        return Err(format!("unknown section '{word}'{hint}"));
                    }
                }
            }
            object_words(o, &mut c)?;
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
                (None, None) => {
                    path = Some(match w {
                        "loc" | "location" | "pos" | "position" => "at",
                        "rotate" | "rotation" => "rot",
                        w => w,
                    })
                }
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
    fn place(&self) -> Res<Placed> {
        let mut rng = Rng::new(&self.name, self.seed);
        // Offset and turn of each copy before `±`.
        let mut spots: Vec<([f64; 3], [f64; 3])> = Vec::new();
        let mut grid: Vec<[usize; 3]> = Vec::new();
        let count = self.counts.iter().try_fold(1usize, |a, b| a.checked_mul(*b)).unwrap_or(usize::MAX);
        if count > MAX_COPIES {
            return Err(format!("{count} copies is too many (at most {MAX_COPIES})"));
        }
        const STILL: [f64; 3] = [0.0; 3];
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
                    spots.push((p, STILL));
                }
            }
        } else if let Some(r) = self.ring {
            // Around Z, or around the axis a round shape lies along: bolts in a wheel, but not logs on the ground.
            let stands = self.out.contains_key("on") || self.out.contains_key("rest");
            let about = match self.data.get("axis").and_then(Value::as_str) {
                Some(a) if self.kind != "prism" && !stands => ["x", "y", "z"].iter().position(|b| *b == a).unwrap_or(2),
                _ => 2,
            };
            for i in 0..count {
                let a = std::f64::consts::TAU * i as f64 / count as f64;
                let up = self.step.get(about).copied().unwrap_or(0.0) * i as f64;
                let (u, v, t) = (r * a.cos(), r * a.sin(), a.to_degrees());
                spots.push(match about {
                    0 => ([up, u, v], [t, 0.0, 0.0]),
                    1 => ([u, up, v], [0.0, -t, 0.0]),
                    _ => ([u, v, up], [0.0, 0.0, t]),
                });
            }
        } else if self.counts.len() > 1 {
            let n = |i: usize| self.counts.get(i).copied().unwrap_or(1);
            for k in 0..n(2) {
                for j in 0..n(1) {
                    for i in 0..n(0) {
                        let p = [i, j, k];
                        grid.push(p);
                        spots.push(([0, 1, 2].map(|a| p[a] as f64 * self.step[a]), STILL));
                    }
                }
            }
        } else {
            let s = |a: usize| self.step.get(a).copied().unwrap_or(0.0);
            spots.extend((0..count).map(|i| ([0, 1, 2].map(|a| i as f64 * s(a)), STILL)));
        }
        if self.centered && self.ring.is_none() && self.scatter.is_none() {
            let last = spots.last().map_or(STILL, |l| l.0);
            for (p, _) in &mut spots {
                *p = [0, 1, 2].map(|i| p[i] - last[i] / 2.0);
            }
        }

        // One copy per combination of signs.
        let sided = self.sided();
        let turned = self.rot.iter().chain(&self.scale).any(|n| matches!(n, Num::Sides(_, v, _) if *v != 0.0));
        // Without one in `at`, ± in rot or scale makes two copies in the same place, like crossed logs.
        let alone = turned && sided.is_empty();
        let signs = if alone { 1 } else { sided.len() };
        if spots.len() << signs > MAX_COPIES {
            return Err(format!("too many copies (at most {MAX_COPIES})"));
        }
        let length = self.data.get("h").and_then(Value::as_f64);
        let lies = self.data.get("axis").and_then(Value::as_str);

        // With steps, what is the same for all copies belongs to the shape the steps work on.
        // What differs turns or scales the finished part.
        let solid = !self.steps.is_empty() && !self.old;
        let fixed = |v: &[Num]| v.iter().all(|n| matches!(n, Num::Fixed(_)));
        let shape_rot = match (solid, fixed(&self.rot[..2]), fixed(&self.rot)) {
            (true, _, true) => [true; 3],
            (true, true, false) => [true, true, false],
            _ => [false; 3],
        };
        let shape_scale = solid && fixed(&self.scale);
        if solid && self.span.is_some() && !sided.is_empty() {
            return Err("±  in 'from ... to ...' can't be combined with steps; use one line per part".into());
        }

        let clean = |v: [f64; 3]| v.map(crate::fmt::round6);
        let mut out = Placed { copies: Vec::new(), spots: Vec::new(), home: STILL, rot: STILL, scale: [1.0; 3] };
        for (n, (p, turn)) in spots.into_iter().enumerate() {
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
                let mut stretch = [1.0; 3];
                let mut facing = STILL;
                let at = match &self.span {
                    None => [0, 1, 2].map(|i| num(self.at[i], sign[i])),
                    Some([a, b]) => {
                        let (a, b) = ([0, 1, 2].map(|i| num(a[i], sign[i])), [0, 1, 2].map(|i| num(b[i], sign[i])));
                        let d = [0, 1, 2].map(|i| b[i] - a[i]);
                        let long = d.iter().map(|v| v * v).sum::<f64>().sqrt();
                        if let Some(h) = length {
                            let i = lies.and_then(|a| ["x", "y", "z"].iter().position(|b| *b == a)).unwrap_or(2);
                            stretch[i] = long / h;
                            if lies.is_none() {
                                facing = toward(d, long);
                            }
                        }
                        [0, 1, 2].map(|i| (a[i] + b[i]) / 2.0)
                    }
                };
                // Turning about X leans along Y, and the other way round.
                let lean = |i: usize| side([1, 0, 0][i]);
                let mut rot = [0, 1, 2].map(|i| num(self.rot[i], lean(i)) + facing[i]);
                let mut scale = match self.scale[..] {
                    [s] => [num(s, side(0)); 3],
                    _ => [0, 1, 2].map(|i| num(self.scale[i], side(i))),
                };
                scale = [0, 1, 2].map(|i| scale[i] * stretch[i]);
                let first = out.copies.is_empty();
                for i in 0..3 {
                    if shape_rot[i] {
                        if first {
                            out.rot[i] = crate::fmt::round6(rot[i]);
                        }
                        rot[i] = 0.0;
                    }
                    rot[i] += turn[i] + self.turned[i];
                }
                if shape_scale {
                    if first {
                        out.scale = clean(scale);
                    }
                    scale = [1.0; 3];
                }
                if first {
                    out.home = clean(at);
                }
                let at = [0, 1, 2].map(|i| at[i] + p[i] + self.moved[i]);
                let spot = grid.get(n).copied().unwrap_or([out.copies.len(), 0, 0]);
                // In a grid, colors in turn alternate both ways, like on a chessboard.
                let turn: usize = spot.iter().sum();
                out.spots.push(spot);
                out.copies.push(json!({ "at": clean(at), "rot": clean(rot), "scale": clean(scale), "turn": turn }));
            }
        }
        Ok(out)
    }
}

/// The name of one copy of a line like `Leg_{1}` or `Cube_{y}_{x}`, if it has such marks.
fn numbered(name: &str, spot: [usize; 3], n: usize) -> Option<String> {
    let marks = name.matches('{').count();
    if marks == 0 || marks != name.matches('}').count() {
        return None;
    }
    let (mut out, mut rest, mut k) = (String::new(), name, 0);
    while let Some((before, after)) = rest.split_once('{') {
        let (mark, after) = after.split_once('}')?;
        let mark = mark.trim();
        out.push_str(before);
        let i = match mark {
            "x" | "col" | "c" | "column" => spot[0],
            "y" | "row" | "r" => spot[1],
            "z" | "layer" | "level" => spot[2],
            // One mark counts all copies; several count along the axes.
            _ if marks > 1 => spot[k.min(2)],
            _ => n,
        };
        k += 1;
        let from = mark.parse::<usize>().unwrap_or(0);
        out.push_str(&format!("{:0width$}", i + from, width = if mark.starts_with('0') { mark.len() } else { 1 }));
        rest = after;
    }
    out.push_str(rest);
    Some(out)
}

impl Object {
    /// Whether `at` gives a height: with `on` that is the center's, over the surface.
    fn lifted(&self) -> bool {
        self.span.is_some() || self.at[2] != Num::Fixed(0.0)
    }

    fn lift(&mut self) {
        if (self.out.contains_key("on") || self.out.contains_key("rest")) && self.lifted() {
            self.out.insert("lifted".into(), json!(true));
        }
    }

    /// The steps as Blender needs them, if there are any.
    fn solid(&self, own: &Placed) -> Res<Option<Value>> {
        if self.steps.is_empty() {
            return Ok(None);
        }
        let mut steps = Vec::new();
        for s in &self.steps {
            steps.push(match s {
                Step::Plain(v) => v.clone(),
                Step::With(op, t) => {
                    let p = t.place()?;
                    let (on, smooth) = (t.out.get("on"), t.out.get("smooth"));
                    json!({
                        "op": op, "kind": t.kind, "data": t.data, "copies": p.copies, "given": t.given, "on": on,
                        "lifted": t.lifted(), "smooth": smooth, "leans": t.out.contains_key("leans"),
                    })
                }
            });
        }
        let turned = self.turned != [0.0; 3];
        Ok(Some(json!({
            "home": own.home, "rot": own.rot, "scale": own.scale, "moved": self.moved, "turned": turned, "steps": steps,
        })))
    }

    /// Finds the materials that loose words stand for: one from the text, or a color by name.
    fn paint(&mut self, mats: &[&str], broken: &HashSet<String>, wrong: &mut Vec<String>) {
        let mut find = |words: Vec<String>| -> Vec<Value> {
            let known = |w: &str| {
                let w = w.strip_prefix('#').unwrap_or(w);
                let m = mats.iter().find(|m| **m == w).or_else(|| mats.iter().find(|m| m.eq_ignore_ascii_case(w)));
                let m = m.map(|m| json!({ "name": m })).or_else(|| named_color(w));
                m.or_else(|| broken.contains(w).then(|| json!({ "name": w, "color": [1, 1, 1, 1] })))
            };
            let mut out = Vec::new();
            for w in words {
                // `Dark Wood` is one name if there is such a material, and two words if not.
                if let Some(m) = known(&w) {
                    out.push(m);
                    continue;
                }
                // `Oak/Pine/#c33`: the copies take them in turn.
                let color = |c: &str| Some(json!({ "name": c.strip_prefix('#')?, "color": hex(c)? }));
                let each: Vec<_> = w.split('/').map(|w| color(w).or_else(|| known(w))).collect();
                let in_turn = each.len() > 1;
                if let Some(each) = each.into_iter().collect::<Option<Vec<_>>>().filter(|_| in_turn) {
                    out.push(json!({ "name": w, "turns": each }));
                    continue;
                }
                for w in w.split(if in_turn { '/' } else { ' ' }) {
                    match color(w).filter(|_| in_turn).or_else(|| known(w)) {
                        Some(m) => out.push(m),
                        None if w.starts_with('#') => wrong.push(bad_color(w)),
                        None => {
                            let mut hint = did_you_mean(w, mats.iter().copied().chain(all_words()));
                            if hint.is_empty() && w.starts_with(char::is_uppercase) {
                                hint = format!(
                                    "; if it is a material, it needs its own line: material {w}: #8a5a2b rough .5"
                                );
                            }
                            wrong.push(format!("unknown word '{w}'{hint}"));
                        }
                    }
                }
            }
            out
        };
        let mut slots = find(std::mem::take(&mut self.loose));
        slots.extend(self.out.get("mats").and_then(Value::as_array).cloned().unwrap_or_default());
        for s in &mut self.steps {
            let Step::With(_, t) = s else { continue };
            let own = find(std::mem::take(&mut t.loose));
            let own = own.into_iter().chain(t.out.get("mats").and_then(Value::as_array).cloned().unwrap_or_default());
            if let Some(m) = own.last() {
                if slots.is_empty() {
                    slots.push(Value::Null); // the first shape has none
                }
                let i = slots.iter().position(|s| *s == m).unwrap_or(slots.len());
                if i == slots.len() {
                    slots.push(m);
                }
                t.out.insert("slot".into(), json!(i));
            }
        }
        // One list of materials for each turn.
        let list = |m: &Value| m.get("turns").and_then(Value::as_array).cloned();
        if let Some(n) = slots.iter().filter_map(list).map(|t| t.len()).max() {
            let pick = |i: usize| slots.iter().map(|m| list(m).map_or(m.clone(), |t| t[i % t.len()].clone())).collect();
            let all: Vec<Vec<Value>> = (0..n).map(pick).collect();
            slots = all[0].clone();
            self.out.insert("turns".into(), json!(all));
        }
        if !slots.is_empty() {
            self.out.insert("mats".into(), json!(slots));
        }
    }
}

/// The rotation that turns Z to point along `d`.
fn toward(d: [f64; 3], long: f64) -> [f64; 3] {
    let [x, y, z] = d.map(|v| v / long);
    let flat = |v: f64| v.abs() < 1e-9;
    if flat(x) && flat(y) {
        return [if z > 0.0 { 0.0 } else { 180.0 }, 0.0, 0.0];
    }
    if flat(x) && flat(z) {
        return [if y > 0.0 { -90.0 } else { 90.0 }, 0.0, 0.0];
    }
    [0.0, z.clamp(-1.0, 1.0).acos().to_degrees(), y.atan2(x).to_degrees()]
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

/// What is in the file that a text changes.
#[derive(Default)]
pub struct Existing {
    /// Names and kinds.
    objects: Vec<(String, String)>,
    /// Objects that live in another file.
    linked: HashSet<String>,
    /// Names, each with all objects in it, those of inner collections included.
    collections: Vec<(String, Vec<String>)>,
    materials: Vec<String>,
    node_groups: Vec<String>,
    /// What the scene looks through.
    camera: Option<String>,
}

impl Existing {
    pub fn of(s: &Summary) -> Existing {
        fn collect(c: &CollectionNode, out: &mut Vec<(String, Vec<String>)>) -> Vec<String> {
            let i = out.len();
            out.push((c.name.clone(), Vec::new()));
            let mut all = c.objects.clone();
            for inner in &c.children {
                all.extend(collect(inner, out));
            }
            out[i].1.clone_from(&all);
            all
        }
        let scene = s.scenes.iter().find(|s| s.active).or(s.scenes.first());
        let mut e = Existing { camera: scene.and_then(|s| s.camera.clone()), ..Existing::default() };
        for ob in &s.objects {
            if ob.linked_from.is_some() {
                e.linked.insert(ob.name.clone());
                continue;
            }
            let kind = match ob.kind.as_str() {
                "curve" | "surface" => "tube",
                k => k,
            };
            e.objects.push((ob.name.clone(), kind.to_string()));
        }
        for c in s.scenes.iter().map(|s| &s.collection).chain(&s.unlinked_collections) {
            collect(c, &mut e.collections);
        }
        e.materials = s.materials.iter().filter(|m| m.linked_from.is_none()).map(|m| m.name.clone()).collect();
        e.node_groups = s.node_groups.iter().filter(|g| g.linked_from.is_none()).map(|g| g.name.clone()).collect();
        e
    }

    fn kind(&self, name: &str) -> Option<&str> {
        self.objects.iter().find(|o| o.0 == name).map(|o| o.1.as_str())
    }

    /// All lights for `Light*` or `lights`, if nothing is called that; also cameras and so on.
    fn of_kind(&self, what: &str) -> Vec<String> {
        let w = what.strip_suffix('*').unwrap_or(what).to_lowercase();
        let w = w.strip_suffix(['s', '_']).unwrap_or(&w);
        let kind = if w == "curve" { "tube" } else { w };
        self.objects.iter().filter(|o| o.1 == kind).map(|o| o.0.clone()).collect()
    }

    fn inside(&self, collection: &str) -> Option<&Vec<String>> {
        self.collections.iter().find(|c| c.0 == collection).map(|c| &c.1)
    }

    /// The objects that `Table`, `Chair_*`, `Furniture/*` or `Table, Lamp` stand for,
    /// and whether a pattern found them.
    fn pick(&self, what: &str, within: Option<&str>) -> Res<(Vec<String>, bool)> {
        let (mut names, mut by_pattern) = (Vec::new(), false);
        for w in split_top(what, ',') {
            let w = name_of(w)?;
            if self.kind(&w).is_some() {
                names.push(w);
                continue;
            }
            if self.linked.contains(&w) {
                return Err(format!("'{w}' is linked from another file; change it there"));
            }
            // `Tile_{row}_{col}` stands for all that got their names from it.
            if starred(&w) != w {
                let before = names.len();
                names.extend(self.objects.iter().map(|o| &o.0).filter(|n| counted_by(&w, n)).cloned());
                if names.len() > before {
                    by_pattern = true;
                    continue;
                }
            }
            let (coll, pattern) = match w.rsplit_once('/') {
                Some((c, p)) => (Some(c), if p.is_empty() { "*" } else { p }),
                None => (within, w.as_str()),
            };
            if !pattern.contains(['*', '?']) {
                let known = self.objects.iter().map(|o| o.0.as_str());
                return Err(format!("{NO_OBJECT} '{w}'{}", did_you_mean(&w, known)));
            }
            let list: Vec<&String> = match coll {
                None => self.objects.iter().map(|o| &o.0).collect(),
                Some(c) => {
                    let hint = || did_you_mean(c, self.collections.iter().map(|c| c.0.as_str()));
                    self.inside(c)
                        .ok_or_else(|| format!("the file has no collection '{c}'{}", hint()))?
                        .iter()
                        .collect()
                }
            };
            let before = names.len();
            names.extend(list.into_iter().filter(|n| self.kind(n).is_some() && fits(pattern, n)).cloned());
            if names.len() == before && coll.is_none() {
                names.extend(self.of_kind(&w));
            }
            if names.len() == before {
                return Err(format!("no object fits '{w}'"));
            }
            by_pattern = true;
        }
        let mut seen = HashSet::new();
        names.retain(|n| seen.insert(n.clone()));
        Ok((names, by_pattern))
    }
}

/// `Tile_{row}_{col}` as `Tile_*_*`.
fn starred(name: &str) -> String {
    let (mut out, mut rest) = (String::new(), name);
    while let Some((before, (_, after))) = rest.split_once('{').and_then(|(b, r)| Some((b, r.split_once('}')?))) {
        out.push_str(before);
        out.push('*');
        rest = after;
    }
    out + rest
}

/// Whether a name is one that `Tile_{row}_{col}` gives: the same with numbers.
fn counted_by(name: &str, n: &str) -> bool {
    let starred = starred(name);
    let mut rest = n;
    for (i, part) in starred.split('*').enumerate() {
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if i > 0 {
            if digits == 0 {
                return false;
            }
            rest = &rest[digits..];
        }
        match rest.strip_prefix(part) {
            Some(r) => rest = r,
            None => return false,
        }
    }
    rest.is_empty()
}

/// Whether a name fits a pattern with `*` and `?`.
pub fn fits(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    let (mut i, mut j, mut star) = (0, 0, None);
    while j < n.len() {
        if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            i += 1;
            j += 1;
        } else if let Some((s, t)) = star {
            star = Some((s, t + 1));
            i = s + 1;
            j = t + 1;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

/// A line that changes objects of the file.
struct Change {
    object: Object,
    names: Vec<String>,
    by_pattern: bool,
    collection: Option<usize>,
}

#[derive(Default)]
struct Parser {
    /// The file that the text changes, if it doesn't make a new one.
    old: Option<Existing>,
    changes: Vec<Change>,
    deletes: Vec<Value>,
    problems: Vec<Problem>,
    scene: Option<Value>,
    world: Option<Value>,
    materials: Vec<Value>,
    node_groups: Vec<Value>,
    collections: Vec<Value>,
    objects: Vec<(Object, Option<usize>)>,
    /// Object names that are taken.
    names: HashSet<String>,
    /// Names that are in the text.
    written: HashSet<String>,
    /// Names of the objects read so far.
    made: HashSet<String>,
    /// Names of things whose own line has a problem; using them is not another one.
    broken: HashSet<String>,
}

/// Which object of a group with one name the line of object `i` means: the one beside it, or beside what
/// it is a part of (`scope` is its parent), or else the first, which is the one that keeps the name.
fn meant<'a>(
    objects: &'a [(Object, Option<usize>)],
    first: &HashMap<String, usize>,
    group: &[usize],
    i: usize,
    mut scope: Option<&'a String>,
) -> usize {
    // At most once per object: what is its own ancestor is a mistake that is found later.
    for _ in 0..objects.len() {
        let beside: Vec<usize> =
            group.iter().copied().filter(|j| *j != i && objects[*j].0.parent.as_ref() == scope).collect();
        // The last one above the line, if there is one.
        if let Some(j) = beside.iter().rev().find(|j| **j < i).or(beside.first()) {
            return *j;
        }
        match scope.and_then(|p| first.get(p)) {
            Some(up) if group.contains(up) => return *up,
            Some(up) => scope = objects[*up].0.parent.as_ref(),
            None => break,
        }
    }
    group[0]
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
            None if word == "nodegroup" => (r, ""),
            None => r.split_at(settings_start(r, word)),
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

/// `#c22 rough .4`, `color #c22, roughness 0.4` or `Base Color=#c22` as `[name, [values]]`.
fn settings(s: &str) -> Res<Vec<Value>> {
    let mut out = Vec::new();
    for p in split_top(s, ',') {
        let p = tidy(p);
        let w = words(&p);
        let vals: Vec<Val> = w.iter().map(|x| value(x)).collect::<Res<_>>()?;
        let is_word = |i: usize| matches!(vals.get(i), Some(Val::Word(x)) if x != "true" && x != "false");
        // Also `"Transmission Weight" 1`.
        let is_name = |i: usize| is_word(i) || matches!(vals.get(i), Some(Val::Str(_)));
        let mut i = 0;
        while i < w.len() {
            let from = i;
            if !is_name(i) {
                if !matches!(vals[i], Val::Color(_)) {
                    return Err(format!("'{}' has no name; write e.g. 'roughness 0.4'", w[i]));
                }
                i += 1;
                while matches!(vals.get(i), Some(Val::Num(..))) {
                    i += 1;
                }
                let vals: Vec<Value> = vals[from..i].iter().map(Val::json).collect::<Res<_>>()?;
                out.push(json!(["color", vals]));
                continue;
            }
            // These say enough without a number.
            let ready = is_ready(w[i]);
            let alone = ready || ["metal", "metallic", "glass", "glow"].contains(&w[i]);
            i += 1;
            let picture = ["image", "texture", "hdri"].contains(&w[from]);
            let mut name = match &vals[from] {
                Val::Str(whole) => whole.clone(),
                _ => {
                    while !alone && !picture && is_word(i) {
                        i += 1;
                    }
                    w[from..i].join(" ")
                }
            };
            let from = i;
            // `glass 1.33 #c73`: the color is that of the material, and only light has its own with it.
            let plain =
                ready || ["metal", "metallic", "glass", "rough", "roughness", "alpha", "coat"].contains(&name.as_str());
            let glows = ["glow", "emission", "emissive"].contains(&name.as_str());
            let own = |i: usize| !matches!(vals[i], Val::Color(_)) || glows || !plain && i == from;
            while i < w.len() && (!is_name(i) && own(i) || picture && i == from) {
                i += 1;
            }
            let mut vals: Vec<Value> = vals[from..i].iter().map(Val::json).collect::<Res<_>>()?;
            if ready {
                vals.insert(0, json!(name));
                out.push(json!(["ready", vals]));
                continue;
            }
            if name == "glass" {
                // First, so that a roughness that is written counts.
                out.insert(0, json!(["roughness", [0]]));
                name = "transmission".into();
                // `glass 1.33` is how strongly it bends light.
                if vals.first().and_then(Value::as_f64).is_some_and(|n| n > 1.0) {
                    out.push(json!(["IOR", [vals.remove(0)]]));
                }
            }
            if vals.is_empty() && alone {
                vals.push(json!(1));
            }
            out.push(json!([name, vals]));
        }
    }
    Ok(out)
}

/// Where the settings begin in a header without a colon: `material Gold #fc5 metal`.
fn settings_start(s: &str, word: &str) -> usize {
    let starts = |w: &str| match word {
        "scene" => {
            dims(w).is_some() || engine(w).is_some() || w.starts_with('@') || ["frames", "camera", "view"].contains(&w)
        }
        _ => w.starts_with('#') || ["color", "strength", "image", "metal", "glass", "glow", "emission"].contains(&w),
    };
    words(s).into_iter().find(|w| starts(w)).map_or(s.len(), |w| w.as_ptr() as usize - s.as_ptr() as usize)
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
            if self.old.is_some() {
                let what = ["- ", "delete ", "remove "].iter().find_map(|w| text.strip_prefix(w));
                if let Some(what) = what.filter(|w| find_top(w, ":").is_none()) {
                    self.delete(s, what.trim(), coll);
                    continue;
                }
            }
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

    /// A name for a line without one, as Blender gives them: `Cube`, `Cube.001`, `Sun`.
    fn new_name(&mut self, text: &str) -> String {
        let words = words(text);
        let mut kind = words.first().and_then(|w| kind_of(w)).unwrap_or("object");
        if kind == "light" {
            kind = words.iter().find(|w| LIGHTS.contains(w)).unwrap_or(&kind);
        }
        let base = format!("{}{}", kind[..1].to_uppercase(), &kind[1..]);
        let names = (0..).map(|n| if n == 0 { base.clone() } else { format!("{base}.{n:03}") });
        let name = names.into_iter().find(|n| !self.names.contains(n)).expect("there is always a free name");
        self.names.insert(name.clone());
        name
    }

    /// `#c22 Red` makes a material of that color with that name, or uses the one that is there.
    fn name_colors(&mut self) {
        let mut known: HashMap<String, Option<String>> =
            self.materials.iter().filter_map(|m| Some((m["name"].as_str()?.to_string(), None))).collect();
        known.extend(self.old.iter().flat_map(|e| e.materials.iter().map(|m| (m.clone(), None))));
        let mut new = Vec::new();
        let all = self.objects.iter_mut().map(|o| &mut o.0).chain(self.changes.iter_mut().map(|c| &mut c.object));
        for o in all {
            let line = o.line;
            let Object { loose, out, steps, .. } = o;
            let inside = steps.iter_mut().filter_map(|s| match s {
                Step::With(_, t) => Some((&mut t.loose, &mut t.out)),
                _ => None,
            });
            for (loose, out) in std::iter::once((loose, out)).chain(inside) {
                let [name] = &loose[..] else { continue };
                let name = name.clone();
                let color = out.get("mats").and_then(Value::as_array).filter(|m| m.len() == 1).map(|m| &m[0]);
                let Some(text) = color.and_then(|c| c["name"].as_str()).map(|n| format!("#{n}")) else { continue };
                let plain = hex(text.split(' ').next().unwrap_or("")).is_some() && !name.contains('/');
                // `#888 Metal` is a mistake of another kind.
                if !plain || !name.starts_with(char::is_uppercase) || all_words().any(|w| w.eq_ignore_ascii_case(&name))
                {
                    continue;
                }
                match known.get(&name) {
                    Some(Some(first)) if *first != text => {
                        let msg = format!(
                            "material '{name}' is {first} and {text} here; to use the first, write only {name}"
                        );
                        self.problems.push(Problem { line, msg });
                    }
                    Some(_) => {}
                    None => {
                        known.insert(name.clone(), Some(text.clone()));
                        new.push((name, text, line));
                    }
                }
                out.remove("mats");
            }
        }
        for (name, text, line) in new {
            self.material(&Stmt { line, text: text.clone(), children: Vec::new() }, name, &text);
        }
    }

    /// Every name the text gives, so that lines without one don't take them.
    fn read_names(&mut self, v: &[Stmt]) {
        for s in v {
            let name = find_top(&s.text, ":").and_then(|i| name_of(split_count(&s.text[..i]).0).ok());
            self.names.extend(name);
            self.read_names(&s.children);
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

    /// `- Table`, `- Chair_*`, `- Furniture/`, `- material Red`.
    fn delete(&mut self, s: &Stmt, what: &str, coll: Option<usize>) {
        for c in &s.children {
            self.problem(c.line, "nothing can be nested under a line that deletes");
        }
        let Some(old) = &self.old else { return };
        let within = coll.and_then(|i| self.collections[i]["name"].as_str());
        let r = if let Some(m) = what.strip_prefix("material ").filter(|_| old.kind(what).is_none()) {
            name_of(m).and_then(|n| match old.materials.contains(&n) {
                true => Ok(json!({ "line": s.line, "material": n })),
                false => {
                    let hint = did_you_mean(&n, old.materials.iter().map(String::as_str));
                    Err(format!("the file has no material '{n}'{hint}"))
                }
            })
        } else {
            // `Furniture/` is the collection with what is in it, `Furniture/*` only what is in it.
            let whole = what.strip_suffix('/').and_then(|c| name_of(c).ok()).filter(|c| old.inside(c).is_some());
            let empty = whole.as_ref().is_some_and(|c| old.inside(c).is_some_and(Vec::is_empty));
            let names = if empty { Ok(vec![]) } else { old.pick(what, within).map(|p| p.0) };
            names.map(|n| json!({ "line": s.line, "names": n, "collection": whole }))
        };
        let r = self.keep(s.line, r);
        // These are free for lines without a name.
        for n in r.iter().flat_map(|d| d["names"].as_array()).flatten().filter_map(Value::as_str) {
            if !self.written.contains(n) {
                self.names.remove(n);
            }
        }
        self.deletes.extend(r);
    }

    /// A line about something in the file, or None if the line adds something.
    fn change(&mut self, s: &Stmt, coll: Option<usize>) -> Option<Res<Change>> {
        let old = self.old.as_ref()?;
        let within = coll.and_then(|i| self.collections[i]["name"].as_str());
        let bar = find_top(&s.text, "|").unwrap_or(s.text.len());
        let through: String;
        let (head, rest) = match find_top(&s.text, ":").filter(|i| *i < bar) {
            Some(i) => (s.text[..i].trim(), s.text[i + 1..].trim()),
            // `Table at 0 0 1`, without the colon.
            None => {
                let after = |n: &str| s.text.strip_prefix(n).is_some_and(|r| r.is_empty() || r.starts_with([' ', '|']));
                let known = old.objects.iter().map(|o| o.0.as_str()).filter(|n| after(n));
                match known.max_by_key(|n| n.len()) {
                    Some(name) => (name, s.text[name.len()..].trim()),
                    // `camera 35 at 2 -3 1` is about the one the scene looks through.
                    None => {
                        let about = old.camera.as_deref().filter(|_| after("camera"));
                        through = crate::fmt::q(about?);
                        (through.as_str(), s.text.as_str())
                    }
                }
            }
        };
        let first = words(rest).first().copied().unwrap_or("");
        let picked = old.pick(head, within);
        let kind = picked.as_ref().ok().and_then(|(names, _)| {
            let kinds: Vec<&str> = names.iter().filter_map(|n| old.kind(n)).collect();
            // A pattern can find different things; what it says is mostly about meshes.
            kinds.iter().find(|k| **k == "mesh").or(kinds.first()).map(|k| k.to_string())
        });
        // After `- Cam`, `Cam: camera 24` is a new one.
        let gone: HashSet<&str> =
            self.deletes.iter().flat_map(|d| d["names"].as_array()).flatten().filter_map(Value::as_str).collect();
        let again = picked.as_ref().is_ok_and(|(names, _)| names.iter().any(|n| gone.contains(n.as_str())));
        // `Spot: cone 30` is about the light, and so is `Spot: light spot 100W`.
        let about = kind_of(first).unwrap_or("");
        let same = !again && OTHER_KINDS.contains(&about) && about != "copy" && kind.as_deref() == Some(about);
        let adds = kind_of(first).is_some() && !same && !(first == "cone" && kind.as_deref() == Some("light"));
        // `Wood: #8a5a2b` is a material, if there is no such object, and so is `Wood: rough .3` if the file has it.
        let paint = first.starts_with('#') || name_of(head).is_ok_and(|n| old.materials.contains(&n));
        if adds || picked.is_err() && paint {
            return None;
        }
        let picked = picked.map_err(|e| match e.starts_with(NO_OBJECT) {
            true => {
                let add = if e.ends_with('?') { " To" } else { "; to" };
                format!("{e}{add} add one, say what it is: {head}: cube 1x1x1 at 0 0 0")
            }
            false => e,
        });
        Some(picked.and_then(|(names, by_pattern)| {
            let name = if names.len() == 1 { names[0].clone() } else { head.to_string() };
            let mut object = parse_change(s.line, name, kind.as_deref().unwrap_or("mesh"), rest)?;
            // `camera 35 aim Table` is placed so that it sees the table, as a new one is.
            if same && first == "camera" && object.given == [false; 3] && object.out.contains_key("aim") {
                object.data.insert("fit".into(), json!(true));
            }
            Ok(Change { object, names, by_pattern, collection: coll.filter(|_| !by_pattern) })
        }))
    }

    /// Adds a change and what is indented under it.
    fn changed(&mut self, s: &Stmt, c: Change, coll: Option<usize>) {
        let parent = (c.names.len() == 1).then(|| c.names[0].clone());
        self.changes.push(c);
        let (new, old) = (self.objects.len(), self.changes.len());
        self.statements(&s.children, coll);
        let Some(parent) = parent else {
            if let Some(c) = s.children.first() {
                self.problem(c.line, "a child needs one parent, not several");
            }
            return;
        };
        let inner = self.objects[new..].iter_mut().map(|o| &mut o.0);
        for o in inner.chain(self.changes[old..].iter_mut().map(|c| &mut c.object)) {
            if o.parent.is_none() && !o.out.contains_key("no_parent") {
                o.parent = Some(parent.clone());
                o.nested = true;
            }
        }
    }

    fn object(&mut self, s: &Stmt, coll: Option<usize>) {
        if let Some(r) = self.change(s, coll) {
            if let Some(c) = self.keep(s.line, r) {
                self.changed(s, c, coll);
            }
            return;
        }
        let bar = find_top(&s.text, "|").unwrap_or(s.text.len());
        let (head, rest) = match find_top(&s.text, ":").filter(|i| *i < bar) {
            Some(i) => (Some(s.text[..i].trim()), s.text[i + 1..].trim()),
            None if words(&s.text).first().and_then(|w| kind_of(w)).is_some() => (None, s.text.as_str()),
            None => {
                let hint =
                    "expected 'cube 2x1x1 ...', 'Name: kind ...', 'Collection/', or scene, world, material, nodegroup";
                return self.problem(s.line, format!("can't read '{}'; {hint}", s.text));
            }
        };
        let first = words(rest).first().copied().unwrap_or("");
        let known = |h: &str| name_of(h).is_ok_and(|n| self.old.as_ref().is_some_and(|o| o.materials.contains(&n)));
        if let Some(name) = head.filter(|h| rest.starts_with('#') || kind_of(first).is_none() && known(h)) {
            // `Wood: #8a5a2b rough .6`
            if let Some(n) = self.keep(s.line, name_of(name)) {
                self.material(s, n, rest);
            }
            return;
        }
        let r = match head {
            Some(h) => {
                // A quoted name can end in what looks like a number of copies.
                let quoted = h.starts_with('"') && h.ends_with('"');
                let (base, counts) = if quoted { (h, vec![]) } else { split_count(h) };
                name_of(base).and_then(|n| parse_object(s.line, n, counts, rest))
            }
            None => parse_object(s.line, self.new_name(rest), vec![], rest),
        };
        let Some(mut o) = self.keep(s.line, r) else {
            // Remember what it would have made, so one mistake is one message.
            self.broken.extend(head.and_then(|h| name_of(split_count(h).0).ok()));
            let from = self.objects.len();
            self.statements(&s.children, coll);
            self.broken.extend(self.objects.drain(from..).map(|(o, _)| o.name));
            return;
        };
        // The same name again, like a `Roof` in every house, gets a number, as in Blender.
        if !self.made.insert(o.name.clone()) {
            let free = (1..).map(|n| format!("{}.{n:03}", o.name)).find(|n| !self.names.contains(n));
            o.called = free.map(|n| std::mem::replace(&mut o.name, n));
            self.made.insert(o.name.clone());
            self.names.insert(o.name.clone());
        }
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
                c.nested = true;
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
        let mut c = Cursor::new(rest);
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
        let Some(inputs) = self.keep(s.line, settings(rest)) else { return };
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
        let Some(mut inputs) = self.keep(s.line, settings(rest)) else {
            self.broken.insert(name);
            return;
        };
        let nodes = self.nodes(&s.children);
        let Some((ready, plain)) = textured(s.line, &mut inputs, None) else {
            self.materials.push(json!({ "line": s.line, "name": name, "inputs": inputs, "nodes": nodes }));
            return;
        };
        if let Some(c) = s.children.first() {
            self.problem(c.line, "a ready-made material has its own nodes; write either its word or nodes");
        }
        self.materials.push(json!({ "line": s.line, "name": name, "inputs": inputs, "nodes": ready, "plain": plain }));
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

    /// Points names that several objects have at the one that is meant.
    fn resolve(&mut self, first: &HashMap<String, usize>) {
        let mut groups: HashMap<&str, Vec<usize>> = HashMap::new();
        for o in self.objects.iter().filter_map(|o| o.0.called.as_ref()) {
            groups.entry(o).or_default();
        }
        for (i, (o, _)) in self.objects.iter().enumerate() {
            if let Some(g) = groups.get_mut(o.written()) {
                g.push(i);
            }
        }
        let (mut parents, mut points) = (Vec::new(), Vec::new());
        for (i, (o, _)) in self.objects.iter().enumerate() {
            if let Some((p, g)) =
                o.parent.as_ref().filter(|_| !o.nested).and_then(|p| Some((p, groups.get(p.as_str())?)))
            {
                let to = &self.objects[meant(&self.objects, first, g, i, None)].0.name;
                parents.extend((to != p).then(|| (i, to.clone())));
            }
            for (what, n) in o.refs.iter().filter(|r| r.0 != "instancing") {
                let name = n.split(':').next().unwrap_or(n);
                if let Some(g) = groups.get(name) {
                    let to = meant(&self.objects, first, g, i, o.parent.as_ref());
                    points.push((i, *what, name.to_string(), self.objects[to].0.name.clone()));
                }
            }
        }
        for (i, to) in parents {
            self.objects[i].0.parent = Some(to);
        }
        for (i, what, name, to) in points {
            self.objects[i].0.point(what, &name, &to);
        }
    }

    fn finish(mut self) -> Result<Value, Vec<Problem>> {
        let first: HashMap<String, usize> =
            self.objects.iter().enumerate().map(|(i, (o, _))| (o.name.clone(), i)).collect();
        self.resolve(&first);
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
        let gone: HashSet<String> = self
            .deletes
            .iter()
            .flat_map(|d| d["names"].as_array())
            .flatten()
            .filter_map(|n| n.as_str().map(str::to_string))
            .collect();
        // What is in the file and stays there.
        let stays: Vec<(String, String)> =
            self.old.iter().flat_map(|e| &e.objects).filter(|o| !gone.contains(&o.0)).cloned().collect();
        let in_file: HashSet<&str> = stays.iter().map(|o| o.0.as_str()).collect();
        taken.extend(stays.iter().map(|o| o.0.clone()));
        let mut used: HashSet<String> = HashSet::new();
        let mut placed: Vec<Option<Vec<Value>>> = (0..self.objects.len()).map(|_| None).collect();
        let mut solids: Vec<Option<Value>> = (0..self.objects.len()).map(|_| None).collect();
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
                let (own, spots) = match o.place().and_then(|p| Ok((o.solid(&p)?, p.copies, p.spots))) {
                    Ok((solid, copies, spots)) => {
                        solids[i] = solid;
                        (copies, spots)
                    }
                    Err(msg) => {
                        self.problems.push(Problem { line: o.line, msg });
                        (vec![], vec![])
                    }
                };
                let moves =
                    o.out.get("keys").and_then(Value::as_array).is_some_and(|k| k.iter().any(|c| c["path"] == "at"));
                if moves && own.len() > 1 {
                    let msg = "'keys at' would move every copy to one place; animate a parent empty instead".into();
                    self.problems.push(Problem { line: o.line, msg });
                }
                let parents: Vec<(Value, Value)> = match &o.parent {
                    None => vec![(Value::Null, json!(0))],
                    Some(p) => match first.get(p) {
                        Some(j) => {
                            placed[*j].iter().flatten().map(|c| (c["name"].clone(), c["turn"].clone())).collect()
                        }
                        None => vec![(json!(p), json!(0))], // one named copy (`Lamp.001`), checked below
                    },
                };
                total = total.saturating_add(own.len().saturating_mul(parents.len()));
                if total > MAX_COPIES {
                    self.problems
                        .push(Problem { line: o.line, msg: format!("more than {MAX_COPIES} objects in total") });
                    return Err(sorted(self.problems));
                }
                let mut list = Vec::new();
                let mut clash = Vec::new();
                let mut n = 0;
                for (p, turn) in &parents {
                    for (c, spot) in own.iter().zip(&spots) {
                        let marked = numbered(&o.name, *spot, list.len());
                        let base = marked.clone().unwrap_or_else(|| o.name.clone());
                        let mut name = base.clone();
                        let counted = marked.is_none() && !list.is_empty();
                        while used.contains(&name) || counted && taken.contains(&name) {
                            n += 1;
                            name = format!("{base}.{n:03}");
                        }
                        if in_file.contains(name.as_str()) {
                            clash.push(name.clone());
                        }
                        used.insert(name.clone());
                        taken.insert(name.clone());
                        let mut c = c.clone();
                        c["name"] = json!(name);
                        c["parent"] = p.clone();
                        // The one body of each car takes the turn of its car.
                        if own.len() == 1 {
                            c["turn"] = turn.clone();
                        }
                        list.push(c);
                    }
                }
                if !clash.is_empty() {
                    // The shortest way to say which ones they are.
                    let n = o.written();
                    let ways = [n.to_string(), starred(n), format!("{n}, {n}.*"), starred(&format!("{n}, {n}.*"))];
                    let only = |w: &&String| {
                        let fit = |name: &str| w.split(", ").any(|p| fits(p, name));
                        clash.iter().all(|c| fit(c)) && stays.iter().filter(|s| fit(&s.0)).count() == clash.len()
                    };
                    let all = clash.iter().map(|c| crate::fmt::q(c)).collect::<Vec<_>>().join(", ");
                    let quoted = |w: &String| w.split(", ").map(crate::fmt::q).collect::<Vec<_>>().join(", ");
                    let what = ways.iter().find(only).map_or(all, quoted);
                    let (names, them) = (crate::fmt::name_range(&clash), if clash.len() > 1 { "them" } else { "it" });
                    let msg = format!(
                        "the file already has {names}; use another name, or write '- {what}' before it to replace {them}"
                    );
                    self.problems.push(Problem { line: o.line, msg });
                }
                placed[i] = Some(list);
            }
        }

        self.name_colors();
        self.level_copies();

        // Names that can be used: those of the text and those of the file.
        let known = |list: &[Value], old: fn(&Existing) -> Vec<String>| -> Vec<String> {
            let new = list.iter().filter_map(|c| c["name"].as_str().map(str::to_string));
            new.chain(self.old.iter().flat_map(old)).collect()
        };
        let mats = known(&self.materials, |e| e.materials.clone());
        let colls = known(&self.collections, |e| e.collections.iter().map(|c| c.0.clone()).collect());
        let groups = known(&self.node_groups, |e| e.node_groups.clone());
        let mats: Vec<&str> = mats.iter().map(String::as_str).collect();
        let colls: Vec<&str> = colls.iter().map(String::as_str).collect();
        let groups: Vec<&str> = groups.iter().map(String::as_str).collect();

        // Words that name a material, or else a color.
        for o in self.objects.iter_mut().map(|o| &mut o.0).chain(self.changes.iter_mut().map(|c| &mut c.object)) {
            let mut wrong = Vec::new();
            o.paint(&mats, &self.broken, &mut wrong);
            self.problems.extend(wrong.into_iter().map(|msg| Problem { line: o.line, msg }));
        }

        // References.
        let mut bad = Vec::new();
        let object_names = || first.keys().map(String::as_str).chain(in_file.iter().copied());
        for o in self.objects.iter().map(|o| &o.0).chain(self.changes.iter().map(|c| &c.object)) {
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
                if !m.is_null() && m.get("color").is_none() && !mats.contains(&n) {
                    miss("material", n, "material", did_you_mean(n, mats.iter().copied()));
                }
            }
        }
        if let Some(c) = self.scene.as_ref().and_then(|s| s["camera"].as_str()) {
            let line = self.scene.as_ref().and_then(|s| s["line"].as_u64()).unwrap_or(1) as usize;
            let all = self.objects.iter().map(|(o, _)| (o.name.as_str(), o.kind.as_str()));
            let all = all.chain(stays.iter().map(|o| (o.0.as_str(), o.1.as_str())));
            let cams: Vec<&str> = all.filter(|o| o.1 == "camera").map(|o| o.0).collect();
            if !self.broken.contains(c) && !cams.contains(&c) {
                bad.push(Problem { line, msg: format!("camera '{c}': no such camera{}", did_you_mean(c, cams)) });
            }
        }
        self.problems.extend(bad);
        if self.world.is_none()
            && self.objects.is_empty()
            && self.materials.is_empty()
            && self.node_groups.is_empty()
            && self.problems.is_empty()
            && self.old.is_none()
        {
            self.problems.push(Problem { line: 1, msg: "nothing to build".into() });
        }
        let mut changes = Vec::new();
        for Change { object: mut o, names, by_pattern, collection } in self.changes {
            if names.len() > 1 && o.given.contains(&true) {
                let msg = format!("'at' would put all {} in one place; 'move X Y Z' moves them together", names.len());
                self.problems.push(Problem { line: o.line, msg });
            }
            let mut copies = Vec::new();
            let mut solid = Value::Null;
            for n in names {
                if gone.contains(&n) {
                    let msg = format!("'{n}' is changed here and deleted by another line");
                    self.problems.push(Problem { line: o.line, msg });
                }
                o.name = n;
                match o.place().and_then(|p| Ok((o.solid(&p)?, p.copies))) {
                    Ok((steps, mut one)) => {
                        one[0]["name"] = json!(o.name);
                        copies.append(&mut one);
                        solid = steps.unwrap_or(Value::Null);
                    }
                    Err(msg) => self.problems.push(Problem { line: o.line, msg }),
                }
            }
            put_slots(&mut solid, &o.steps);
            let mut m = o.out;
            m.insert("solid".into(), solid);
            m.extend(o.parent.map(|p| ("parent".to_string(), json!(p))));
            let rest = json!({
                "line": o.line, "kind": o.kind, "data": o.data, "copies": copies, "by_pattern": by_pattern,
                "collection": collection, "given": o.given, "wrote": o.wrote, "move": o.moved,
            });
            m.extend(rest.as_object().cloned().unwrap_or_default());
            changes.push(json!(m));
        }
        if !self.problems.is_empty() {
            return Err(sorted(self.problems));
        }

        let objects: Vec<Value> = self
            .objects
            .into_iter()
            .zip(placed)
            .zip(solids)
            .map(|(((o, coll), copies), solid)| {
                let mut m = o.out;
                if let Some(mut solid) = solid {
                    put_slots(&mut solid, &o.steps);
                    m.insert("solid".into(), solid);
                }
                m.insert("line".into(), json!(o.line));
                m.insert("name".into(), json!(o.name));
                m.insert("kind".into(), json!(o.kind));
                m.insert("data".into(), json!(o.data));
                m.insert("collection".into(), json!(coll));
                m.insert("copies".into(), json!(copies.unwrap_or_default()));
                if o.kind == "copy" {
                    m.insert("wrote".into(), json!(o.wrote));
                }
                json!(m)
            })
            .collect();
        Ok(json!({
            "deletes": self.deletes,
            "changes": changes,
            "scene": self.scene,
            "world": self.world,
            "materials": self.materials,
            "node_groups": self.node_groups,
            "collections": self.collections,
            "objects": objects,
        }))
    }
}

impl Parser {
    /// A copy without a height is as high as the original, or stands on the same thing.
    fn level_copies(&mut self) {
        for i in 0..self.objects.len() {
            let o = &self.objects[i].0;
            let placed = o.given[2] || o.span.is_some() || ["on", "rest"].iter().any(|k| o.out.contains_key(*k));
            if o.kind != "copy" || placed {
                continue;
            }
            let of = o.data.get("of").and_then(Value::as_str).unwrap_or("");
            let first = self.objects.iter().map(|o| &o.0).find(|o| o.kind != "copy" && o.name == of);
            if first.is_some_and(|f| f.parent != o.parent) {
                continue;
            }
            let on =
                first.and_then(|f| ["on", "rest"].iter().find_map(|k| Some((k.to_string(), f.out.get(*k)?.clone()))));
            match on {
                // One with a height over it is as high over it.
                Some(_) if first.is_some_and(Object::lifted) => {
                    let (k, v) = on.unwrap_or_default();
                    let out = &mut self.objects[i].0.out;
                    out.insert(k, v);
                    out.insert("lifted".into(), json!(true));
                    out.insert("level".into(), json!(true));
                }
                Some((k, v)) => {
                    self.objects[i].0.out.insert(k, v);
                }
                None => {
                    self.objects[i].0.out.insert("level".into(), json!(true));
                }
            }
        }
    }
}

/// Which material slot the surface of each step gets, known once all materials are.
fn put_slots(solid: &mut Value, steps: &[Step]) {
    for (step, s) in solid.get_mut("steps").and_then(Value::as_array_mut).into_iter().flatten().zip(steps) {
        if let (Step::With(_, t), Some(step)) = (s, step.as_object_mut()) {
            step.insert("slot".into(), t.out.get("slot").cloned().unwrap_or(json!(0)));
        }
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
        let units: Vec<u16> = b.as_chunks().0.iter().map(|c| read(*c)).collect();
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
    read(src, None)
}

/// Parses text that changes a file: lines about what is in it, and lines that add something.
pub fn parse_edit(src: &str, file: Existing) -> Result<Value, Vec<Problem>> {
    read(src, Some(file))
}

fn read(src: &str, old: Option<Existing>) -> Result<Value, Vec<Problem>> {
    let mut p = Parser { old, ..Parser::default() };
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
    p.read_names(&tree);
    p.written.clone_from(&p.names);
    p.names.extend(p.old.iter().flat_map(|e| &e.objects).map(|o| o.0.clone()));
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
    fn ready_made_materials() {
        for r in ready_made() {
            let (nodes, _) = textured(1, &mut vec![json!(["ready", [r.words[0]]])], None).unwrap();
            assert_eq!(nodes.as_array().unwrap().len(), r.nodes.len(), "{}: a line is no node", r.words[0]);
            let text = nodes.to_string();
            assert!(
                !text.contains("COLOR") && text.contains("\"name\":\"Skin\"") && text.contains("\"name\":\"Paint\"")
            );
        }
        // The size, the color and the roughness in any order; other settings are left for the material.
        for text in
            ["wood 2 #b98a56 rough .4 coat .2", "#b98a56 rough .4 wood 2 coat .2", "coat .2 rough .4 wood 2 #b98a56"]
        {
            let m = &plan(&format!("material Oak: {text}"))["materials"][0];
            assert_eq!(m["inputs"], json!([["coat", [0.2]]]), "{text}");
            assert_eq!(m["plain"]["rough"], 0.4);
            let size = m["nodes"].as_array().unwrap().iter().find(|n| n["name"] == "Size").unwrap();
            assert_eq!(size["inputs"][1]["value"], 0.5, "{text}");
        }
        // On a part: alone, with a color before or after it, or as the name of a material.
        let mats = |text: &str| plan(text)["objects"][0]["mats"].clone();
        assert_eq!(mats("A: cube 1 wood")[0]["name"], "wood");
        assert!(mats("A: cube 1 wood")[0]["nodes"].is_array());
        assert_eq!(mats("A: cube 1 wood #b98a56 rough .3")[0]["name"], "wood #b98a56 rough .3");
        assert_eq!(mats("A: cube 1 #b98a56 leather").as_array().unwrap().len(), 1);
        assert_eq!(mats("A: cube 1 wood\nmaterial wood: #c22")[0], json!({ "name": "wood" }));
        assert!(parse("material A: wood\n  N: TexNoise").is_err());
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
            ("A: cube (1, 2, 3)", "has no word before it"),
            ("A: cube, at (1, 2", "a bracket is not closed"),
            ("A: cube, ortho 3", "doesn't apply to a cube"),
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

    #[test]
    fn a_name_can_be_in_several_parts() {
        let p = plan(
            "HouseA x2: cube step 9\n  Roof: cone\n    Vane: cube\n  Eye: light spot 9 aim Roof\n\
             HouseB: cube\n  Roof: cone\n    Vane: cube\n    Bell: cube | constraints TrackTo(-> Roof)\n  Eye: light spot 9 aim Roof\n\
             Far: light spot 9 aim Roof\nBook: cube\nBook: cube on Book\nBook: copy Book on Book\nPin: cube | parent Book",
        );
        let of = |v: &Value| {
            v.as_array().unwrap().iter().map(|c| (text(&c["name"]), text(&c["parent"]))).collect::<Vec<_>>()
        };
        fn text(v: &Value) -> String {
            v.as_str().unwrap_or("").to_string()
        }
        let all: Vec<_> = p["objects"].as_array().unwrap().iter().map(|o| of(&o["copies"])).collect();
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(all[1], [pair("Roof", "HouseA"), pair("Roof.002", "HouseA.001")]);
        assert_eq!(all[2], [pair("Vane", "Roof"), pair("Vane.002", "Roof.002")]);
        assert_eq!(all[5], [pair("Roof.001", "HouseB")]);
        assert_eq!(all[6], [pair("Vane.001", "Roof.001")]);
        assert_eq!((&p["objects"][3]["aim"], &p["objects"][8]["aim"]), (&json!("Roof"), &json!("Roof.001")));
        assert_eq!(p["objects"][7]["constraints"][0]["args"][0]["ref"], "Roof.001");
        // From outside, it is the one that keeps the name.
        assert_eq!(p["objects"][9]["aim"], "Roof");
        assert_eq!((&p["objects"][11]["on"], &p["objects"][12]["on"]), (&json!("Book"), &json!("Book.001")));
        assert_eq!(p["objects"][12]["data"]["of"], "Book.001");
        assert_eq!(all[13], [pair("Pin", "Book.002")]);
    }

    /// A file with a table, two chairs, a light and a camera.
    fn file() -> Existing {
        let objects =
            [("Table", "mesh"), ("Chair_1", "mesh"), ("Chair_2", "mesh"), ("Key", "light"), ("Cam", "camera")];
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        Existing {
            objects: objects.iter().map(|o| (o.0.to_string(), o.1.to_string())).collect(),
            collections: vec![("Furniture".into(), names(&["Table", "Chair_1", "Chair_2"]))],
            materials: names(&["Wood"]),
            camera: Some("Cam".into()),
            ..Existing::default()
        }
    }

    #[test]
    fn lines_about_a_file_change_it() {
        let p = |s: &str| parse_edit(s, file()).unwrap_or_else(|e| panic!("{s}: {e:?}"));
        let names = |v: &Value| -> Vec<String> {
            let v = v.as_array().unwrap().iter();
            v.map(|c| c["name"].as_str().or(c.as_str()).unwrap().to_string()).collect()
        };
        for (text, want) in [
            ("Table: at 0 0 1", &["Table"][..]),
            ("Table at 0 0 1", &["Table"]),
            ("Chair_*: scale 2", &["Chair_1", "Chair_2"]),
            ("Chair_{1}: Wood", &["Chair_1", "Chair_2"]),
            ("Furniture/*: mods Bevel(width .1)", &["Table", "Chair_1", "Chair_2"]),
            ("Furniture/\n  Chair_?: Wood", &["Chair_1", "Chair_2"]),
            ("Table, Key: move 0 0 1", &["Table", "Key"]),
            ("Key: light sun 5", &["Key"]),
            ("camera 50 at 0 0 5", &["Cam"]),
        ] {
            let p = p(text);
            assert_eq!(names(&p["changes"][0]["copies"]), want, "{text}");
            assert_eq!(p["objects"], json!([]), "{text}");
        }
        for text in ["Wood: rough .3", "Wood: #c22", "material Wood: rough .3"] {
            assert_eq!(p(text)["materials"][0]["name"], "Wood", "{text}");
        }
        // What isn't in the file is added.
        for (text, want) in [("Vase: sphere r.2 on Table", "Vase"), ("cube 1", "Cube"), ("light point 5", "Point")] {
            assert_eq!(names(&p(text)["objects"][0]["copies"]), [want], "{text}");
        }
        for (text, want) in [
            ("- Table", &["Table"][..]),
            ("- Chair_*", &["Chair_1", "Chair_2"]),
            ("- Chair_{1}", &["Chair_1", "Chair_2"]),
            ("- Furniture/", &["Table", "Chair_1", "Chair_2"]),
        ] {
            assert_eq!(names(&p(text)["deletes"][0]["names"]), want, "{text}");
        }
        // Deleted and written again, also without a name.
        assert_eq!(names(&p("- Table\nTable: cylinder r1 h.1")["objects"][0]["copies"]), ["Table"]);
        assert_eq!(names(&p("- Cam\ncamera 24 at 1 1 1")["objects"][0]["copies"]), ["Camera"]);
        // `aim` without a place frames what it aims at, but only if the line says that it is a camera.
        assert_eq!(p("camera 35 aim Table")["changes"][0]["data"]["fit"], true);
        assert!(p("Cam: aim Table")["changes"][0]["data"]["fit"].is_null());
    }

    #[test]
    fn mistakes_about_a_file_are_explained() {
        for (text, want) in [
            ("Tabel: at 0 0 1", "1: the file has no object 'Tabel'; did you mean 'Table'?"),
            ("- Tabel", "1: the file has no object 'Tabel'; did you mean 'Table'?"),
            ("Stool_*: at 0 0 1", "1: no object fits 'Stool_*'"),
            ("Table: cube 1", "1: the file already has Table; use another name, or write '- Table' before it"),
            ("Chair_{1}: cube .1 at ±1 0 0", "already has Chair_1, Chair_2; use another name, or write '- Chair_*'"),
            ("Chair_*: at 0 0 1", "'at' would put all 2 in one place; 'move X Y Z' moves them together"),
            ("Chair_{1}: x2 ring 1", "to lay them out anew, write '- Chair_{1}' and then this line with its shape"),
            ("Table x2: step 1", "1: "),
            ("Table: x2 step 1", "Table is one object in the file"),
            ("Table: r.5", "has only its size, like size 1x1x.5"),
            ("Table: at ±1 0 0", "± makes one copy on each side"),
            ("- Table\nTable: at 0 0 1", "2: "),
        ] {
            let e: Vec<String> =
                parse_edit(text, file()).expect_err(text).iter().map(|p| format!("{}: {}", p.line, p.msg)).collect();
            assert!(e[0].contains(want), "{text:?} should say {want:?}: {e:?}");
        }
    }
}
