//! `blendpeek show`: dump the raw fields of one datablock (or any struct),
//! skipping zeros, padding and runtime-only pointers unless asked.

use serde_json::{Map, Value};

use crate::dna::Field;
use crate::fmt::num;
use crate::ids::{type_label, Ids};
use crate::view::{read_scalar, SRef, Scalar};

pub struct ShowOpts {
    /// Include zero values, padding and null pointers.
    pub all: bool,
    /// How many levels of non-ID pointers / lists to expand.
    pub depth: usize,
    /// Only print fields whose path starts with one of these.
    pub filters: Vec<String>,
    /// Maximum items printed per list or struct array.
    pub max_items: usize,
}

pub struct Shower<'a, 'b> {
    pub ids: &'b Ids<'a>,
    pub opts: &'b ShowOpts,
    pub out: Vec<(String, Value)>,
    /// How deep the walk is inside embedded structs (bounded: a damaged file
    /// can define a struct that contains itself).
    nest: usize,
    /// Fields visited so far; the walk stops at `MAX_VISITS`.
    visits: usize,
    /// The walk hit `MAX_VISITS` or `MAX_FIELDS` and the output is incomplete.
    pub truncated: bool,
}

/// Work and output limits for one dump: generous for real data (a whole
/// scene at depth 2 is a few thousand fields), finite for damaged files.
const MAX_VISITS: usize = 1_000_000;
const MAX_FIELDS: usize = 50_000;
const TRUNCATED: &str = "... (output stopped early: name fields to show, or lower --depth)";

fn is_padding(name: &str) -> bool {
    name.starts_with("_pad") || (name.starts_with("pad") && name[3..].chars().all(|c| c.is_ascii_digit()))
}

fn is_runtime(fld: &Field) -> bool {
    fld.ty.contains("::") || fld.name == "runtime" || fld.ty.ends_with("Runtime") || fld.name == "py_instance"
}

/// Python (RNA) names of common fields whose stored (DNA) name differs.
const RNA_NAMES: &[(&str, &str)] = &[
    ("name", "id.name"),
    ("location", "loc"),
    ("scale", "size"),
    ("rotation_euler", "rot"),
    ("rotation_quaternion", "quat"),
    ("rotation_axis_angle", "rotAxis"),
    ("rotation_mode", "rotmode"),
    ("delta_location", "dloc"),
    ("delta_scale", "dscale"),
    ("delta_rotation_euler", "drot"),
    ("delta_rotation_quaternion", "dquat"),
    ("parent_type", "partype"),
    ("material_slots", "mat"),
    ("frame_start", "r.sfra"),
    ("frame_end", "r.efra"),
];

/// What the user may have meant by a field filter that matched nothing:
/// the DNA name of a Python name, or fields whose names contain each other.
pub fn suggest(r: SRef<'_>, filter: &str) -> Vec<String> {
    let names: Vec<&str> = r.def().fields.iter().map(|f| f.name.as_str()).filter(|n| !is_padding(n)).collect();
    let first = filter.split(['.', '[']).next().unwrap_or(filter);
    let mut out: Vec<String> = Vec::new();
    for (rna, dna) in RNA_NAMES {
        if *rna == first && names.contains(&dna.split('.').next().unwrap_or(dna)) {
            out.push(dna.to_string());
        }
    }
    let want = first.to_ascii_lowercase();
    for n in &names {
        let have = n.to_ascii_lowercase();
        let close = want.len() >= 3 && have.len() >= 3 && (have.contains(&want) || want.contains(&have));
        if close && !out.iter().any(|o| o == n) {
            out.push(n.to_string());
        }
    }
    out.truncate(8);
    out
}

impl<'a, 'b> Shower<'a, 'b> {
    pub fn new(ids: &'b Ids<'a>, opts: &'b ShowOpts) -> Self {
        Shower { ids, opts, out: Vec::new(), nest: 0, visits: 0, truncated: false }
    }

