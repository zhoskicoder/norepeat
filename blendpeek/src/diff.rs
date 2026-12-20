//! `blendpeek diff`: semantic differences between two .blend files.
//!
//! Both summaries are flattened into `entity -> attribute -> fact` maps and
//! compared, so the output names what changed ("object Hero: location
//! (0, 0, 0) -> (2, 0, 0)") instead of which bytes moved.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::build::Shape;
use crate::fmt::{name_range, num, q, vec3};
use crate::model::*;
use crate::nodes::{self, TreeInfo};
use crate::props;
use crate::text::{constraint_text, modifier_text, object_line};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Fact {
    One(String),
    Many(Vec<String>),
}

type Attrs = BTreeMap<String, Fact>;
type Facts = BTreeMap<String, Attrs>;

fn put(m: &mut Attrs, k: &str, v: impl Into<String>) {
    let v = v.into();
    if !v.is_empty() {
        m.insert(k.to_string(), Fact::One(v));
    }
}

fn put_list(m: &mut Attrs, k: &str, v: Vec<String>) {
    if !v.is_empty() {
        m.insert(k.to_string(), Fact::Many(v));
    }
}

fn yes(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        ""
    }
}

fn tree_facts(m: &mut Attrs, t: &TreeInfo) {
    put_list(m, "nodes", t.nodes.iter().map(|n| format!("{} {}", n.name, nodes::node_kind_text(n))).collect());
    put_list(m, "links", t.links.iter().map(|l| l.text()).collect());
    put_list(m, "inputs", t.inputs.iter().map(|s| s.name.clone()).collect());
    put_list(m, "outputs", t.outputs.iter().map(|s| s.name.clone()).collect());
    for n in &t.nodes {
        for (k, v) in &n.inputs {
            put(m, &format!("input {}.{}", n.name, k), nodes::value_text(v));
        }
    }
}

fn collection_facts(facts: &mut Facts, c: &CollectionNode, scene: &str) {
    let key = if c.name == "Scene Collection" {
        format!("collection {scene}/Scene Collection")
    } else {
        format!("collection {}", crate::model::id_key(&c.name, c.linked_from.as_deref()))
    };
    let m = facts.entry(key).or_default();
    put_list(m, "objects", c.objects.clone());
    put_list(m, "children", c.children.iter().map(|x| x.name.clone()).collect());
    put(m, "flags", c.flags.join(" "));
    put(m, "linked from", c.linked_from.clone().unwrap_or_default());
    for ch in &c.children {
        collection_facts(facts, ch, scene);
    }
}

/// Everything about an object except what other facts cover.
fn object_kind_text(ob: &ObjectInfo) -> String {
    let bare = ObjectInfo {
        location: [0.0; 3],
        rotation: [0.0; 3],
        rotation_mode: None,
        quaternion: None,
        axis_angle: None,
        scale: [1.0; 3],
        dimensions: None,
        parent: None,
        parent_bone: None,
        flags: Vec::new(),
        modifiers: Vec::new(),
        constraints: Vec::new(),
        materials: Vec::new(),
        action: None,
        drivers: 0,
        particle_systems: Vec::new(),
        custom_props: serde_json::Map::new(),
        ..ob.clone()
    };
    let line = object_line(&bare);
    line.split_once(": ").map(|(_, r)| r.to_string()).unwrap_or(line)
}

