//! Compact text rendering of a `Summary`, tuned to be cheap for LLMs to read:
//! defaults are omitted, runs of similar objects are collapsed, one line per thing.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use crate::fmt::{bytes_human, num, q, vec3};
use crate::ids::{code_for_plural, type_count, type_order};
use crate::model::*;
use crate::nodes;
use crate::props;

pub struct TextOpts {
    /// No limits and no collapsing; full node listings.
    pub full: bool,
    /// Max objects listed per collection before summarizing the rest.
    pub max_objects: usize,
}

impl Default for TextOpts {
    fn default() -> Self {
        TextOpts { full: false, max_objects: 100 }
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn qlist(v: &[String], sep: &str) -> String {
    v.iter().map(|s| q(s)).collect::<Vec<_>>().join(sep)
}

/// Like `qlist` with `, `, but at most `max` items and a `+N more` tail.
fn qlist_cap(v: &[String], max: usize) -> String {
    if max < usize::MAX && crate::fmt::numbered(v) {
        return format!("{} ({})", crate::fmt::first_to_last(&v.iter().collect::<Vec<_>>()), v.len());
    }
    let mut s = v.iter().take(max).map(|s| q(s)).collect::<Vec<_>>().join(", ");
    if v.len() > max {
        let _ = write!(s, ", +{} more", v.len() - max);
    }
    s
}

/// Longest lists printed in full in a summary line (`--full` lifts the cap).
const LIST_MAX: usize = 10;
const USERS_MAX: usize = 6;

/// `5 objects, 3 meshes, ...` in a stable, meaningful order.
pub fn counts_line(f: &FileInfo) -> String {
    let mut parts = Vec::new();
    let mut seen = HashSet::new();
    for code in type_order() {
        let plural = crate::ids::type_plural(code);
        if let Some(n) = f.datablocks.get(&plural) {
            parts.push(type_count(code, *n));
            seen.insert(plural);
        }
    }
    for (k, n) in &f.datablocks {
        if !seen.contains(k) && code_for_plural(k).is_none() {
            parts.push(format!("{n} {k}"));
        }
    }
    parts.join(", ")
}

pub fn header_line(f: &FileInfo) -> String {
    let mut head = format!("{}: Blender {}, {}", f.name, f.blender, bytes_human(f.size));
    match f.compression {
        crate::file::Compression::Zstd => head.push_str(" zstd"),
        crate::file::Compression::Gzip => head.push_str(" gzip"),
        crate::file::Compression::None => {}
    }
    if f.big_endian || f.pointer_size != 8 {
        let _ = write!(head, ", {}-bit{}", f.pointer_size * 8, if f.big_endian { " big-endian" } else { "" });
    }
    head
}

pub fn render(s: &Summary, opts: &TextOpts) -> String {
    let mut o = String::new();
    o.push_str(&header_line(&s.file));
    o.push('\n');
    let counts = counts_line(&s.file);
    if !counts.is_empty() {
        let _ = writeln!(o, "contains: {counts}");
    }
    for w in &s.warnings {
        let _ = writeln!(o, "warning: {w}");
    }

    let objects: HashMap<String, &ObjectInfo> = s.objects.iter().map(|ob| (ob.key(), ob)).collect();
    let mut printed: HashSet<String> = HashSet::new();

    for sc in &s.scenes {
        o.push('\n');
        o.push_str(&scene_line(sc));
        o.push('\n');
        if sc.view_layers.len() > 1 {
            let _ = writeln!(o, "  view layers: {}", qlist(&sc.view_layers, ", "));
        }
        if !sc.custom_props.is_empty() {
            let _ = writeln!(o, "  props: {}", props_line(&sc.custom_props));
        }
        collection(&mut o, &sc.collection, 1, &objects, &mut printed, opts);
        if !sc.strips.is_empty() {
            let _ = writeln!(o, "  sequencer:");
            for st in &sc.strips {
                let mut l = format!("    {}: {} ch{} {}", q(&st.name), st.kind, st.channel, frame_range(st.frames));
                if let Some(src) = &st.source {
                    let _ = write!(l, " {src}");
                }
                if st.muted {
                    l.push_str(" (muted)");
                }
                o.push_str(&l);
                o.push('\n');
            }
        }
        if let Some(g) = &sc.compositor_group {
            let _ = writeln!(o, "  compositor: node group {}", q(g));
        } else if let Some(t) = &sc.compositor {
            let _ = writeln!(o, "  compositor: {}", nodes::type_census(t, 12));
        }
    }

    if !s.unlinked_collections.is_empty() {
        let _ = writeln!(o, "\ncollections not in any scene:");
        for c in &s.unlinked_collections {
            collection(&mut o, c, 1, &objects, &mut printed, opts);
        }
    }

    // Linked objects outside every local collection are dependencies (e.g. what
    // an override refers to); the libraries section lists them.
    let loose: Vec<&ObjectInfo> =
        s.objects.iter().filter(|ob| ob.linked_from.is_none() && !printed.contains(&ob.key())).collect();
    if !loose.is_empty() {
        let _ = writeln!(o, "\nobjects in no collection ({}):", loose.len());
        for ob in loose {
            let _ = writeln!(o, "  {}", object_line(ob));
        }
    }

    if !s.materials.is_empty() {
        let _ = writeln!(o, "\nmaterials ({}):", s.materials.len());
        for m in &s.materials {
            let _ = writeln!(o, "  {}", material_line(m, opts));
        }
    }
    if !s.node_groups.is_empty() {
        let _ = writeln!(o, "\nnode groups ({}):", s.node_groups.len());
        for g in &s.node_groups {
            let _ = writeln!(o, "  {}", group_line(g, opts));
        }
    }
    if !s.worlds.is_empty() {
        let _ = writeln!(o, "\nworlds:");
        for w in &s.worlds {
            let mut l = format!("  {}:", q(&w.name));
            if let Some(c) = w.color {
                let _ = write!(l, " color {}", vec3(&c));
            }
            if let Some(st) = w.strength {
                let _ = write!(l, " strength {}", num(st));
            }
            if let Some(env) = &w.environment {
                let _ = write!(l, " environment image {}", q(env));
            }
            if opts.full {
                if let Some(t) = &w.nodes {
                    let _ = write!(l, " | {}", nodes::shader_digest(t));
                }
            }
            o.push_str(&l);
            o.push('\n');
        }
    }
    // Blender itself keeps two images for its windows.
    let images: Vec<_> = s.images.iter().filter(|im| im.status != "viewer").collect();
    if !images.is_empty() {
        let _ = writeln!(o, "\nimages ({}):", images.len());
        for im in images {
            let mut l = format!("  {}: {}", q(&im.name), im.source);
            if let Some([w, h]) = im.size {
                let _ = write!(l, " {w}x{h}");
            }
            if !im.filepath.is_empty() {
                let _ = write!(l, " {}", im.filepath);
            }
            match im.status.as_str() {
                "missing" => l.push_str(" MISSING"),
                "packed" => l.push_str(" (packed)"),
                _ => {}
            }
            if !im.used_by.is_empty() {
                let cap = if opts.full { usize::MAX } else { USERS_MAX };
                let _ = write!(l, " <- {}", qlist_cap(&im.used_by, cap));
            } else if im.users == 0 {
                l.push_str(" (unused)");
            }
            o.push_str(&l);
            o.push('\n');
        }
    }
    if !s.libraries.is_empty() {
        let _ = writeln!(o, "\nlibraries:");
        for lib in &s.libraries {
            let mut l = format!("  {}: {}", q(&lib.name), lib.filepath);
            if lib.status == "missing" {
                l.push_str(" MISSING");
            }
            if !lib.linked.is_empty() {
                let _ = write!(l, " -> {}", qlist(&lib.linked, ", "));
            }
            o.push_str(&l);
            o.push('\n');
        }
    }
    if !s.actions.is_empty() {
        let _ = writeln!(o, "\nactions ({}):", s.actions.len());
        for a in &s.actions {
            let mut l = format!("  {}: ", q(&a.name));
            if a.channels.is_empty() {
                l.push_str("empty");
            } else {
                l.push_str(&a.channels.join(", "));
                let _ = write!(l, "; {} on {}", plural(a.keys, "key", "keys"), plural(a.fcurves, "curve", "curves"));
            }
            if let Some([a0, a1]) = a.frames {
                let _ = write!(l, ", frames {}-{}", num(a0), num(a1));
            }
            if !a.users.is_empty() {
                let _ = write!(l, " <- {}", qlist(&a.users, ", "));
            }
            o.push_str(&l);
            o.push('\n');
        }
    }
    if !s.texts.is_empty() {
        let t: Vec<String> = s
            .texts
            .iter()
            .map(|t| {
                let mut x = format!("{} ({})", q(&t.name), plural(t.lines, "line", "lines"));
                if let Some(e) = &t.external {
                    let _ = write!(x, " file {e}");
                }
                x
            })
            .collect();
        let _ = writeln!(o, "\ntexts: {}", t.join(", "));
    }

    let missing: Vec<&ExternalFile> = s.external_files.iter().filter(|e| e.status == "missing").collect();
    if !missing.is_empty() {
        let _ = writeln!(o, "\nMISSING FILES ({}):", missing.len());
        for m in missing {
            let _ = writeln!(o, "  {} {}: {}", m.kind, q(&m.owner), m.path);
        }
    }
    o
}

fn frame_range(f: [f64; 2]) -> String {
    if f[1] <= f[0] {
        format!("frame {}", num(f[0]))
    } else {
        format!("frames {}-{}", num(f[0]), num(f[1]))
    }
}

fn scene_line(sc: &SceneInfo) -> String {
    let mut l = format!("scene {}", q(&sc.name));
    if sc.active {
        l.push_str(" (active)");
    }
    let _ = write!(l, ": frames {}-{} @{}fps", sc.frames[0], sc.frames[1], num(sc.fps));
    if let Some(cf) = sc.current_frame {
        let _ = write!(l, " (current {cf})");
    }
    let _ = write!(l, ", {}x{}", sc.resolution[0], sc.resolution[1]);
    if let Some(p) = sc.resolution_percent {
        let _ = write!(l, " at {p}%");
    }
    let _ = write!(l, ", {}", sc.engine);
    if let Some(n) = sc.samples {
        let _ = write!(l, " {n} samples");
    }
    match &sc.camera {
        Some(c) => {
            let _ = write!(l, ", camera {}", q(c));
        }
        None => l.push_str(", no camera"),
    }
    if let Some(w) = &sc.world {
        let _ = write!(l, ", world {}", q(w));
    }
    if let Some(bg) = &sc.background_set {
        let _ = write!(l, ", background scene {}", q(bg));
    }
    if let Some(u) = &sc.units {
        let _ = write!(l, ", units {u}");
    }
    if let Some(s) = sc.unit_scale {
        let _ = write!(l, ", unit scale {}", num(s));
    }
    if let Some(e) = sc.exposure {
        let _ = write!(l, ", exposure {}", num(e));
    }
    if let Some(v) = &sc.view {
        let _ = write!(l, ", view {v}");
    }
    if let Some(k) = sc.white {
        let _ = write!(l, ", white {}", num(k));
    }
    l
}

/// At most this many properties, each value cut to `PROPS_VALUE_CHARS`; `show` has the rest.
const PROPS_MAX: usize = 8;
const PROPS_VALUE_CHARS: usize = 80;

fn props_line(m: &serde_json::Map<String, serde_json::Value>) -> String {
    let mut parts: Vec<String> = m
        .iter()
        .take(PROPS_MAX)
        .map(|(k, v)| {
            let mut v = props::short(v);
            if v.chars().count() > PROPS_VALUE_CHARS {
                v = v.chars().take(PROPS_VALUE_CHARS - 1).collect::<String>() + "…";
            }
            format!("{}={}", q(k), v)
        })
        .collect();
    if m.len() > PROPS_MAX {
        parts.push(format!("+{} more", m.len() - PROPS_MAX));
    }
    parts.join(", ")
}

/// Objects that differ only in their materials share a line from this many on.
const MIXED_MIN: usize = 6;

struct Line<'a> {
    text: String,
    /// None if it can't share a line.
    ob: Option<&'a ObjectInfo>,
}

impl<'a> Line<'a> {
    fn of(ob: &'a ObjectInfo) -> Line<'a> {
        Line { text: object_line(ob), ob: Some(ob) }
    }
}

fn collection(
    o: &mut String,
    c: &CollectionNode,
    depth: usize,
    objects: &HashMap<String, &ObjectInfo>,
    printed: &mut HashSet<String>,
    opts: &TextOpts,
) {
    let pad = "  ".repeat(depth);
    let mut head = format!("{pad}{}/", q(&c.name));
    if let Some(lib) = &c.linked_from {
        let _ = write!(head, " linked from {}", q(lib));
    }
    if !c.flags.is_empty() {
        let _ = write!(head, " [{}]", c.flags.join(" "));
    }
    if c.objects.is_empty() && c.children.is_empty() && c.linked_from.is_none() {
        head.push_str(" (empty)");
    }
    o.push_str(&head);
    o.push('\n');

    let inner = "  ".repeat(depth + 1);
    let mut lines: Vec<Line> = Vec::new();
    for name in &c.objects {
        let again = !printed.insert(name.clone());
        lines.push(match objects.get(name) {
            Some(ob) if !again => Line::of(ob),
            _ => Line { text: if again { format!("{} (also above)", q(name)) } else { q(name) }, ob: None },
        });
    }
    let mut groups = if opts.full { HashMap::new() } else { alike(&lines) };
    let hidden: HashSet<usize> = groups.values().flat_map(|g| g[1..].iter().copied()).collect();
    let limit = if opts.full { usize::MAX } else { opts.max_objects };
    let (mut shown, mut left) = (0, 0);
    for i in (0..lines.len()).filter(|i| !hidden.contains(i)) {
        let group = groups.remove(&i);
        if shown >= limit {
            left += group.map_or(1, |g| g.len());
            continue;
        }
        shown += 1;
        let text = match group {
            Some(g) => group_text(&g.iter().filter_map(|i| lines[*i].ob).collect::<Vec<_>>()),
            None => std::mem::take(&mut lines[i].text),
        };
        let _ = writeln!(o, "{inner}{text}");
    }
    if left > 0 {
        let _ = writeln!(o, "{inner}... {left} more objects (use --full)");
    }
    for child in &c.children {
        collection(o, child, depth + 1, objects, printed, opts);
    }
}

/// The objects that are worth one line together, by the first of them: three or more that differ only in the number
/// at the end of their name and in where they are.
fn alike(lines: &[Line]) -> HashMap<usize, Vec<usize>> {
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, ob) in lines.iter().enumerate().filter_map(|(i, l)| Some((i, l.ob?))) {
        // The children of copies have copies as parents: `Foot.005` under `Stool.001`.
        let family = parent_text(ob).map(|p| without_number(&p).to_string()).unwrap_or_default();
        groups.entry([without_number(&ob.name), &family, &signature(ob, false)].join("\n")).or_default().push(i);
    }
    let mut out = HashMap::new();
    for g in groups.into_values().filter(|g| g.len() > 2) {
        // With different materials, only many are worth one line.
        let mut kinds: HashMap<String, Vec<usize>> = HashMap::new();
        for i in &g {
            kinds.entry(lines[*i].ob.map(|ob| signature(ob, true)).unwrap_or_default()).or_default().push(*i);
        }
        if g.len() >= MIXED_MIN || kinds.len() == 1 {
            out.insert(g[0], g);
        } else {
            out.extend(kinds.into_values().filter(|k| k.len() > 2).map(|k| (k[0], k)));
        }
    }
    out
}

/// `Leg_1 .. Leg_4 (4 objects): mesh 8v 6f 12tris, size 0.1x0.1x0.7, at x -0.9..0.9, y -0.4..0.4, z -0.4 | parent Table`.
fn group_text(obs: &[&ObjectInfo]) -> String {
    let (a, b) = (obs[0], obs[obs.len() - 1]);
    let parent = match (parent_text(a), parent_text(b)) {
        (Some(x), Some(y)) if x != y => format!(" | parent {x} .. {y}"),
        (Some(x), _) => format!(" | parent {x}"),
        _ => String::new(),
    };
    let mut mats: Vec<String> = Vec::new();
    for m in obs.iter().flat_map(|ob| tail_parts(ob)).filter(|p| p.starts_with("mats ")) {
        if !mats.contains(&m) {
            mats.push(m);
        }
    }
    let sig = signature(a, true);
    let (mut what, mut rest) =
        sig.split_once(" | ").map_or((sig.clone(), String::new()), |(w, r)| (w.to_string(), format!(" | {r}")));
    if let [one, others @ ..] = mats.as_slice() {
        // `mats Red / Blue / Green`
        let mut all = one.clone();
        for m in others.iter().take(7) {
            let _ = write!(all, " / {}", m.trim_start_matches("mats "));
        }
        if others.len() > 7 {
            let _ = write!(all, " / +{} more", others.len() - 7);
        }
        rest = rest.replace(one.as_str(), &all);
    }
    // What all have in common, and how far they reach.
    let same = |part: &str| {
        let of = |ob: &ObjectInfo| transform_parts(ob).into_iter().find(|p| p.starts_with(part));
        let first = of(a);
        obs.iter().all(|ob| of(ob) == first).then_some(first)
    };
    for part in ["size ", "scale "].map(same).into_iter().flatten().flatten() {
        let _ = write!(what, ", {part}");
    }
    let reach = [0, 1, 2].map(|i| {
        let all = || obs.iter().map(|ob| ob.location[i]);
        let (lo, hi) = (num(all().fold(f64::INFINITY, f64::min)), num(all().fold(f64::NEG_INFINITY, f64::max)));
        let axis = ["x", "y", "z"][i];
        if lo == hi {
            format!("{axis} {lo}")
        } else {
            format!("{axis} {lo}..{hi}")
        }
    });
    let _ = write!(what, ", at {}", reach.join(", "));
    match ["rot", "quat"].map(same) {
        [Some(r), Some(q)] => r.or(q).iter().for_each(|p| _ = write!(what, ", {p}")),
        _ => what.push_str(", turned differently"),
    }
    format!("{} .. {} ({} objects): {what}{parent}{rest}", q(&a.name), q(&b.name), obs.len())
}

/// `Rock.017`, `Rock_17`, `Tile_2_3` -> `Rock`, `Rock`, `Tile`.
fn without_number(n: &str) -> &str {
    let s = n.trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | '_' | '-' | ' '));
    if s.is_empty() {
        n
    } else {
        s
    }
}