    fn wanted(&self, path: &str, is_container: bool) -> bool {
        if self.opts.filters.is_empty() {
            return true;
        }
        self.opts.filters.iter().any(|flt| {
            let flt = flt.as_str();
            path == flt
                || path.starts_with(&format!("{flt}."))
                || path.starts_with(&format!("{flt}["))
                || (is_container && (flt.starts_with(&format!("{path}.")) || flt.starts_with(&format!("{path}["))))
        })
    }

    /// The field was named on the command line: print it even when it is
    /// zero, empty, padding or runtime data.
    fn named(&self, path: &str) -> bool {
        self.opts.filters.iter().any(|f| f == path)
    }

    /// Filters that matched no printed field.
    pub fn unmatched(&self) -> Vec<&str> {
        let hit = |flt: &str| {
            self.out
                .iter()
                .any(|(p, _)| p == flt || p.starts_with(&format!("{flt}.")) || p.starts_with(&format!("{flt}[")))
        };
        self.opts.filters.iter().map(String::as_str).filter(|f| !hit(f)).collect()
    }

    fn emit(&mut self, path: String, v: Value) {
        if self.out.len() >= MAX_FIELDS {
            self.truncated = true;
        } else if self.wanted(&path, false) {
            self.out.push((path, v));
        }
    }

    pub fn walk(&mut self, r: SRef<'a>, prefix: &str, depth: usize) {
        let def = r.def();
        for fld in &def.fields {
            self.visits += 1;
            if self.visits > MAX_VISITS || self.out.len() >= MAX_FIELDS {
                self.truncated = true;
                return;
            }
            let path = if prefix.is_empty() { fld.name.clone() } else { format!("{prefix}.{}", fld.name) };
            let keep = self.opts.all || self.named(&path);
            if !keep && (is_padding(&fld.name) || is_runtime(fld)) {
                continue;
            }
            if !keep && fld.ptr == 1 && matches!(fld.name.as_str(), "next" | "prev" | "orig_id" | "newid") {
                continue;
            }
            if !self.wanted(&path, true) {
                continue;
            }
            let off = r.off + fld.offset;
            if fld.is_ptr() {
                self.pointer(r, fld, off, path, depth);
                continue;
            }
            let sub = r.f.dna.struct_of_type.get(fld.type_idx).copied().flatten();
            match sub {
                Some(si) if fld.ty == "ListBase" && fld.dims.is_empty() => {
                    let lb = SRef { s: si, off, ..r };
                    self.listbase(r, lb, &fld.name, path, depth);
                }
                Some(_) if self.nest >= 16 => {}
                Some(si) => {
                    let n = fld.count();
                    let es = fld.elem_size();
                    self.nest += 1;
                    if n == 1 && fld.dims.is_empty() {
                        self.walk(SRef { s: si, off, ..r }, &path, depth);
                    } else {
                        for i in 0..n.min(self.opts.max_items) {
                            self.walk(SRef { s: si, off: off + i * es, ..r }, &format!("{path}[{i}]"), depth);
                        }
                    }
                    self.nest -= 1;
                }
                None => {
                    if let Some(v) = self.scalar_value(r, fld, off, keep) {
                        self.emit(path, v);
                    }
                }
            }
        }
    }