pub fn facts(s: &Summary) -> Facts {
    let mut f: Facts = BTreeMap::new();
    {
        let m = f.entry("file".into()).or_default();
        put(m, "blender", s.file.blender.clone());
        put(m, "compression", format!("{:?}", s.file.compression).to_lowercase());
    }
    for sc in &s.scenes {
        let m = f.entry(format!("scene {}", sc.name)).or_default();
        put(m, "frames", format!("{}-{}", sc.frames[0], sc.frames[1]));
        put(m, "fps", num(sc.fps));
        put(m, "resolution", format!("{}x{}", sc.resolution[0], sc.resolution[1]));
        put(m, "resolution %", sc.resolution_percent.map(|p| p.to_string()).unwrap_or_default());
        put(m, "engine", sc.engine.clone());
        put(m, "samples", sc.samples.map(|n| n.to_string()).unwrap_or_default());
        put(m, "camera", sc.camera.clone().unwrap_or_default());
        put(m, "world", sc.world.clone().unwrap_or_default());
        put(m, "background scene", sc.background_set.clone().unwrap_or_default());
        put(m, "units", sc.units.clone().unwrap_or_default());
        put(m, "unit scale", sc.unit_scale.map(num).unwrap_or_default());
        put(m, "exposure", sc.exposure.map(num).unwrap_or_default());
        put(m, "view", sc.look.clone());
        put(m, "white", sc.white.map(num).unwrap_or_default());
        put_list(m, "view layers", sc.view_layers.clone());
        put(m, "active", yes(sc.active));
        put(m, "compositor", sc.compositor_group.clone().unwrap_or_default());
        for (k, v) in &sc.custom_props {
            put(m, &format!("prop {k}"), props::short(v));
        }
        if let Some(t) = &sc.compositor {
            tree_facts(f.entry(format!("compositor {}", sc.name)).or_default(), t);
        }
        for st in &sc.strips {
            let m = f.entry(format!("strip {}/{}", sc.name, st.name)).or_default();
            put(m, "kind", st.kind.clone());
            put(m, "channel", st.channel.to_string());
            put(m, "frames", format!("{}-{}", num(st.frames[0]), num(st.frames[1])));
            put(m, "source", st.source.clone().unwrap_or_default());
            put(m, "muted", yes(st.muted));
        }
        collection_facts(&mut f, &sc.collection, &sc.name);
    }
    for c in &s.unlinked_collections {
        collection_facts(&mut f, c, "");
    }
    for ob in &s.objects {
        let m = f.entry(format!("object {}", ob.key())).or_default();
        put(m, "type", object_kind_text(ob));
        if ob.location.iter().any(|v| *v != 0.0) {
            put(m, "location", vec3(&ob.location));
        }
        if ob.rotation.iter().any(|v| *v != 0.0) && ob.quaternion.is_none() && ob.axis_angle.is_none() {
            put(m, "rotation", vec3(&ob.rotation));
        }
        if let Some(qt) = &ob.quaternion {
            put(m, "quaternion", vec3(qt));
        }
        if let Some(aa) = &ob.axis_angle {
            put(m, "axis angle", vec3(aa));
        }
        if ob.scale.iter().any(|v| (*v - 1.0).abs() > 1e-9) {
            put(m, "scale", vec3(&ob.scale));
        }
        if let Some(d) = &ob.dimensions {
            put(m, "dimensions", vec3(d));
        }
        put(m, "rotation mode", ob.rotation_mode.clone().unwrap_or_default());
        put(
            m,
            "parent",
            match (&ob.parent, &ob.parent_bone) {
                (Some(p), Some(b)) => format!("{p} bone {b}"),
                (Some(p), None) => p.clone(),
                _ => String::new(),
            },
        );
        put(m, "flags", ob.flags.join(" "));
        put_list(m, "collections", ob.collections.clone());
        put_list(m, "modifiers", ob.modifiers.iter().map(modifier_text).collect());
        put_list(m, "constraints", ob.constraints.iter().map(constraint_text).collect());
        put(
            m,
            "materials",
            ob.materials
                .iter()
                .map(|x| x.clone().unwrap_or_else(|| "(empty slot)".into()))
                .collect::<Vec<_>>()
                .join(", "),
        );
        put(m, "action", ob.action.clone().unwrap_or_default());
        put(m, "drivers", if ob.drivers > 0 { ob.drivers.to_string() } else { String::new() });
        put_list(m, "particles", ob.particle_systems.clone());
        for (k, v) in &ob.custom_props {
            put(m, &format!("prop {k}"), props::short(v));
        }
    }
    for mat in &s.materials {
        let m = f.entry(format!("material {}", mat.name)).or_default();
        put(m, "linked from", mat.linked_from.clone().unwrap_or_default());
        put(m, "fake user", yes(mat.fake_user));
        put(m, "render method", mat.render_method.clone().unwrap_or_default());
        match &mat.nodes {
            Some(t) if !t.nodes.is_empty() => tree_facts(m, t),
            _ => {
                if let Some(c) = mat.viewport_color {
                    put(m, "color", vec3(&c));
                }
            }
        }
    }
    for g in &s.node_groups {
        let m = f.entry(format!("nodegroup {}", g.name)).or_default();
        put(m, "kind", g.tree.kind.clone());
        put(m, "linked from", g.linked_from.clone().unwrap_or_default());
        put(m, "fake user", yes(g.fake_user));
        tree_facts(m, &g.tree);
    }
    for im in &s.images {
        let m = f.entry(format!("image {}", im.name)).or_default();
        put(m, "source", im.source.clone());
        put(m, "filepath", im.filepath.clone());
        put(m, "status", im.status.clone());
        if let Some([w, h]) = im.size {
            put(m, "size", format!("{w}x{h}"));
        }
    }
    for lib in &s.libraries {
        let m = f.entry(format!("library {}", lib.name)).or_default();
        put(m, "filepath", lib.filepath.clone());
        put(m, "status", lib.status.clone());
        put_list(m, "linked", lib.linked.clone());
    }
    for a in &s.actions {
        let m = f.entry(format!("action {}", a.name)).or_default();
        // The keys of each channel say all of this, if there aren't too many.
        if a.said.len() != a.fcurves {
            put_list(m, "channels", a.channels.clone());
            put(m, "keys", a.keys.to_string());
            put(m, "frames", a.frames.map(|[x, y]| format!("{}-{}", num(x), num(y))).unwrap_or_default());
        }
        for (channel, keys) in &a.said {
            put(m, channel, keys.clone());
        }
        put_list(m, "users", a.users.clone());
    }
    for w in &s.worlds {
        let m = f.entry(format!("world {}", w.name)).or_default();
        put(m, "color", w.color.map(|c| vec3(&c)).unwrap_or_default());
        put(m, "strength", w.strength.map(num).unwrap_or_default());
        put(m, "environment", w.environment.clone().unwrap_or_default());
    }
    for t in &s.texts {
        let m = f.entry(format!("text {}", t.name)).or_default();
        put(m, "lines", t.lines.to_string());
        put(m, "external", t.external.clone().unwrap_or_default());
    }
    f
}