/// `Rock.017` -> `Rock`.
fn base_name(n: &str) -> &str {
    match n.rsplit_once('.') {
        Some((base, suffix)) if !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit()) => base,
        _ => n,
    }
}

/// `Arm`, `Rig bone Hand`.
fn parent_text(ob: &ObjectInfo) -> Option<String> {
    let p = q(ob.parent.as_ref()?);
    Some(match &ob.parent_bone {
        Some(b) => format!("{p} bone {}", q(b)),
        None => p,
    })
}

/// Everything about an object except its name, data name, parent and transform.
fn signature(ob: &ObjectInfo, materials: bool) -> String {
    let mut parts = vec![kind_and_data(ob, false)];
    parts.extend(tail_parts(ob));
    parts.retain(|p| !p.is_empty() && (materials || !p.starts_with("mats ")));
    parts.join(" | ")
}

fn kind_and_data(ob: &ObjectInfo, with_data_name: bool) -> String {
    if ob.kind == "linked" {
        return match &ob.linked_from {
            Some(l) => format!("linked from {}", q(l)),
            None => "linked".into(),
        };
    }
    let mut s = ob.kind.clone();
    if let Some(d) = &ob.data {
        if let Some((name, lib)) = d.strip_suffix(']').and_then(|k| k.rsplit_once(" [")) {
            let _ = write!(s, " {} from {}", q(name), q(lib));
        } else if with_data_name && base_name(d) != base_name(&ob.name) {
            let _ = write!(s, " {}", q(d));
        }
    }
    if let Some(d) = &ob.detail {
        let det = detail_text(d);
        if !det.is_empty() {
            let _ = write!(s, " {det}");
        }
    }
    if let Some(inst) = &ob.instance_of {
        let _ = write!(s, " instancing {}", q(inst));
    }
    if let Some(l) = &ob.linked_from {
        let _ = write!(s, " linked from {}", q(l));
    }
    if let Some(o) = &ob.override_of {
        let _ = write!(s, " (override of {o})");
    }
    s
}