    /// The value of a plain field; `None` for zeros and empty strings unless `keep`.
    fn scalar_value(&self, r: SRef<'a>, fld: &Field, off: usize, keep: bool) -> Option<Value> {
        if fld.ty == "char" && !fld.dims.is_empty() && fld.count() > 1 {
            let raw = r.f.data.get(off..off + fld.size)?;
            let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
            let text = &raw[..end];
            let printable = text.iter().all(|&c| c >= 0x20 || c == b'\t' || c == b'\n');
            if printable {
                if text.is_empty() && !keep {
                    return None;
                }
                return Some(Value::String(String::from_utf8_lossy(text).into_owned()));
            }
        }
        let es = fld.elem_size();
        let vals: Vec<Scalar> = (0..fld.count()).filter_map(|i| read_scalar(r.f, fld, off + i * es)).collect();
        if vals.is_empty() {
            return None;
        }
        if !keep && vals.iter().all(|v| v.as_f64() == 0.0) {
            return None;
        }
        let conv = |s: &Scalar| match s {
            Scalar::I(i) => Value::from(*i),
            Scalar::F(x) => serde_json::Number::from_f64(num_round(*x)).map(Value::Number).unwrap_or(Value::Null),
        };
        if vals.len() == 1 && fld.dims.is_empty() {
            return Some(conv(&vals[0]));
        }
        if fld.dims.len() == 2 {
            let cols = fld.dims[1].max(1);
            return Some(Value::Array(
                vals.chunks(cols).map(|row| Value::Array(row.iter().map(conv).collect())).collect(),
            ));
        }
        Some(Value::Array(vals.iter().map(conv).collect()))
    }

    fn pointer(&mut self, r: SRef<'a>, fld: &Field, off: usize, path: String, depth: usize) {
        let f = r.f;
        let ps = f.header.ptr_size;
        if !fld.dims.is_empty() {
            // inline pointer array, e.g. `*mtex[18]`
            let mut items = Vec::new();
            for i in 0..fld.count() {
                let p = f.bytes().ptr(off + i * ps, ps).unwrap_or(0);
                if p != 0 {
                    items.push(Value::String(self.describe_ptr(r.block, p, &fld.ty)));
                }
            }
            if !items.is_empty() || self.opts.all || self.named(&path) {
                self.emit(path, Value::Array(items));
            }
            return;
        }
        let p = f.bytes().ptr(off, ps).unwrap_or(0);
        if p == 0 {
            if self.opts.all || self.named(&path) {
                self.emit(path, Value::Null);
            }
            return;
        }
        if fld.func {
            return;
        }
        if fld.ty == "char" && fld.ptr == 1 {
            if let Some(s) = r.string(&fld.name) {
                self.emit(path, Value::String(s));
                return;
            }
        }
        if fld.ptr >= 2 {
            let arr = f.lookup(r.block, p, false);
            let n = arr.map(|bi| f.blocks[bi].len / ps).unwrap_or(0);
            let targets: Vec<SRef<'a>> = (0..n)
                .filter_map(|i| {
                    let q = f.bytes().ptr(f.blocks[arr?].start + i * ps, ps)?;
                    f.resolve(r.block, q, &fld.ty)
                })
                .collect();
            if depth > 0 {
                for (i, t) in targets.iter().enumerate().take(self.opts.max_items) {
                    self.expand(*t, &format!("{path}[{i}]"), depth - 1);
                }
            } else {
                let items = targets.iter().map(|t| Value::String(self.describe(*t))).collect();
                self.emit(path, Value::Array(items));
            }
            return;
        }
        match f.resolve(r.block, p, &fld.ty) {
            Some(t) if self.id_of(t).is_some() => {
                let d = self.describe(t);
                self.emit(path, Value::String(d));
            }
            Some(t) if depth > 0 && t.type_name() != "raw_data" => {
                let size = t.def().size.max(1);
                let bl = &f.blocks[t.block];
                let n = if bl.sdna as usize == t.s { bl.nr.min(bl.len / size) } else { 1 };
                if n > 1 {
                    for i in 0..n.min(self.opts.max_items) {
                        let el = SRef { off: t.off + i * size, ..t };
                        self.walk(el, &format!("{path}[{i}]"), depth - 1);
                    }
                    if n > self.opts.max_items {
                        self.emit(format!("{path}[..]"), Value::String(format!("{} more", n - self.opts.max_items)));
                    }
                } else {
                    self.walk(t, &path, depth - 1);
                }
            }
            Some(t) => {
                let d = self.describe(t);
                self.emit(path, Value::String(d));
            }
            None => self.emit(path, Value::String(format!("-> {} (unresolved)", fld.ty))),
        }
    }