#[derive(Debug, Serialize)]
pub struct Change {
    /// `+` added, `-` removed, `~` changed.
    pub op: &'static str,
    pub entity: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<AttrChange>,
}

#[derive(Debug, Serialize)]
pub struct AttrChange {
    pub attr: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<Fact>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<Fact>,
}

pub fn diff(a: &Summary, b: &Summary) -> Vec<Change> {
    let fa = facts(a);
    let fb = facts(b);
    let mut out = Vec::new();
    for (k, va) in &fa {
        match fb.get(k) {
            None => out.push(Change { op: "-", entity: k.clone(), changes: Vec::new() }),
            Some(vb) => {
                let keys: BTreeSet<&String> = va.keys().chain(vb.keys()).collect();
                let changes: Vec<AttrChange> = keys
                    .into_iter()
                    .filter(|attr| va.get(*attr) != vb.get(*attr))
                    .map(|attr| AttrChange {
                        attr: attr.clone(),
                        before: va.get(attr).cloned(),
                        after: vb.get(attr).cloned(),
                    })
                    .collect();
                if !changes.is_empty() {
                    out.push(Change { op: "~", entity: k.clone(), changes });
                }
            }
        }
    }
    for k in fb.keys() {
        if !fa.contains_key(k) {
            out.push(Change { op: "+", entity: k.clone(), changes: Vec::new() });
        }
    }
    out.sort_by(|x, y| x.entity.cmp(&y.entity).then(x.op.cmp(y.op)));
    out
}

fn fact_text(f: &Fact) -> String {
    match f {
        Fact::One(s) => s.clone(),
        Fact::Many(l) => format!("[{}]", l.iter().map(|x| q(x)).collect::<Vec<_>>().join(", ")),
    }
}