fn detail_text(d: &DataDetail) -> String {
    match d {
        DataDetail::Mesh(m) => {
            let mut s = format!("{}v {}f", m.verts, m.faces);
            if let Some(t) = m.tris {
                if t != m.faces {
                    let _ = write!(s, " {t}tris");
                }
            }
            if m.ngons > 0 {
                let _ = write!(s, " {}ngons", m.ngons);
            }
            if m.uv_maps.is_empty() && m.faces > 0 {
                s.push_str(" no-UVs");
            } else if m.uv_maps.len() > 1 || m.uv_maps.first().is_some_and(|u| u != "UVMap") {
                let _ = write!(s, " uv {}", qlist(&m.uv_maps, "+"));
            }
            if !m.color_attributes.is_empty() {
                let _ = write!(s, " colors {}", qlist(&m.color_attributes, "+"));
            }
            if !m.attributes.is_empty() {
                let _ = write!(s, " attrs [{}]", m.attributes.join(", "));
            }
            if !m.shape_keys.is_empty() {
                let _ = write!(s, " shapekeys {}", qlist(&m.shape_keys, "+"));
            }
            if !m.vertex_groups.is_empty() {
                if m.vertex_groups.len() <= 6 {
                    let _ = write!(s, " vgroups {}", qlist(&m.vertex_groups, "+"));
                } else {
                    let _ = write!(s, " {} vgroups", m.vertex_groups.len());
                }
            }
            s
        }
        DataDetail::Light { light, power, color, spot_size, size, size_y, spread } => {
            let mut s = light.clone();
            if light == "sun" {
                let _ = write!(s, " strength {}", num(*power));
            } else {
                let _ = write!(s, " {}W", num(*power));
            }
            if color.iter().any(|c| (*c - 1.0).abs() > 1e-6) {
                let _ = write!(s, " color {}", vec3(color));
            }
            if let Some(a) = spot_size {
                let _ = write!(s, " cone {}deg", num(*a));
            }
            // How soft its shadows are, if not as Blender makes it.
            let usual = if light == "sun" { 0.526 } else { 0.1 };
            if let Some(sz) = size.filter(|s| light != "area" && (s - usual).abs() > 2e-3) {
                let _ = write!(s, " size {}", num(sz));
            }
            if light == "area" {
                if let Some(sz) = size {
                    let _ = write!(s, " size {}", num(*sz));
                }
                if let Some(sz) = size_y {
                    let _ = write!(s, "x{}", num(*sz));
                }
                if let Some(a) = spread {
                    let _ = write!(s, " spread {}deg", num(*a));
                }
            }
            s
        }
        DataDetail::Camera { projection, lens, ortho_scale, clip, shift, focus } => {
            let mut s = match (lens, ortho_scale) {
                (Some(l), _) => format!("{}mm", num(*l)),
                (_, Some(o)) => format!("ortho scale {}", num(*o)),
                _ => projection.clone(),
            };
            if (clip[0] - 0.1).abs() > 1e-6 || (clip[1] - 100.0).abs() > 1e-6 && (clip[1] - 1000.0).abs() > 1e-6 {
                let _ = write!(s, " clip {}-{}", num(clip[0]), num(clip[1]));
            }
            if let Some([x, y]) = shift {
                let _ = write!(s, " shift {} {}", num(*x), num(*y));
            }
            if let Some(f) = focus {
                let on = f.object.as_ref().map_or_else(|| format!("{}m", num(f.distance.unwrap_or(0.0))), |o| q(o));
                let _ = write!(s, " dof {on} {}", num(f.fstop));
                if let Some(b) = f.blades {
                    let _ = write!(s, " blades {b}");
                }
            }
            s
        }
        DataDetail::Curve { splines, body, size, font, extrude, bevel_depth } => {
            let mut s = String::new();
            if let Some(b) = body {
                let shown: String = b.chars().take(60).collect();
                let _ = write!(s, "{shown:?}");
                if b.chars().count() > 60 {
                    s.push_str("...");
                }
                if let Some(fnt) = font {
                    if !fnt.starts_with("Bfont") {
                        let _ = write!(s, " font {}", q(fnt));
                    }
                }
            } else {
                s = plural(*splines, "spline", "splines");
            }
            if let Some(v) = size {
                let _ = write!(s, " size {}", num(*v));
            }
            if let Some(e) = extrude {
                let _ = write!(s, " extrude {}", num(*e));
            }
            if let Some(b) = bevel_depth {
                let _ = write!(s, " bevel {}", num(*b));
            }
            s
        }
        DataDetail::Armature { bones, .. } => plural(*bones, "bone", "bones"),
        DataDetail::Hair { curves, points, attributes } => {
            let mut s = format!("{curves} curves {points} points");
            if !attributes.is_empty() {
                let _ = write!(s, " attrs [{}]", attributes.join(", "));
            }
            s
        }
        DataDetail::PointCloud { points, attributes } => {
            let mut s = format!("{points} points");
            if !attributes.is_empty() {
                let _ = write!(s, " attrs [{}]", attributes.join(", "));
            }
            s
        }
        DataDetail::GreasePencil { layers } => format!("layers {}", qlist(layers, "+")),
        DataDetail::Volume { file } => file.clone(),
        DataDetail::Empty { display, size } => {
            let mut s = String::new();
            if display != "plain axes" {
                s.push_str(display);
            }
            if (size - 1.0).abs() > 1e-6 {
                let _ = write!(s, "{}size {}", if s.is_empty() { "" } else { " " }, num(*size));
            }
            s
        }
        DataDetail::Lattice { points } => format!("{}x{}x{} points", points[0], points[1], points[2]),
        DataDetail::Speaker { sound } => sound.as_ref().map(|s| format!("sound {}", q(s))).unwrap_or_default(),
        DataDetail::Metaball { elements } => plural(*elements, "element", "elements"),
    }
}

