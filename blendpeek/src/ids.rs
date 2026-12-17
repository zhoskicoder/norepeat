//! The catalog of ID datablocks (objects, meshes, materials, ...) in a file.

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use crate::file::BlendFile;
use crate::view::SRef;

/// `ID.flag` bit: the datablock has a fake user (kept even when unused).
pub const LIB_FAKEUSER: i64 = 1 << 9;

#[derive(Clone)]
pub struct IdEntry<'a> {
    pub r: SRef<'a>,
    /// Two-letter type code, e.g. `OB`.
    pub code: String,
    pub name: String,
    /// Name of the library this ID is linked from.
    pub lib: Option<String>,
    /// Number of datablocks that reference this one (UI data excluded).
    /// Computed by scanning pointers: Blender 5 does not save user counts.
    pub users: i64,
    /// Indices (into `Ids::all`) of the datablocks that reference this one.
    pub referenced_by: Vec<usize>,
    pub fake_user: bool,
    /// Made and kept by Blender itself (the Render Result and Viewer Node images).
    pub builtin: bool,
    /// Linked IDs are stored as bare `ID` placeholders without their data.
    pub placeholder: bool,
    /// For library overrides: `type:name` of the linked ID it overrides, and its library.
    pub override_of: Option<(String, Option<String>)>,
}

impl<'a> IdEntry<'a> {
    pub fn addr(&self) -> u64 {
        self.r.addr()
    }
}

pub struct Ids<'a> {
    pub all: Vec<IdEntry<'a>>,
    by_addr: HashMap<u64, usize>,
}

impl<'a> Ids<'a> {
    pub fn collect(f: &'a BlendFile) -> Ids<'a> {
        let mut all = Vec::new();
        let mut refs = Vec::new();
        for (bi, bl) in f.blocks.iter().enumerate() {
            if !bl.is_id() {
                continue;
            }
            let Some(r) = f.block_ref(bi) else { continue };
            let Some(id) = r.id() else { continue };
            let Some(full) = id.string("name") else { continue };
            // The name starts with the two-letter type code (a damaged file may not).
            if full.len() < 2 || !full.is_char_boundary(2) {
                continue;
            }
            let lib = f.resolve(bi, id.ptr("lib"), "Library").and_then(|l| l.id_name());
            let flag = id.int("flag").unwrap_or(0);
            let reference = id.deref("override_library").map(|o| o.ptr("reference")).unwrap_or(0);
            refs.push(reference);
            all.push(IdEntry {
                r,
                code: full[..2].to_string(),
                name: full[2..].to_string(),
                lib,
                users: 0,
                referenced_by: Vec::new(),
                fake_user: flag & LIB_FAKEUSER != 0,
                builtin: full.starts_with("IM") && r.int("source") == Some(5),
                placeholder: r.type_name() == "ID",
                override_of: None,
            });
        }
        let by_addr: HashMap<u64, usize> = all.iter().enumerate().map(|(i, e)| (e.addr(), i)).collect();
        let by_block: HashMap<usize, usize> = all.iter().enumerate().map(|(i, e)| (e.r.block, i)).collect();
        for (i, sources) in scan_refs(f, &all, &by_block, &by_addr).into_iter().enumerate() {
            all[i].users = sources.len() as i64;
            all[i].referenced_by = sources;
        }
        for (i, reference) in refs.into_iter().enumerate() {
            if let Some(&j) = by_addr.get(&reference).filter(|_| reference != 0) {
                let target = &all[j];
                all[i].override_of =
                    Some((format!("{}:{}", type_label(&target.code), target.name), target.lib.clone()));
            }
        }
        Ids { all, by_addr }
    }

    pub fn of(&self, code: &str) -> impl Iterator<Item = &IdEntry<'a>> {
        let code = code.to_string();
        self.all.iter().filter(move |e| e.code == code)
    }

    pub fn at(&self, addr: u64) -> Option<&IdEntry<'a>> {
        self.by_addr.get(&addr).map(|&i| &self.all[i])
    }

    pub fn name_at(&self, addr: u64) -> Option<String> {
        self.at(addr).map(|e| e.name.clone())
    }

    /// `type:name` of the datablocks that reference `e`.
    pub fn users_of(&self, e: &IdEntry<'a>) -> Vec<String> {
        e.referenced_by.iter().map(|&i| &self.all[i]).map(|u| format!("{}:{}", type_label(&u.code), u.name)).collect()
    }

    /// Finds an ID by `OBCube`, `object:Cube` / `object/Cube`, or a unique bare name.
    pub fn find(&self, query: &str) -> Result<&IdEntry<'a>, String> {
        if let Some((kind, name)) = query.split_once([':', '/']).filter(|(k, _)| code_for_label(k).is_some()) {
            let code = code_for_label(kind).unwrap_or_default();
            return self
                .all
                .iter()
                .find(|e| e.code == code && e.name == name)
                .ok_or_else(|| format!("no {} named '{}'", type_label(code), name));
        }
        if query.len() > 2 && query.as_bytes()[..2].iter().all(u8::is_ascii_uppercase) {
            if let Some(e) = self.all.iter().find(|e| e.code == query[..2] && e.name == query[2..]) {
                return Ok(e);
            }
        }
        let hits: Vec<_> = self.all.iter().filter(|e| e.name == query).collect();
        match hits.len() {
            1 => Ok(hits[0]),
            0 => Err(format!("no datablock named '{query}' (try `blendpeek ids <file>`)")),
            _ => Err(format!(
                "'{query}' is ambiguous: {}",
                hits.iter().map(|e| format!("{}:{}", type_label(&e.code), e.name)).collect::<Vec<_>>().join(", ")
            )),
        }
    }
}