fn change_text(ch: &AttrChange) -> String {
    match (&ch.before, &ch.after) {
        (Some(Fact::Many(x)), Some(Fact::Many(y))) => {
            let removed: Vec<String> = x.iter().filter(|i| !y.contains(i)).map(|i| format!("-{}", q(i))).collect();
            let added: Vec<String> = y.iter().filter(|i| !x.contains(i)).map(|i| format!("+{}", q(i))).collect();
            if removed.is_empty() && added.is_empty() {
                format!("{} reordered to {}", ch.attr, fact_text(ch.after.as_ref().unwrap_or(&Fact::Many(Vec::new()))))
            } else {
                format!("{} {}", ch.attr, removed.into_iter().chain(added).collect::<Vec<_>>().join(" "))
            }
        }
        (Some(x), Some(y)) => format!("{} {} -> {}", ch.attr, fact_text(x), fact_text(y)),
        // Node inputs only appear when they differ from the default value.
        (None, Some(y)) if ch.attr.starts_with("input ") => format!("{} default -> {}", ch.attr, fact_text(y)),
        (Some(x), None) if ch.attr.starts_with("input ") => format!("{} {} -> default", ch.attr, fact_text(x)),
        (None, Some(y)) => format!("{} set {}", ch.attr, fact_text(y)),
        (Some(x), None) => format!("{} cleared (was {})", ch.attr, fact_text(x)),
        (None, None) => String::new(),
    }
}