fn transform_parts(ob: &ObjectInfo) -> Vec<String> {
    let mut parts = Vec::new();
    if ob.kind == "linked" {
        return parts;
    }
    if let Some(dims) = ob.dimensions {
        parts.push(format!("size {}", dims.iter().map(|&d| num(d)).collect::<Vec<_>>().join("x")));
    }
    if ob.location.iter().any(|v| *v != 0.0) {
        parts.push(format!("at {}", vec3(&ob.location)));
    }
    match (&ob.quaternion, &ob.axis_angle) {
        (Some(qt), _) => {
            if (qt[0] - 1.0).abs() > 1e-6 || qt[1..].iter().any(|v| *v != 0.0) {
                parts.push(format!("quat {}", vec3(qt)));
            }
        }
        (_, Some(aa)) => {
            if aa[0] != 0.0 {
                parts.push(format!("rot {}deg around {}", num(aa[0]), vec3(&aa[1..])));
            }
        }
        _ => {
            if ob.rotation.iter().any(|v| *v != 0.0) {
                let mode = ob.rotation_mode.as_deref().map(|m| format!(" {m}")).unwrap_or_default();
                parts.push(format!("rot{mode} {}deg", vec3(&ob.rotation)));
            }
        }
    }
    let s = ob.scale;
    if s.iter().any(|v| (*v - 1.0).abs() > 1e-6) {
        if (s[0] - s[1]).abs() < 1e-9 && (s[1] - s[2]).abs() < 1e-9 {
            parts.push(format!("scale {}", num(s[0])));
        } else {
            parts.push(format!("scale {}", vec3(&s)));
        }
    }
    parts
}