    fn expand(&mut self, t: SRef<'a>, path: &str, depth: usize) {
        if let Some(id) = self.id_of(t) {
            self.emit(path.to_string(), Value::String(id));
        } else {
            self.walk(t, path, depth);
        }
    }

    fn listbase(&mut self, owner: SRef<'a>, _lb: SRef<'a>, name: &str, path: String, depth: usize) {
        let items = owner.list(name);
        if items.is_empty() {
            if self.opts.all || self.named(&path) {
                self.emit(path, Value::Array(vec![]));
            }
            return;
        }
        if depth > 0 {
            for (i, it) in items.iter().enumerate().take(self.opts.max_items) {
                self.expand(*it, &format!("{path}[{i}]"), depth - 1);
            }
            if items.len() > self.opts.max_items {
                self.emit(format!("{path}[..]"), Value::String(format!("{} more", items.len() - self.opts.max_items)));
            }
        } else {
            let names: Vec<Value> =
                items.iter().take(self.opts.max_items).map(|t| Value::String(self.describe(*t))).collect();
            let mut v = names;
            if items.len() > self.opts.max_items {
                v.push(Value::String(format!("... {} more", items.len() - self.opts.max_items)));
            }
            self.emit(path, Value::Array(v));
        }
    }

    /// Short description of a struct: its ID name, its `name` field, or its type.
    /// `type:name` if `t` is the start of an ID datablock.
    pub fn id_of(&self, t: SRef<'a>) -> Option<String> {
        let bl = &t.f.blocks[t.block];
        if !bl.is_id() || t.off != bl.start {
            return None;
        }
        let e = self.ids.at(bl.old)?;
        Some(format!("{}:{}", type_label(&e.code), e.name))
    }

    pub fn describe(&self, t: SRef<'a>) -> String {
        if let Some(id) = self.id_of(t) {
            return id;
        }
        let ty = t.type_name();
        let label =
            ["name", "idname", "identifier", "rna_path"].iter().find_map(|n| t.string(n).filter(|s| !s.is_empty()));
        match label {
            Some(l) => format!("{ty} '{l}'"),
            None => ty.to_string(),
        }
    }

    fn describe_ptr(&self, from: usize, p: u64, decl: &str) -> String {
        match self.ids_file().and_then(|f| f.resolve(from, p, decl)) {
            Some(t) => self.describe(t),
            None => format!("-> {decl}"),
        }
    }

    fn ids_file(&self) -> Option<&'a crate::file::BlendFile> {
        self.ids.all.first().map(|e| e.r.f)
    }

    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        for (k, v) in &self.out {
            m.insert(k.clone(), v.clone());
        }
        if self.truncated {
            m.insert("...".into(), Value::String(TRUNCATED.into()));
        }
        Value::Object(m)
    }

    pub fn to_text(&self) -> String {
        let mut s = String::new();
        for (k, v) in &self.out {
            s.push_str(k);
            s.push_str(" = ");
            s.push_str(&value_text(v));
            s.push('\n');
        }
        if self.truncated {
            s.push_str(TRUNCATED);
            s.push('\n');
        }
        s
    }
}

fn num_round(x: f64) -> f64 {
    if x.is_finite() {
        let r = (x * 1e6).round() / 1e6;
        if r == 0.0 {
            0.0
        } else {
            r
        }
    } else {
        x
    }
}

pub fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => {
            if s.contains(' ') || s.is_empty() || s.contains(',') {
                format!("{s:?}")
            } else {
                s.clone()
            }
        }
        Value::Number(n) => n.as_f64().map(num).unwrap_or_else(|| n.to_string()),
        Value::Array(a) => format!("[{}]", a.iter().map(value_text).collect::<Vec<_>>().join(", ")),
        Value::Null => "null".into(),
        other => other.to_string(),
    }
}