const TYPES: &[(&str, &str, &str, &str)] = &[
    ("SC", "scene", "scene", "scenes"),
    ("LI", "library", "library", "libraries"),
    ("OB", "object", "object", "objects"),
    ("GR", "collection", "collection", "collections"),
    ("ME", "mesh", "mesh", "meshes"),
    ("CU", "curve", "curve", "curves"),
    ("MB", "metaball", "metaball", "metaballs"),
    ("CV", "hair", "hair curves", "hair curves"),
    ("PT", "pointcloud", "point cloud", "point clouds"),
    ("VO", "volume", "volume", "volumes"),
    ("GP", "greasepencil", "grease pencil", "grease pencils"),
    ("GD", "gpencil", "legacy grease pencil", "legacy grease pencils"),
    ("LT", "lattice", "lattice", "lattices"),
    ("AR", "armature", "armature", "armatures"),
    ("LA", "light", "light", "lights"),
    ("CA", "camera", "camera", "cameras"),
    ("LP", "lightprobe", "light probe", "light probes"),
    ("SK", "speaker", "speaker", "speakers"),
    ("MA", "material", "material", "materials"),
    ("NT", "nodegroup", "node group", "node groups"),
    ("TE", "texture", "texture", "textures"),
    ("IM", "image", "image", "images"),
    ("WO", "world", "world", "worlds"),
    ("AC", "action", "action", "actions"),
    ("KE", "shapekey", "shape key set", "shape key sets"),
    ("PA", "particles", "particle settings", "particle settings"),
    ("TX", "text", "text", "texts"),
    ("VF", "font", "font", "fonts"),
    ("SO", "sound", "sound", "sounds"),
    ("MC", "movieclip", "movie clip", "movie clips"),
    ("MS", "mask", "mask", "masks"),
    ("CF", "cachefile", "cache file", "cache files"),
    ("LS", "linestyle", "line style", "line styles"),
    ("BR", "brush", "brush", "brushes"),
    ("PL", "palette", "palette", "palettes"),
    ("PC", "paintcurve", "paint curve", "paint curves"),
    ("IP", "ipo", "ipo", "ipos"),
    ("SR", "screen", "screen", "screens"),
    ("WS", "workspace", "workspace", "workspaces"),
    ("WM", "windowmanager", "window manager", "window managers"),
];

pub fn type_label(code: &str) -> &'static str {
    TYPES.iter().find(|t| t.0 == code).map(|t| t.1).unwrap_or("datablock")
}

pub fn type_plural(code: &str) -> String {
    TYPES.iter().find(|t| t.0 == code).map(|t| t.3.to_string()).unwrap_or_else(|| format!("{code} datablocks"))
}

/// `1 mesh`, `3 meshes`.
pub fn type_count(code: &str, n: usize) -> String {
    match TYPES.iter().find(|t| t.0 == code) {
        Some(t) => format!("{n} {}", if n == 1 { t.2 } else { t.3 }),
        None => format!("{n} {code} datablocks"),
    }
}

/// Codes in display order (scenes and objects first, UI types last).
pub fn type_order() -> impl Iterator<Item = &'static str> {
    TYPES.iter().map(|t| t.0)
}

pub fn code_for_plural(plural: &str) -> Option<&'static str> {
    TYPES.iter().find(|t| t.3 == plural).map(|t| t.0)
}

pub fn code_for_label(label: &str) -> Option<&'static str> {
    let l = label.to_ascii_lowercase().replace(['_', '-'], " ");
    let l = match l.as_str() {
        "ob" | "obj" => "object",
        "mat" => "material",
        "img" => "image",
        "lamp" | "lamps" => "light",
        "cam" => "camera",
        "coll" | "group" | "groups" => "collection",
        "ng" | "node tree" | "nodetree" | "nodegroups" | "node trees" => "node group",
        "lib" => "library",
        "act" => "action",
        "key" | "shape key" | "shape keys" => "shapekey",
        other => other,
    };
    TYPES.iter().find(|t| t.1 == l || t.2 == l || t.3 == l || t.0.eq_ignore_ascii_case(l)).map(|t| t.0)
}

/// Types that only describe Blender's UI, never the user's content.
pub fn is_ui_type(code: &str) -> bool {
    matches!(code, "WM" | "SR" | "WS")
}