fn tail_parts(ob: &ObjectInfo) -> Vec<String> {
    let mut parts = Vec::new();
    if !ob.flags.is_empty() {
        parts.push(ob.flags.join(" "));
    }
    if !ob.modifiers.is_empty() {
        let mods: Vec<String> = ob.modifiers.iter().map(modifier_text).collect();
        parts.push(format!("mods {}", mods.join(", ")));
    }
    if !ob.constraints.is_empty() {
        let cons: Vec<String> = ob.constraints.iter().map(constraint_text).collect();
        parts.push(format!("constraints {}", cons.join(", ")));
    }
    if !ob.materials.is_empty() {
        let m: Vec<String> =
            ob.materials.iter().map(|m| m.as_deref().map(q).unwrap_or_else(|| "(empty slot)".into())).collect();
        parts.push(format!("mats {}", m.join(", ")));
    }
    if let Some(a) = &ob.action {
        parts.push(format!("action {}", q(a)));
    }
    if ob.drivers > 0 {
        parts.push(plural(ob.drivers, "driver", "drivers"));
    }
    if !ob.particle_systems.is_empty() {
        parts.push(format!("particles {}", qlist(&ob.particle_systems, ", ")));
    }
    if !ob.custom_props.is_empty() {
        parts.push(format!("props {}", props_line(&ob.custom_props)));
    }
    parts
}