/// What an edit changed, with what is the same for several objects said once.
/// The shapes it made are described by where they are.
pub fn brief(changes: &[Change], b: &Summary, shapes: &[Shape]) -> Vec<String> {
    let list = |v: &[&String]| v.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
    let short = |c: &AttrChange| -> String {
        match (&c.before, &c.after) {
            (Some(Fact::Many(x)), Some(Fact::Many(y))) => {
                let gone: Vec<&String> = x.iter().filter(|i| !y.contains(i)).collect();
                let new: Vec<&String> = y.iter().filter(|i| !x.contains(i)).collect();
                match (gone.len(), new.len()) {
                    (0, 0) => change_text(c),
                    (0, _) => format!("+{}", list(&new)),
                    (_, 0) => format!("-{}", list(&gone)),
                    _ => format!("{} -> {}", list(&gone), list(&new)),
                }
            }
            (None, Some(Fact::Many(y))) => format!("+{}", list(&y.iter().collect::<Vec<_>>())),
            (Some(Fact::Many(x)), None) => format!("-{}", list(&x.iter().collect::<Vec<_>>())),
            (Some(x), Some(y)) if c.attr == "type" => format!("{} -> {}", fact_text(x), fact_text(y)),
            _ => change_text(c),
        }
    };
    // Keys put it where it is at the current frame, whatever the file said.
    let keyed = |c: &Change, a: &AttrChange| -> bool {
        let path = match a.attr.as_str() {
            "location" | "scale" => a.attr.as_str(),
            "rotation" | "quaternion" | "axis angle" => "rotation",
            _ => return false,
        };
        let ob = c.entity.strip_prefix("object ").and_then(|n| b.objects.iter().find(|o| o.key() == n));
        ob.and_then(|o| o.action.as_ref()).is_some_and(|n| {
            b.actions.iter().filter(|x| x.name == *n).flat_map(|x| &x.channels).any(|ch| ch.starts_with(path))
        })
    };
    // How far something moved, as text.
    let moved = |a: &AttrChange| -> Option<String> {
        if a.attr != "location" {
            return None;
        }
        // What is at 0 0 0 has no fact about it.
        let place = |f: &Option<Fact>| -> Option<Vec<f64>> {
            let t = f.as_ref().map_or("0, 0, 0".to_string(), fact_text);
            t.trim_matches(['(', ')']).split(", ").map(|n| n.parse().ok()).collect()
        };
        let (x, y) = (place(&a.before)?, place(&a.after)?);
        let by: Vec<f64> = x.iter().zip(&y).map(|(x, y)| y - x).collect();
        (by.len() == 3).then(|| vec3(&by))
    };
    let mut together: BTreeMap<String, usize> = BTreeMap::new();
    for c in changes.iter().filter(|c| c.op == "~" && c.entity.starts_with("object ")) {
        for a in c.changes.iter().filter(|a| !keyed(c, a)) {
            *together.entry(moved(a).unwrap_or_default()).or_default() += 1;
        }
    }
    let short = |a: &AttrChange| match moved(a) {
        Some(by) if together.get(&by).is_some_and(|n| *n > 2) => format!("moved by {by}"),
        _ => short(a),
    };
    let mut out: Vec<(&str, String, Vec<String>)> = Vec::new();
    let mut add = |op: &'static str, text: String, name: String| match out.iter_mut().find(|l| l.0 == op && l.1 == text)
    {
        Some(l) => l.2.push(name),
        None => out.push((op, text, vec![name])),
    };
    for s in shapes {
        let mats = if s.materials.is_empty() { String::new() } else { format!(" | {}", s.materials.join(", ")) };
        let new = s.names.iter().all(|n| changes.iter().any(|c| c.op == "+" && c.entity == format!("object {n}")));
        for n in &s.names {
            add(if new { "+" } else { "=" }, format!("{}{mats}", s.text), n.clone());
        }
    }
    for c in changes {
        let name = c.entity.strip_prefix("object ");
        match (c.op, name) {
            // Where the objects are is said with the objects.
            ("~", None) if c.entity.starts_with("collection ") || c.entity == "file" => {}
            // Blender's own, which come and go.
            (_, None) if ["image Render Result", "image Viewer Node"].contains(&c.entity.as_str()) => {}
            ("+", Some(n)) if shapes.iter().any(|s| s.names.iter().any(|m| m == n)) => {}
            ("+", Some(n)) => {
                let ob = b.objects.iter().find(|o| o.key() == n).map(object_line).unwrap_or_default();
                add("+", ob.split_once(": ").map_or(String::new(), |l| l.1.to_string()), n.to_string());
            }
            ("-", Some(n)) => add("-", String::new(), n.to_string()),
            ("~", _) => {
                // Its shape line says where it is and what it is made of.
                const SAID: &[&str] = &["type", "dimensions", "location", "rotation", "scale", "materials"];
                let shown = name.is_some_and(|n| shapes.iter().any(|s| s.names.iter().any(|m| m == n)));
                // On Windows, Blender turns the slashes of paths around when it opens a file.
                let slashes = |f: &Option<Fact>| f.as_ref().map(|f| fact_text(f).replace('\\', "/"));
                let told = |a: &&AttrChange| {
                    (!shown || !SAID.contains(&a.attr.as_str()))
                        && !keyed(c, a)
                        && slashes(&a.before) != slashes(&a.after)
                };
                let text: Vec<String> = c.changes.iter().filter(told).map(&short).collect();
                if !text.is_empty() {
                    add("~", text.join("; "), name.unwrap_or(&c.entity).to_string());
                }
            }
            (op, _) => add(if op == "+" { "+" } else { "-" }, String::new(), c.entity.clone()),
        }
    }
    let sign = |op: &str| if op == "~" || op == "=" { String::new() } else { format!("{op} ") };
    out.into_iter()
        .map(|(op, text, names)| {
            let names = name_range(&names);
            if text.is_empty() {
                format!("{}{names}", sign(op))
            } else {
                format!("{}{names}: {text}", sign(op))
            }
        })
        .collect()
}

pub fn render(changes: &[Change], a: &Summary, b: &Summary) -> String {
    let mut o = String::new();
    if changes.is_empty() {
        o.push_str("no differences\n");
        return o;
    }
    let describe = |s: &Summary, name: &str| {
        s.objects.iter().find(|x| x.key() == name).map(|ob| {
            let l = object_line(ob);
            l.split_once(": ").map(|(_, r)| r.to_string()).unwrap_or(l)
        })
    };
    for c in changes {
        match c.op {
            "+" | "-" => {
                let src = if c.op == "+" { b } else { a };
                match c.entity.strip_prefix("object ").and_then(|n| describe(src, n)) {
                    Some(d) => o.push_str(&format!("{} {}: {}\n", c.op, c.entity, d)),
                    None => o.push_str(&format!("{} {}\n", c.op, c.entity)),
                }
            }
            _ => {
                let parts: Vec<String> = c.changes.iter().map(change_text).collect();
                o.push_str(&format!("~ {}: {}\n", c.entity, parts.join("; ")));
            }
        }
    }
    let count = |op: &str| changes.iter().filter(|x| x.op == op).count();
    o.push_str(&format!("{} added, {} removed, {} changed\n", count("+"), count("-"), count("~")));
    o
}