/// Places in a struct that hold ID pointers, as byte offsets.
#[derive(Clone, Copy)]
enum Slot {
    /// `Object *ob` (count 1) or `Material *mat[4]`.
    Ptrs(usize, usize),
    /// `Material **mat`: a pointer to an array of pointers.
    Array(usize),
}

/// ID-pointer slots of struct `s`, through embedded structs and arrays. The
/// `ID` header itself is skipped: its pointers (`next`, `lib`, `orig_id`, ...)
/// are bookkeeping, not uses.
fn id_slots(f: &BlendFile, s: usize, cache: &mut HashMap<usize, Rc<Vec<Slot>>>, depth: usize) -> Rc<Vec<Slot>> {
    if let Some(v) = cache.get(&s) {
        return v.clone();
    }
    // In a damaged file a struct can contain itself: it then gets no slots.
    cache.insert(s, Rc::new(Vec::new()));
    let dna = &f.dna;
    let def = &dna.structs[s];
    // Every slot takes at least one pointer, which bounds damaged definitions.
    let max = def.size / f.header.ptr_size.max(1) + 1;
    let mut out = Vec::new();
    if def.name != "ID" && depth < 16 {
        for fld in &def.fields {
            if fld.func || out.len() >= max {
                continue;
            }
            if fld.is_ptr() {
                // Back-pointers to an owner are not uses (Blender calls them loopbacks).
                if matches!(fld.name.as_str(), "owner_id" | "proxy_from") || (def.name == "Key" && fld.name == "from") {
                    continue;
                }
                let is_id = fld.ty == "ID" || dna.struct_named(&fld.ty).is_some_and(|i| dna.is_id_struct(i));
                match fld.ptr {
                    1 if is_id => out.push(Slot::Ptrs(fld.offset, fld.count())),
                    2 if is_id && fld.dims.is_empty() => out.push(Slot::Array(fld.offset)),
                    _ => {}
                }
            } else if let Some(&Some(sub)) = dna.struct_of_type.get(fld.type_idx) {
                let inner = id_slots(f, sub, cache, depth + 1);
                let es = fld.elem_size();
                for i in 0..fld.count() {
                    if inner.is_empty() || out.len() >= max {
                        break;
                    }
                    for slot in inner.iter() {
                        out.push(match *slot {
                            Slot::Ptrs(o, n) => Slot::Ptrs(fld.offset + i * es + o, n),
                            Slot::Array(o) => Slot::Array(fld.offset + i * es + o),
                        });
                    }
                }
            }
        }
    }
    let rc = Rc::new(out);
    cache.insert(s, rc.clone());
    rc
}

/// For every ID, the IDs whose data points at it. References from UI data
/// (screens, workspaces, window managers) and self-references are ignored.
fn scan_refs(
    f: &BlendFile,
    all: &[IdEntry<'_>],
    by_block: &HashMap<usize, usize>,
    by_addr: &HashMap<u64, usize>,
) -> Vec<Vec<usize>> {
    const IDP_ID: i64 = 7;
    let mut refs: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); all.len()];
    let mut cache = HashMap::new();
    let ps = f.header.ptr_size;
    let bytes = f.bytes();
    let idprop = f.dna.struct_named("IDProperty");
    for (bi, bl) in f.blocks.iter().enumerate() {
        let owner_block = if bl.is_id() { bi } else { f.segment.get(bi).copied().unwrap_or(bi) };
        let Some(&owner) = by_block.get(&owner_block) else { continue };
        if is_ui_type(&all[owner].code) {
            continue;
        }
        let s = bl.sdna as usize;
        let Some(def) = f.dna.structs.get(s) else { continue };
        if s == 0 || def.size == 0 {
            continue; // raw data: only reachable through a typed pointer
        }
        let slots = id_slots(f, s, &mut cache, 0);
        let is_idprop = Some(s) == idprop;
        if slots.is_empty() && !is_idprop {
            continue;
        }
        let mut note = |addr: Option<u64>| {
            if let Some(&t) = addr.and_then(|a| by_addr.get(&a)) {
                if t != owner {
                    refs[t].insert(owner);
                }
            }
        };
        let n = bl.nr.min(bl.len / def.size);
        for i in 0..n {
            let base = bl.start + i * def.size;
            for slot in slots.iter() {
                match *slot {
                    Slot::Ptrs(o, count) => {
                        for k in 0..count {
                            note(bytes.ptr(base + o + k * ps, ps));
                        }
                    }
                    Slot::Array(o) => {
                        let Some(arr) = bytes.ptr(base + o, ps).and_then(|p| f.lookup(bi, p, false)) else { continue };
                        let arr = &f.blocks[arr];
                        for k in 0..arr.len / ps {
                            note(bytes.ptr(arr.start + k * ps, ps));
                        }
                    }
                }
            }
            if is_idprop {
                // ID-typed custom properties keep the ID in a void pointer.
                let r = SRef { f, s, off: base, block: bi };
                if r.int("type") == Some(IDP_ID) {
                    note(Some(r.ptr("data.pointer")));
                }
            }
        }
    }
    refs.into_iter().map(|s| s.into_iter().collect()).collect()
}