fn squash(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase()
}

pub fn modifier_text(m: &ModifierInfo) -> String {
    let mut s = q(&m.name);
    let mut inner: Vec<String> = Vec::new();
    if !squash(base_name(&m.name)).starts_with(&squash(&m.kind)) {
        inner.push(m.kind.clone());
    }
    inner.extend(m.settings.iter().cloned());
    for u in &m.uses {
        inner.push(format!("-> {u}"));
    }
    match (m.viewport, m.render) {
        (false, false) => inner.push("disabled".into()),
        (false, true) => inner.push("render only".into()),
        (true, false) => inner.push("viewport only".into()),
        _ => {}
    }
    if !inner.is_empty() {
        let _ = write!(s, "({})", inner.join(", "));
    }
    s
}

pub fn constraint_text(c: &ConstraintInfo) -> String {
    let mut s = q(&c.name);
    let mut inner: Vec<String> = Vec::new();
    if !squash(base_name(&c.name)).starts_with(&squash(&c.kind)) {
        inner.push(c.kind.clone());
    }
    for t in &c.targets {
        inner.push(format!("-> {t}"));
    }
    if c.missing_target {
        inner.push("NO TARGET".into());
    }
    if c.muted {
        inner.push("muted".into());
    }
    if !inner.is_empty() {
        let _ = write!(s, "({})", inner.join(", "));
    }
    s
}

pub fn object_line(ob: &ObjectInfo) -> String {
    let mut head = kind_and_data(ob, true);
    for t in transform_parts(ob) {
        head.push_str(", ");
        head.push_str(&t);
    }
    let mut parts = vec![head];
    parts.extend(parent_text(ob).map(|p| format!("parent {p}")));
    parts.extend(tail_parts(ob));
    format!("{}: {}", q(&ob.name), parts.join(" | "))
}

/// The lines of some objects and materials, each in full.
pub fn lines(objects: &[&ObjectInfo], materials: &[&MaterialInfo], opts: &TextOpts) -> String {
    let limit = if opts.full { usize::MAX } else { opts.max_objects };
    let mut o: Vec<String> = objects.iter().take(limit).map(|ob| object_line(ob)).collect();
    if objects.len() > limit {
        o.push(format!("... {} more objects (use --full)", objects.len() - limit));
    }
    o.extend(materials.iter().map(|m| format!("material {}", material_line(m, opts))));
    o.join("\n")
}

fn material_line(m: &MaterialInfo, opts: &TextOpts) -> String {
    let mut l = format!("{}:", q(&m.name));
    if let Some(lib) = &m.linked_from {
        let _ = write!(l, " linked from {}", q(lib));
    }
    if m.fake_user {
        l.push_str(" (fake user)");
    }
    match &m.nodes {
        Some(t) if !t.nodes.is_empty() => {
            let _ = write!(l, " {}", nodes::shader_digest(t));
        }
        _ => {
            if let Some(c) = m.viewport_color {
                let _ = write!(l, " no nodes, color {}", vec3(&c[..3]));
            }
        }
    }
    if let Some(rm) = &m.render_method {
        let _ = write!(l, "; {rm}");
    }
    if !m.used_by.is_empty() {
        let cap = if opts.full { usize::MAX } else { USERS_MAX };
        let _ = write!(l, " <- {}", qlist_cap(&m.used_by, cap));
    } else if m.users == 0 && !m.fake_user && m.linked_from.is_none() {
        l.push_str(" (unused)");
    }
    if opts.full {
        if let Some(t) = &m.nodes {
            l.push('\n');
            l.push_str(nodes::tree_text(t, "    ").trim_end());
        }
    }
    l
}

fn group_line(g: &NodeGroupInfo, opts: &TextOpts) -> String {
    let mut l = format!("{} ({}", q(&g.name), g.tree.kind);
    if let Some(lib) = &g.linked_from {
        let _ = write!(l, ", linked from {}", q(lib));
    }
    if g.fake_user {
        l.push_str(", fake user");
    }
    l.push_str("):");
    let (list_cap, users_cap) = if opts.full { (usize::MAX, usize::MAX) } else { (LIST_MAX, USERS_MAX) };
    let decl = |v: &[nodes::SocketDecl]| nodes::decl_list(v, list_cap, nodes::decl_name);
    if !g.tree.inputs.is_empty() {
        let _ = write!(l, " in [{}]", decl(&g.tree.inputs));
    }
    if !g.tree.outputs.is_empty() {
        let _ = write!(l, " out [{}]", decl(&g.tree.outputs));
    }
    let census = nodes::type_census(&g.tree, if opts.full { usize::MAX } else { 12 });
    if !census.is_empty() {
        let _ = write!(l, "; nodes {census}");
    }
    if !g.used_by.is_empty() {
        let _ = write!(l, " <- {}", qlist_cap(&g.used_by, users_cap));
    } else if g.users == 0 && !g.fake_user {
        l.push_str(" (unused)");
    }
    if opts.full {
        l.push('\n');
        l.push_str(nodes::tree_text(&g.tree, "    ").trim_end());
    }
    l
}
