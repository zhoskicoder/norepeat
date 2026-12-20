//! Builds a structured, serializable summary of a .blend file.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::anim::{self, ActionInfo};
use crate::file::{BlendFile, Compression};
use crate::fmt::round6;
use crate::geom::{self, MeshStats};
use crate::ids::{is_ui_type, type_label, type_plural, IdEntry, Ids};
use crate::nodes::{self, TreeInfo};
use crate::props;
use crate::view::SRef;

// ---------------------------------------------------------------- types

#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub file: FileInfo,
    pub scenes: Vec<SceneInfo>,
    /// Collections that are not part of any scene's collection tree.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unlinked_collections: Vec<CollectionNode>,
    pub objects: Vec<ObjectInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub materials: Vec<MaterialInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub node_groups: Vec<NodeGroupInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub libraries: Vec<LibraryInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<ActionInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub worlds: Vec<WorldInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub texts: Vec<TextInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub external_files: Vec<ExternalFile>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileInfo {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub compression: Compression,
    /// Blender version that saved the file, e.g. `5.3`.
    pub blender: String,
    /// `legacy` (up to 4.x) or `bhead64` (5.0+ large block headers).
    pub format: &'static str,
    #[serde(skip_serializing_if = "is_false")]
    pub big_endian: bool,
    #[serde(skip_serializing_if = "is_eight")]
    pub pointer_size: usize,
    /// Datablock counts by type (UI-only types excluded).
    pub datablocks: BTreeMap<String, usize>,
}

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_true(b: &bool) -> bool {
    *b
}
fn is_eight(n: &usize) -> bool {
    *n == 8
}
fn is_zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Serialize)]
pub struct SceneInfo {
    pub name: String,
    #[serde(skip_serializing_if = "is_false")]
    pub active: bool,
    pub frames: [i64; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_frame: Option<i64>,
    pub fps: f64,
    pub resolution: [i64; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution_percent: Option<i64>,
    pub engine: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub samples: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub world: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_set: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub units: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_scale: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exposure: Option<f64>,
    /// How light becomes a picture, if neither as in a new file nor as `blendpeek build` sets it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    /// The same, also if it is one of these, for comparing files.
    #[serde(skip)]
    pub look: String,
    /// The temperature of its white balance.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub white: Option<f64>,
    pub view_layers: Vec<String>,
    pub collection: CollectionNode,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub strips: Vec<StripInfo>,
    /// Compositor node group (Blender 5+), listed with the node groups.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compositor_group: Option<String>,
    /// Compositor node tree embedded in the scene (before Blender 5).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compositor: Option<TreeInfo>,
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub custom_props: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CollectionNode {
    pub name: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<CollectionNode>,
    /// Visibility flags, named like the Python API: `hide_viewport`,
    /// `hide_render`, `hide_select`, and per view layer `exclude`, `hidden`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_from: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StripInfo {
    pub name: String,
    pub kind: String,
    pub channel: i64,
    pub frames: [f64; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub muted: bool,
}

/// Unique display key of a datablock: its name, plus `[library]` when linked,
/// since a local and a linked datablock may share a name (library overrides do).
pub fn id_key(name: &str, lib: Option<&str>) -> String {
    match lib {
        Some(l) => format!("{name} [{l}]"),
        None => name.to_string(),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ObjectInfo {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_from: Option<String>,
    /// For library overrides: the linked datablock this overrides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub override_of: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_bone: Option<String>,
    pub location: [f64; 3],
    /// Euler rotation in degrees (in the object's rotation mode).
    pub rotation: [f64; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation_mode: Option<String>,
    /// w, x, y, z
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quaternion: Option<[f64; 4]>,
    /// angle in degrees, then axis x, y, z
    #[serde(skip_serializing_if = "Option::is_none")]
    pub axis_angle: Option<[f64; 4]>,
    pub scale: [f64; 3],
    /// Size of the base mesh times scale (before modifiers).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<[f64; 3]>,
    /// `hidden` (eye icon in the view layer), `hide_viewport`, `hide_render`, `hide_select`, `unseen` (by the camera).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub collections: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub modifiers: Vec<ModifierInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub constraints: Vec<ConstraintInfo>,
    /// Material slots in order; `null` for an empty slot.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub materials: Vec<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub drivers: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_of: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub particle_systems: Vec<String>,
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub custom_props: Map<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<DataDetail>,
}

impl ObjectInfo {
    /// See [`id_key`].
    pub fn key(&self) -> String {
        id_key(&self.name, self.linked_from.as_deref())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ModifierInfo {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "is_true")]
    pub viewport: bool,
    #[serde(skip_serializing_if = "is_true")]
    pub render: bool,
    /// Key settings, e.g. `levels 2`, `count 4`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<String>,
    /// Datablocks the modifier uses, e.g. `object:Cutter`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConstraintInfo {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
    /// True if the constraint type takes a target and none is set.
    #[serde(skip_serializing_if = "is_false")]
    pub missing_target: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub muted: bool,
}

/// What a camera with depth of field is focused on.
#[derive(Debug, Clone, Serialize)]
pub struct Focus {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object: Option<String>,
    /// If it isn't on an object.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<f64>,
    pub fstop: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blades: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum DataDetail {
    Mesh(MeshStats),
    Light {
        light: String,
        power: f64,
        color: [f64; 3],
        #[serde(skip_serializing_if = "Option::is_none")]
        spot_size: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        size: Option<f64>,
        /// The other side of an area light that isn't square or round.
        #[serde(skip_serializing_if = "Option::is_none")]
        size_y: Option<f64>,
        /// How far the light of an area light spreads, if not to all sides.
        #[serde(skip_serializing_if = "Option::is_none")]
        spread: Option<f64>,
    },
    Camera {
        projection: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        lens: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        ortho_scale: Option<f64>,
        clip: [f64; 2],
        #[serde(skip_serializing_if = "Option::is_none")]
        shift: Option<[f64; 2]>,
        #[serde(skip_serializing_if = "Option::is_none")]
        focus: Option<Focus>,
    },
    Curve {
        splines: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        body: Option<String>,
        /// Letter height, if not 1.
        #[serde(skip_serializing_if = "Option::is_none")]
        size: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        font: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        extrude: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        bevel_depth: Option<f64>,
    },
    Armature {
        bones: usize,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        roots: Vec<String>,
    },
    Hair {
        curves: i64,
        points: i64,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        attributes: Vec<String>,
    },
    PointCloud {
        points: i64,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        attributes: Vec<String>,
    },
    GreasePencil {
        layers: Vec<String>,
    },
    Volume {
        file: String,
    },
    Empty {
        display: String,
        size: f64,
    },
    Lattice {
        points: [i64; 3],
    },
    Speaker {
        #[serde(skip_serializing_if = "Option::is_none")]
        sound: Option<String>,
    },
    Metaball {
        elements: usize,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct MaterialInfo {
    pub name: String,
    pub users: i64,
    #[serde(skip_serializing_if = "is_false")]
    pub fake_user: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_from: Option<String>,
    /// Viewport display color (RGBA).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub viewport_color: Option<[f64; 4]>,
    /// `blended` when EEVEE renders it with alpha blending.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub render_method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nodes: Option<TreeInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub used_by: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NodeGroupInfo {
    pub name: String,
    pub users: i64,
    #[serde(skip_serializing_if = "is_false")]
    pub fake_user: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_from: Option<String>,
    pub tree: TreeInfo,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub used_by: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImageInfo {
    pub name: String,
    pub source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub filepath: String,
    /// `ok`, `missing`, `packed`, `generated`, `viewer`, `unchecked`.
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<[i64; 2]>,
    pub users: i64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub used_by: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LibraryInfo {
    pub name: String,
    pub filepath: String,
    pub status: String,
    pub linked: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorldInfo {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strength: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nodes: Option<TreeInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TextInfo {
    pub name: String,
    pub lines: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ExternalFile {
    /// `image`, `library`, `text`, `sound`, `font`, `movieclip`, `cachefile`, `volume`, `strip`.
    pub kind: &'static str,
    pub owner: String,
    pub path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub resolved: String,
    /// `ok`, `missing`, `packed`, or `unchecked`.
    pub status: &'static str,
}

// ---------------------------------------------------------------- helpers

fn deg(rad: f64) -> f64 {
    round6(rad.to_degrees())
}

fn arr3(v: Option<Vec<f64>>, default: f64) -> [f64; 3] {
    let v = v.unwrap_or_default();
    [0, 1, 2].map(|i| round6(*v.get(i).unwrap_or(&default)))
}

fn rgb(v: &[f64]) -> [f64; 3] {
    [0, 1, 2].map(|i| round6(v.get(i).copied().unwrap_or(0.0)))
}

/// Resolves a Blender path (`//` = relative to the .blend) to a local path.
pub fn resolve_path(raw: &str, base_dir: &Path) -> PathBuf {
    let s = raw.replace("<UDIM>", "1001").replace("<UVTILE>", "u1_v1");
    // `//` marks a path relative to the .blend file. Blender writes either
    // separator after it; use the native one.
    let (relative, rest) = match s.strip_prefix("//") {
        Some(rest) => (true, rest),
        None => (false, s.as_str()),
    };
    let rest = if cfg!(windows) { rest.replace('/', "\\") } else { rest.replace('\\', "/") };
    if relative {
        base_dir.join(rest)
    } else {
        PathBuf::from(rest)
    }
}

fn object_kind(t: i64) -> &'static str {
    match t {
        0 => "empty",
        1 => "mesh",
        2 => "curve",
        3 => "surface",
        4 => "text",
        5 => "metaball",
        10 => "light",
        11 => "camera",
        12 => "speaker",
        13 => "lightprobe",
        22 => "lattice",
        25 => "armature",
        26 => "gpencil",
        27 => "hair",
        28 => "pointcloud",
        29 => "volume",
        30 => "greasepencil",
        _ => "object",
    }
}

fn rot_mode(m: i64) -> Option<&'static str> {
    match m {
        0 => Some("QUATERNION"),
        2 => Some("XZY"),
        3 => Some("YXZ"),
        4 => Some("YZX"),
        5 => Some("ZXY"),
        6 => Some("ZYX"),
        -1 => Some("AXIS_ANGLE"),
        _ => None, // 1 = XYZ, the default
    }
}

fn strip_kind(t: i64) -> String {
    match t {
        0 => "image",
        1 => "meta",
        2 => "scene",
        3 => "movie",
        4 | 5 => "sound",
        6 => "clip",
        7 => "mask",
        8 => "cross",
        9 => "add",
        10 => "subtract",
        11 => "alpha over",
        12 => "alpha under",
        13 => "gamma cross",
        14 => "multiply",
        16 => "compositor",
        25 => "wipe",
        26 => "glow",
        27 => "transform",
        28 => "color",
        29 => "speed",
        30 => "multicam",
        31 => "adjustment",
        40 => "blur",
        41 => "text",
        42 => "color mix",
        _ => return format!("effect {t}"),
    }
    .to_string()
}

fn engine_label(e: &str) -> String {
    match e {
        "BLENDER_EEVEE" | "BLENDER_EEVEE_NEXT" => "EEVEE".into(),
        "CYCLES" => "Cycles".into(),
        "BLENDER_WORKBENCH" => "Workbench".into(),
        "" => "unknown".into(),
        other => other.to_string(),
    }
}

/// `SubsurfModifierData` -> `Subdivision`, `NodesModifierData` -> `GeometryNodes`.
fn modifier_kind(struct_name: &str) -> String {
    let n = struct_name.strip_suffix("ModifierData").unwrap_or(struct_name);
    match n {
        "Subsurf" => "Subdivision".into(),
        "Nodes" => "GeometryNodes".into(),
        other => other.into(),
    }
}

/// `bLocateLikeConstraint` -> `CopyLocation`: the name shown in Blender's UI.
fn constraint_kind(struct_name: &str) -> String {
    let n = struct_name.strip_suffix("Constraint").unwrap_or(struct_name);
    let n = n.strip_prefix('b').unwrap_or(n);
    match n {
        "LocateLike" => "CopyLocation",
        "RotateLike" => "CopyRotation",
        "SizeLike" => "CopyScale",
        "TransLike" => "CopyTransforms",
        "SameVolume" => "MaintainVolume",
        "DistLimit" => "LimitDistance",
        "LocLimit" => "LimitLocation",
        "RotLimit" => "LimitRotation",
        "SizeLimit" => "LimitScale",
        "DampTrack" => "DampedTrack",
        "LockTrack" => "LockedTrack",
        "Kinematic" => "IK",
        "Python" => "Script",
        "MinMax" => "Floor",
        "Transform" => "Transformation",
        other => other,
    }
    .to_string()
}

/// IDs referenced by ID-typed pointer fields of a struct.
fn id_refs(s: SRef<'_>, ids: &Ids<'_>) -> Vec<String> {
    let f = s.f;
    let mut out = Vec::new();
    for fld in &s.def().fields {
        if fld.ptr != 1 || fld.func || !fld.dims.is_empty() {
            continue;
        }
        if matches!(fld.name.as_str(), "next" | "prev" | "orig_id" | "newid" | "owner_id" | "id_root") {
            continue;
        }
        let is_id_type = fld.ty == "ID" || f.dna.struct_named(&fld.ty).is_some_and(|d| f.dna.is_id_struct(d));
        if !is_id_type {
            continue;
        }
        let p = s.ptr(&fld.name);
        if let Some(e) = ids.at(p) {
            let r = format!("{}:{}", type_label(&e.code), e.name);
            if !out.contains(&r) {
                out.push(r);
            }
        }
    }
    out
}

fn push_unique(v: &mut Vec<String>, s: &str) {
    if !v.iter().any(|x| x == s) {
        v.push(s.to_string());
    }
}

/// Sort key so `Socket_2` comes before `Socket_10`.
fn natural_key(s: &str) -> (String, u64) {
    let split = s.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    (s[..split].to_string(), s[split..].parse().unwrap_or(0))
}

// ---------------------------------------------------------------- builder

pub struct Builder<'a> {
    f: &'a BlendFile,
    ids: Ids<'a>,
    base_dir: PathBuf,
    check_files: bool,
    /// Object address -> collections it is in.
    membership: HashMap<u64, Vec<String>>,
    /// Collections reached from some scene.
    visited_collections: HashSet<u64>,
    /// Objects hidden with the eye icon in the first view layer of their scene.
    eye_hidden: HashSet<u64>,
    /// Collection address -> view-layer flags (`exclude`, `hidden`).
    layer_flags: HashMap<u64, Vec<&'static str>>,
    externals: Vec<ExternalFile>,
}

impl<'a> Builder<'a> {
    /// `check_files`: test whether referenced files exist on disk.
    pub fn new(f: &'a BlendFile, check_files: bool) -> Self {
        Builder {
            f,
            ids: Ids::collect(f),
            base_dir: f.base_dir(),
            check_files,
            membership: HashMap::new(),
            visited_collections: HashSet::new(),
            eye_hidden: HashSet::new(),
            layer_flags: HashMap::new(),
            externals: Vec::new(),
        }
    }

    pub fn build(mut self) -> Summary {
        let f = self.f;
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for e in &self.ids.all {
            if !is_ui_type(&e.code) && !e.builtin {
                *counts.entry(type_plural(&e.code)).or_default() += 1;
            }
        }

        let active_scene = f
            .blocks
            .iter()
            .position(|b| &b.code == b"GLOB")
            .and_then(|bi| f.block_ref(bi))
            .map(|g| g.ptr("curscene"))
            .unwrap_or(0);

        let scene_ids: Vec<IdEntry<'a>> = self.ids.of("SC").filter(|e| !e.placeholder).cloned().collect();
        let scenes: Vec<SceneInfo> = scene_ids.iter().map(|e| self.scene(e, active_scene)).collect();

        // Collections no scene reaches (e.g. only instanced, or kept with a fake user).
        let coll_ids: Vec<IdEntry<'a>> = self.ids.of("GR").filter(|e| !e.placeholder).cloned().collect();
        let mut child_of_other: HashSet<u64> = HashSet::new();
        for e in &coll_ids {
            for cc in e.r.list("children") {
                child_of_other.insert(cc.ptr("collection"));
            }
        }
        self.layer_flags.clear();
        let mut unlinked_collections = Vec::new();
        for e in &coll_ids {
            if !self.visited_collections.contains(&e.addr()) && !child_of_other.contains(&e.addr()) {
                let node = self.collection_node(e.r, e.name.clone(), 0, e.lib.clone(), e.addr());
                unlinked_collections.push(node);
            }
        }

        let object_ids: Vec<IdEntry<'a>> = self.ids.of("OB").cloned().collect();
        let objects: Vec<ObjectInfo> = object_ids.iter().map(|e| self.object(e)).collect();

        // Materials list the objects showing them (through their mesh or
        // directly); other datablocks list whatever references them.
        let mut mat_users: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for o in &objects {
            for m in o.materials.iter().flatten() {
                push_unique(mat_users.entry(m.clone()).or_default(), &o.name);
            }
        }

        let mat_ids: Vec<IdEntry<'a>> = self.ids.of("MA").cloned().collect();
        let materials: Vec<MaterialInfo> = mat_ids
            .iter()
            .map(|e| {
                let nodes = if e.placeholder { None } else { e.r.deref("nodetree").map(nodes::tree_info) };
                let color = (!e.placeholder)
                    .then(|| Some([e.r.float("r")?, e.r.float("g")?, e.r.float("b")?, e.r.float("a").unwrap_or(1.0)]))
                    .flatten()
                    .map(|c| c.map(round6));
                let render_method =
                    (!e.placeholder && e.r.int("surface_render_method") == Some(1)).then(|| "blended".to_string());
                MaterialInfo {
                    name: e.name.clone(),
                    users: e.users,
                    fake_user: e.fake_user,
                    linked_from: e.lib.clone(),
                    viewport_color: color,
                    render_method,
                    nodes,
                    used_by: mat_users.get(&e.name).cloned().unwrap_or_default(),
                }
            })
            .collect();

        let node_groups: Vec<NodeGroupInfo> = self
            .ids
            .of("NT")
            .map(|e| NodeGroupInfo {
                name: e.name.clone(),
                users: e.users,
                fake_user: e.fake_user,
                linked_from: e.lib.clone(),
                tree: if e.placeholder { TreeInfo::default() } else { nodes::tree_info(e.r) },
                used_by: self.ids.users_of(e),
            })
            .collect();

        let world_ids: Vec<IdEntry<'a>> = self.ids.of("WO").filter(|e| !e.placeholder).cloned().collect();
        let worlds: Vec<WorldInfo> = world_ids
            .iter()
            .map(|e| {
                let tree = e.r.deref("nodetree").map(nodes::tree_info);
                world_info(e, tree)
            })
            .collect();

        let image_ids: Vec<IdEntry<'a>> = self.ids.of("IM").filter(|e| !e.placeholder).cloned().collect();
        let images: Vec<ImageInfo> = image_ids
            .iter()
            .map(|e| {
                let mut info = self.image(e);
                info.used_by = self.ids.users_of(e);
                info
            })
            .collect();

        let libraries = self.libraries();
        let actions = self.actions();
        let texts = self.texts();
        self.other_externals();

        let file = FileInfo {
            name: f.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            path: f.path.to_string_lossy().into_owned(),
            size: f.file_size,
            compression: f.compression,
            blender: f.header.version_string(),
            format: if f.header.format_version >= 1 { "bhead64" } else { "legacy" },
            big_endian: f.header.big_endian,
            pointer_size: f.header.ptr_size,
            datablocks: counts,
        };

        Summary {
            file,
            scenes,
            unlinked_collections,
            objects,
            materials,
            node_groups,
            images,
            libraries,
            actions,
            worlds,
            texts,
            external_files: std::mem::take(&mut self.externals),
            warnings: f.warnings.clone(),
        }
    }

    /// Records a referenced file and returns its status.
    fn add_external(&mut self, kind: &'static str, owner: String, path: &str, packed: bool) -> &'static str {
        if path.is_empty() && !packed {
            return "none";
        }
        let (status, resolved) = if packed {
            ("packed", String::new())
        } else if !self.check_files {
            ("unchecked", String::new())
        } else {
            let p = resolve_path(path, &self.base_dir);
            let shown = p.to_string_lossy().into_owned();
            if p.exists() {
                ("ok", shown)
            } else {
                ("missing", shown)
            }
        };
        let ext = ExternalFile { kind, owner, path: path.to_string(), resolved, status };
        if !self.externals.contains(&ext) {
            self.externals.push(ext);
        }
        status
    }

    // ------------------------------------------------------------ scenes

    fn collection_node(
        &mut self,
        coll: SRef<'a>,
        name: String,
        depth: usize,
        linked_from: Option<String>,
        addr: u64,
    ) -> CollectionNode {
        self.visited_collections.insert(addr);
        let mut objects = Vec::new();
        for co in coll.list("gobject") {
            let p = co.ptr("ob");
            if let Some(e) = self.ids.at(p) {
                objects.push(id_key(&e.name, e.lib.as_deref()));
                push_unique(self.membership.entry(p).or_default(), &name);
            }
        }
        let mut children = Vec::new();
        if depth < 64 {
            for cc in coll.list("children") {
                let p = cc.ptr("collection");
                let Some(e) = self.ids.at(p).cloned() else { continue };
                if e.placeholder {
                    self.visited_collections.insert(p);
                    children.push(CollectionNode {
                        name: e.name.clone(),
                        objects: Vec::new(),
                        children: Vec::new(),
                        flags: Vec::new(),
                        linked_from: e.lib.clone(),
                    });
                    continue;
                }
                children.push(self.collection_node(e.r, e.name.clone(), depth + 1, e.lib.clone(), p));
            }
        }
        let flag = coll.int("flag").unwrap_or(0);
        let mut flags = Vec::new();
        if flag & 1 != 0 {
            flags.push("hide_viewport");
        }
        if flag & 8 != 0 {
            flags.push("hide_render");
        }
        if flag & 2 != 0 {
            flags.push("hide_select");
        }
        if let Some(lf) = self.layer_flags.get(&addr) {
            flags.extend(lf.iter().copied());
        }
        CollectionNode { name, objects, children, flags, linked_from }
    }

    fn layer_collection_flags(&mut self, lc: SRef<'a>, depth: usize) {
        if depth > 64 {
            return;
        }
        let flag = lc.int("flag").unwrap_or(0);
        let mut v = Vec::new();
        if flag & LAYER_COLLECTION_EXCLUDE != 0 {
            v.push("exclude");
        }
        if flag & LAYER_COLLECTION_HIDE != 0 {
            v.push("hidden");
        }
        if !v.is_empty() {
            self.layer_flags.insert(lc.ptr("collection"), v);
        }
        for child in lc.list("layer_collections") {
            self.layer_collection_flags(child, depth + 1);
        }
    }

    fn scene(&mut self, e: &IdEntry<'a>, active: u64) -> SceneInfo {
        let sc = e.r;
        let r = sc.sub("r");
        let ri = |path: &str| r.and_then(|r| r.int(path));
        let engine_raw = r.and_then(|r| r.string("engine")).unwrap_or_default();
        let engine = engine_label(&engine_raw);
        let fps_base = r.and_then(|r| r.float("frs_sec_base")).filter(|b| *b > 0.0).unwrap_or(1.0);
        let fps = round6(ri("frs_sec").unwrap_or(24) as f64 / fps_base);
        let pct = ri("size").unwrap_or(100);

        let samples = match engine_raw.as_str() {
            "CYCLES" => props::system_props(sc).get("cycles").and_then(|c| c.get("samples")).and_then(Value::as_i64),
            "BLENDER_EEVEE" | "BLENDER_EEVEE_NEXT" => sc.int("eevee.taa_render_samples"),
            _ => None,
        };

        let view_layers: Vec<SRef<'a>> = sc.list("view_layers");
        self.layer_flags.clear();
        if let Some(vl) = view_layers.first() {
            for base in vl.list("object_bases") {
                if base.int("flag").unwrap_or(0) & BASE_HIDDEN != 0 {
                    self.eye_hidden.insert(base.ptr("object"));
                }
            }
            for lc in vl.list("layer_collections") {
                // The root layer collection wraps the scene collection.
                for child in lc.list("layer_collections") {
                    self.layer_collection_flags(child, 0);
                }
            }
        }

        let collection = match sc.deref("master_collection") {
            Some(mc) => self.collection_node(mc, "Scene Collection".into(), 0, None, mc.addr()),
            None => CollectionNode {
                name: "Scene Collection".into(),
                objects: Vec::new(),
                children: Vec::new(),
                flags: Vec::new(),
                linked_from: None,
            },
        };

        let unit_system = sc.int("unit.system").unwrap_or(1);
        let unit_scale = sc.float("unit.scale_length").filter(|s| (*s - 1.0).abs() > 1e-6).map(round6);
        let exposure = sc.float("view_settings.exposure").filter(|e| e.abs() > 1e-3).map(round6);

        let set = |path: &str| sc.string(path).filter(|s| !s.is_empty()).unwrap_or_default();
        let (view, look) = (set("view_settings.view_transform"), set("view_settings.look"));
        let plain = look.is_empty() || look == "None";
        let usual = view == "AgX" && (plain || look.ends_with("Medium High Contrast"));
        let look = if plain { view } else { format!("{view}, look {look:?}") };
        let view = Some(look.clone()).filter(|l| !usual && !l.is_empty());
        let white = (sc.int("view_settings.flag").unwrap_or(0) & 4 != 0)
            .then(|| sc.float("view_settings.temperature").map(round6))
            .flatten();

        let mut strips = Vec::new();
        if let Some(ed) = sc.deref("ed") {
            self.strips(ed.list("seqbase"), &mut strips, &e.name, 0);
        }

        // Compositing: Blender 5 links a node group; older scenes embed a tree
        // that is only used when `use_nodes` is on.
        let compositor_group = sc.deref("compositing_node_group").and_then(|g| g.id_name());
        let compositor = if compositor_group.is_some() {
            None
        } else {
            (sc.int("use_nodes").unwrap_or(0) != 0)
                .then(|| sc.deref("nodetree"))
                .flatten()
                .map(nodes::tree_info)
                .filter(|t| !t.nodes.is_empty())
        };

        SceneInfo {
            name: e.name.clone(),
            active: sc.addr() == active,
            frames: [ri("sfra").unwrap_or(1), ri("efra").unwrap_or(250)],
            current_frame: ri("cfra").filter(|c| *c != ri("sfra").unwrap_or(1)),
            fps,
            resolution: [ri("xsch").unwrap_or(0), ri("ysch").unwrap_or(0)],
            resolution_percent: (pct != 100).then_some(pct),
            engine,
            samples,
            camera: self.ids.name_at(sc.ptr("camera")),
            world: self.ids.name_at(sc.ptr("world")),
            background_set: self.ids.name_at(sc.ptr("set")),
            units: match unit_system {
                0 => Some("none".into()),
                2 => Some("imperial".into()),
                _ => None,
            },
            unit_scale,
            exposure,
            view,
            look,
            white,
            view_layers: view_layers.iter().filter_map(|v| v.string("name")).collect(),
            collection,
            strips,
            compositor_group,
            compositor,
            custom_props: props::user_props(sc),
        }
    }

    fn strips(&mut self, list: Vec<SRef<'a>>, out: &mut Vec<StripInfo>, scene: &str, depth: usize) {
        for s in list {
            let raw_name = s.string("name").unwrap_or_default();
            let name = raw_name.strip_prefix("SQ").unwrap_or(&raw_name).to_string();
            let t = s.int("type").unwrap_or(-1);
            let start = s.float("start").unwrap_or(0.0);
            let len = s.int("len").unwrap_or(0) as f64;
            let startofs = s.float("startofs").unwrap_or(0.0);
            let endofs = s.float("endofs").unwrap_or(0.0);
            let mut source = None;
            match t {
                0 | 3 => {
                    if let Some(data) = s.deref("strip|data") {
                        let dir = data.string("dir|dirpath").unwrap_or_default();
                        let file =
                            data.deref("stripdata").and_then(|el| el.string("name|filename")).unwrap_or_default();
                        let path = format!("{dir}{file}");
                        if !path.is_empty() {
                            self.add_external("strip", format!("{scene}/{name}"), &path, false);
                            source = Some(path);
                        }
                    }
                }
                2 => source = self.ids.name_at(s.ptr("scene")).map(|n| format!("scene:{n}")),
                4 | 5 => source = self.ids.name_at(s.ptr("sound")).map(|n| format!("sound:{n}")),
                6 => source = self.ids.name_at(s.ptr("clip")).map(|n| format!("movieclip:{n}")),
                7 => source = self.ids.name_at(s.ptr("mask")).map(|n| format!("mask:{n}")),
                _ => {}
            }
            out.push(StripInfo {
                name,
                kind: strip_kind(t),
                channel: s.int("machine|channel").unwrap_or(0),
                frames: [round6(start + startofs), round6(start + len - endofs - 1.0)],
                source,
                muted: s.int("flag").unwrap_or(0) & SEQ_MUTE != 0,
            });
            if t == 1 && depth < 16 {
                self.strips(s.list("seqbase"), out, scene, depth + 1);
            }
        }
    }

    // ------------------------------------------------------------ objects

    fn object(&mut self, e: &IdEntry<'a>) -> ObjectInfo {
        let collections = self.membership.get(&e.addr()).cloned().unwrap_or_default();
        let override_of = e.override_of.as_ref().map(|(id, lib)| match lib {
            Some(l) => format!("{id} from {l}"),
            None => id.clone(),
        });
        if e.placeholder {
            return ObjectInfo {
                name: e.name.clone(),
                kind: "linked".into(),
                data: None,
                linked_from: e.lib.clone(),
                override_of,
                parent: None,
                parent_bone: None,
                location: [0.0; 3],
                rotation: [0.0; 3],
                rotation_mode: None,
                quaternion: None,
                axis_angle: None,
                scale: [1.0; 3],
                dimensions: None,
                flags: Vec::new(),
                collections,
                modifiers: Vec::new(),
                constraints: Vec::new(),
                materials: Vec::new(),
                action: None,
                drivers: 0,
                instance_of: None,
                particle_systems: Vec::new(),
                custom_props: Map::new(),
                detail: None,
            };
        }
        let ob = e.r;
        let kind = object_kind(ob.int("type").unwrap_or(-1)).to_string();
        // Linked data is a bare placeholder: name it with its library, read nothing.
        let data_entry = self.ids.at(ob.ptr("data"));
        let data_name = data_entry.map(|d| id_key(&d.name, d.lib.as_deref()));
        let data = ob.deref("data").filter(|_| !data_entry.is_some_and(|d| d.placeholder));

        let mode = ob.int("rotmode").unwrap_or(1);
        let quaternion = (mode == 0).then(|| {
            let q = ob.floats("quat").unwrap_or_default();
            [0, 1, 2, 3].map(|i| round6(*q.get(i).unwrap_or(&0.0)))
        });
        let axis_angle = (mode == -1).then(|| {
            let a = ob.floats("rotAxis").unwrap_or_default();
            [
                deg(ob.float("rotAngle").unwrap_or(0.0)),
                round6(*a.first().unwrap_or(&0.0)),
                round6(*a.get(1).unwrap_or(&0.0)),
                round6(*a.get(2).unwrap_or(&0.0)),
            ]
        });
        let rot = ob.floats("rot").unwrap_or_default();
        let scale = arr3(ob.floats("scale|size"), 1.0);

        let vis = ob.int("visibility_flag|restrictflag").unwrap_or(0);
        let mut flags = Vec::new();
        if self.eye_hidden.contains(&e.addr()) {
            flags.push("hidden");
        }
        if vis & 1 != 0 {
            flags.push("hide_viewport");
        }
        if vis & 4 != 0 {
            flags.push("hide_render");
        }
        if vis & 2 != 0 {
            flags.push("hide_select");
        }
        // Not by the camera, only in mirrors and through glass. Lamps are that way from the start.
        if vis & 8 != 0 && kind != "light" {
            flags.push("unseen");
        }

        let parent = self.ids.name_at(ob.ptr("parent"));
        let parent_bone = (ob.int("partype").unwrap_or(0) == PARBONE)
            .then(|| ob.string("parsubstr"))
            .flatten()
            .filter(|s| !s.is_empty());

        let modifiers = ob.list("modifiers").into_iter().map(|m| self.modifier(m)).collect();
        let constraints = ob.list("constraints").into_iter().map(|c| self.constraint(c)).collect();
        let materials = self.slots(ob, data);

        let adt = ob.deref("adt");
        let action = adt.and_then(|a| self.ids.name_at(a.ptr("action")));
        let drivers = adt.map(|a| a.list_len("drivers")).unwrap_or(0);

        let instance_of = (ob.int("transflag").unwrap_or(0) & OB_DUPLICOLLECTION != 0)
            .then(|| self.ids.name_at(ob.ptr("instance_collection|dup_group")))
            .flatten();
        let particle_systems = ob.list("particlesystem").iter().filter_map(|p| p.string("name")).collect();

        let mut detail = if kind == "empty" { empty_detail(ob) } else { data.and_then(|d| self.detail(&kind, d)) };
        // Before 3.0 vertex groups lived on the object.
        if let Some(DataDetail::Mesh(m)) = &mut detail {
            if m.vertex_groups.is_empty() {
                m.vertex_groups = ob.list("defbase").iter().filter_map(|g| g.string("name")).collect();
            }
        }
        let dimensions = match &detail {
            Some(DataDetail::Mesh(m)) => {
                m.bbox.map(|[lo, hi]| [0, 1, 2].map(|i| round6((hi[i] - lo[i]) * scale[i].abs())))
            }
            _ => None,
        };

        ObjectInfo {
            name: e.name.clone(),
            kind,
            data: data_name,
            linked_from: e.lib.clone(),
            override_of,
            parent,
            parent_bone,
            location: arr3(ob.floats("loc"), 0.0),
            rotation: [0, 1, 2].map(|i| deg(*rot.get(i).unwrap_or(&0.0))),
            rotation_mode: rot_mode(mode).map(String::from),
            quaternion,
            axis_angle,
            scale,
            dimensions,
            flags,
            collections,
            modifiers,
            constraints,
            materials,
            action,
            drivers,
            instance_of,
            particle_systems,
            custom_props: props::user_props(ob),
            detail,
        }
    }

    /// Material slots: each slot uses the object's or the data's material
    /// depending on `matbits`.
    fn slots(&self, ob: SRef<'a>, data: Option<SRef<'a>>) -> Vec<Option<String>> {
        let n = ob.int("totcol").unwrap_or(0).max(0) as usize;
        if n == 0 {
            return Vec::new();
        }
        let ob_mats = ob.ptr_array("mat", n);
        let bits = ob.raw("matbits").unwrap_or(&[]);
        let data_mats: Vec<Option<SRef<'a>>> = match data {
            Some(d) if d.has("material_array") => {
                let dn = d.int("material_array_num|material_array_size").unwrap_or(0).max(0) as usize;
                d.ptr_array("material_array", dn)
            }
            Some(d) => {
                let dn = d.int("totcol").unwrap_or(0).max(0) as usize;
                d.ptr_array("mat", dn)
            }
            None => Vec::new(),
        };
        // Never more slots than the arrays hold (a damaged count could be huge).
        let n = n.min(ob_mats.len().max(data_mats.len()).max(bits.len()));
        (0..n)
            .map(|i| {
                let use_ob = bits.get(i).copied().unwrap_or(0) != 0;
                let m = if use_ob { ob_mats.get(i).copied().flatten() } else { data_mats.get(i).copied().flatten() };
                m.and_then(|m| m.id_name())
            })
            .collect()
    }

    fn modifier(&self, m: SRef<'a>) -> ModifierInfo {
        let kind = modifier_kind(m.type_name());
        let head = m.sub("modifier").unwrap_or(m);
        let mode = head.int("mode").unwrap_or(3);
        let mut settings = Vec::new();
        let i = |p: &str| m.int(p);
        let fl = |p: &str| m.float(p).map(round6);
        let num = crate::fmt::num;
        match kind.as_str() {
            "Subdivision" => {
                let lv = i("levels").unwrap_or(0);
                let rl = i("renderLevels").unwrap_or(lv);
                settings.push(format!("levels {lv}"));
                if rl != lv {
                    settings.push(format!("render {rl}"));
                }
            }
            "Multires" => {
                settings.push(format!("levels {}", i("lvl").unwrap_or(0)));
                settings.push(format!("sculpt {}", i("sculptlvl").unwrap_or(0)));
                settings.push(format!("render {}", i("renderlvl").unwrap_or(0)));
            }
            "Array" => match i("fit_type").unwrap_or(0) {
                0 => settings.push(format!("count {}", i("count").unwrap_or(0))),
                1 => settings.push(format!("fit length {}", num(fl("length").unwrap_or(0.0)))),
                _ => settings.push("fit curve".into()),
            },
            "Mirror" => {
                let flag = i("flag").unwrap_or(0);
                let axes: String =
                    [(8, 'X'), (16, 'Y'), (32, 'Z')].iter().filter(|(b, _)| flag & b != 0).map(|(_, c)| *c).collect();
                if !axes.is_empty() {
                    settings.push(format!("axis {axes}"));
                }
            }
            "Bevel" => {
                if let Some(w) = fl("value") {
                    settings.push(format!("width {}", num(w)));
                }
                if let Some(s) = i("res") {
                    settings.push(format!("segments {s}"));
                }
            }
            "Solidify" | "Wireframe" => {
                if let Some(t) = fl("offset") {
                    settings.push(format!("thickness {}", num(t)));
                }
            }
            "Boolean" => {
                settings.push(
                    match i("operation").unwrap_or(2) {
                        0 => "intersect",
                        1 => "union",
                        _ => "difference",
                    }
                    .into(),
                );
                if i("operand_type") == Some(1) {
                    settings.push("collection operand".into());
                }
            }
            "Decimate" => {
                if let Some(r) = fl("percent") {
                    settings.push(format!("ratio {}", num(r)));
                }
            }
            "Displace" => {
                if let Some(s) = fl("strength") {
                    settings.push(format!("strength {}", num(s)));
                }
            }
            "Weld" => {
                if let Some(d) = fl("merge_dist") {
                    settings.push(format!("distance {}", num(d)));
                }
            }
            "GeometryNodes" => {
                if let Some(tree) = m.deref("node_group") {
                    let decls = nodes::input_decls(tree);
                    let vals = props::group(m, "settings.properties");
                    let mut keys: Vec<&String> = vals.keys().collect();
                    keys.sort_by_key(|k| natural_key(k));
                    for k in keys {
                        if k.ends_with("_use_attribute") || k.ends_with("_attribute_name") {
                            continue;
                        }
                        let decl = decls.get(k);
                        let label = match decl {
                            Some(d) if d.panel_toggle => format!("{} toggle", d.name),
                            Some(d) => d.name.clone(),
                            None => k.clone(),
                        };
                        let value = match decl {
                            Some(d) => nodes::menu_value(vals[k].clone(), &d.menu),
                            None => vals[k].clone(),
                        };
                        let use_attr =
                            vals.get(&format!("{k}_use_attribute")).and_then(Value::as_i64).unwrap_or(0) != 0;
                        if use_attr {
                            let attr = vals.get(&format!("{k}_attribute_name")).and_then(Value::as_str).unwrap_or("");
                            settings.push(format!("{}=attribute {attr:?}", crate::fmt::q(&label)));
                        } else if !decl.and_then(|d| d.default.as_ref()).is_some_and(|d| nodes::same_value(&value, d)) {
                            settings.push(format!("{}={}", crate::fmt::q(&label), nodes::value_text(&value)));
                        }
                    }
                }
            }
            _ => {}
        }
        ModifierInfo {
            name: head.string("name").unwrap_or_default(),
            kind,
            viewport: mode & 1 != 0,
            render: mode & 2 != 0,
            settings,
            uses: id_refs(m, &self.ids),
        }
    }

    fn constraint(&self, c: SRef<'a>) -> ConstraintInfo {
        let data = c.deref("data");
        let kind = data.map(|d| constraint_kind(d.type_name())).unwrap_or_else(|| "Constraint".into());
        let mut targets = data.map(|d| id_refs(d, &self.ids)).unwrap_or_default();
        if let Some(sub) = data.and_then(|d| d.string("subtarget")).filter(|s| !s.is_empty()) {
            if let Some(first) = targets.first_mut() {
                first.push_str(&format!(":{sub}"));
            }
        }
        // Constraints with a single `tar` field need it; multi-target ones
        // (Armature) keep targets in a list.
        let missing_target = data.is_some_and(|d| d.has("tar") && d.ptr("tar") == 0)
            || (kind == "Armature" && data.is_some_and(|d| d.list("targets").iter().all(|t| t.ptr("tar") == 0)));
        ConstraintInfo {
            name: c.string("name").unwrap_or_default(),
            kind,
            targets,
            missing_target,
            muted: c.int("flag").unwrap_or(0) & CONSTRAINT_OFF != 0,
        }
    }

    fn detail(&self, kind: &str, d: SRef<'a>) -> Option<DataDetail> {
        Some(match kind {
            "mesh" => DataDetail::Mesh(geom::mesh_stats(d)),
            "light" => {
                let t = d.int("type").unwrap_or(0);
                DataDetail::Light {
                    light: match t {
                        0 => "point",
                        1 => "sun",
                        2 => "spot",
                        4 => "area",
                        _ => "light",
                    }
                    .into(),
                    power: round6(d.float("energy_new|energy").unwrap_or(0.0)),
                    color: rgb(&[
                        d.float("r").unwrap_or(1.0),
                        d.float("g").unwrap_or(1.0),
                        d.float("b").unwrap_or(1.0),
                    ]),
                    spot_size: (t == 2).then(|| deg(d.float("spotsize").unwrap_or(0.0))),
                    size: match t {
                        4 => d.float("area_size").map(round6),
                        0 | 2 => d.float("radius|area_size").map(round6),
                        1 => d.float("sun_angle").map(deg),
                        _ => None,
                    },
                    // 1 is a rectangle, 5 an ellipse.
                    size_y: d
                        .float("area_sizey")
                        .map(round6)
                        .filter(|_| t == 4 && matches!(d.int("area_shape"), Some(1 | 5))),
                    spread: d.float("area_spread").map(deg).filter(|s| t == 4 && *s < 179.9),
                }
            }
            "camera" => {
                let t = d.int("type").unwrap_or(0);
                DataDetail::Camera {
                    projection: match t {
                        1 => "ortho",
                        2 => "panoramic",
                        3 => "custom",
                        _ => "perspective",
                    }
                    .into(),
                    lens: (t == 0).then(|| d.float("lens").map(round6)).flatten(),
                    ortho_scale: (t == 1).then(|| d.float("ortho_scale").map(round6)).flatten(),
                    clip: [
                        round6(d.float("clip_start|clipsta").unwrap_or(0.1)),
                        round6(d.float("clip_end|clipend").unwrap_or(100.0)),
                    ],
                    shift: Some(["shiftx", "shifty"].map(|k| round6(d.float(k).unwrap_or(0.0))))
                        .filter(|s| *s != [0.0; 2]),
                    focus: (d.int("dof.flag").unwrap_or(0) & 1 != 0).then(|| {
                        let object = d.deref("dof.focus_object").and_then(|o| o.id_name());
                        Focus {
                            distance: d.float("dof.focus_distance").map(round6).filter(|_| object.is_none()),
                            object,
                            fstop: round6(d.float("dof.aperture_fstop").unwrap_or(2.8)),
                            blades: d.int("dof.aperture_blades").filter(|b| *b > 0),
                        }
                    }),
                }
            }
            "curve" | "surface" | "text" => DataDetail::Curve {
                splines: d.list_len("nurb"),
                body: (kind == "text").then(|| d.string("str")).flatten(),
                size: (kind == "text").then(|| d.float("fsize")).flatten().filter(|v| *v != 1.0).map(round6),
                font: (kind == "text").then(|| d.deref("vfont").and_then(|v| v.id_name())).flatten(),
                extrude: d.float("extrude|ext1").filter(|v| *v != 0.0).map(round6),
                bevel_depth: d.float("bevel_radius|ext2").filter(|v| *v != 0.0).map(round6),
            },
            "armature" => {
                let roots = d.list("bonebase");
                let mut count = 0;
                let mut stack = roots.clone();
                while let Some(b) = stack.pop() {
                    count += 1;
                    if count > 100_000 {
                        break;
                    }
                    stack.extend(b.list("childbase"));
                }
                DataDetail::Armature { bones: count, roots: roots.iter().filter_map(|b| b.string("name")).collect() }
            }
            "hair" => DataDetail::Hair {
                curves: d.int("geometry.curve_num|curve_size").unwrap_or(0),
                points: d.int("geometry.point_num|point_size").unwrap_or(0),
                attributes: d.sub("geometry").map(|g| geom::custom_attributes(g, true)).unwrap_or_default(),
            },
            "pointcloud" => DataDetail::PointCloud {
                points: d.int("totpoint|points_num").unwrap_or(0),
                attributes: geom::custom_attributes(d, false),
            },
            "greasepencil" => {
                let mut layers = Vec::new();
                if let Some(root) = d.deref("root_group_ptr") {
                    gp_layers(root, &mut layers, 0);
                }
                DataDetail::GreasePencil { layers }
            }
            "gpencil" => {
                DataDetail::GreasePencil { layers: d.list("layers").iter().filter_map(|l| l.string("info")).collect() }
            }
            "volume" => DataDetail::Volume { file: d.string("filepath").unwrap_or_default() },
            "lattice" => DataDetail::Lattice {
                points: [d.int("pntsu").unwrap_or(0), d.int("pntsv").unwrap_or(0), d.int("pntsw").unwrap_or(0)],
            },
            "speaker" => DataDetail::Speaker { sound: d.deref("sound").and_then(|s| s.id_name()) },
            "metaball" => DataDetail::Metaball { elements: d.list_len("elems") },
            _ => return None,
        })
    }

    // ------------------------------------------------------------ images, libs, ...

    fn image(&mut self, e: &IdEntry<'a>) -> ImageInfo {
        let im = e.r;
        let src = im.int("source").unwrap_or(1);
        let filepath = im.string("filepath|name").unwrap_or_default();
        let packed = im.ptr("packedfile") != 0 || im.list_len("packedfiles") > 0;
        let status = match src {
            4 if packed => "packed",
            4 => "generated",
            5 => "viewer",
            _ => match self.add_external("image", e.name.clone(), &filepath, packed) {
                "none" => "missing",
                s => s,
            },
        };
        ImageInfo {
            name: e.name.clone(),
            source: match src {
                1 => "file",
                2 => "sequence",
                3 => "movie",
                4 => "generated",
                5 => "viewer",
                6 => "tiled",
                _ => "unknown",
            }
            .into(),
            filepath,
            status: status.into(),
            size: (src == 4).then(|| [im.int("gen_x").unwrap_or(0), im.int("gen_y").unwrap_or(0)]),
            users: e.users,
            used_by: Vec::new(),
        }
    }

    fn libraries(&mut self) -> Vec<LibraryInfo> {
        let libs: Vec<IdEntry<'a>> = self.ids.of("LI").cloned().collect();
        let mut out = Vec::new();
        for e in libs {
            let path = e.r.string("filepath|name").unwrap_or_default();
            let packed = e.r.ptr("packedfile") != 0;
            let status = self.add_external("library", e.name.clone(), &path, packed);
            let linked = self
                .ids
                .all
                .iter()
                .filter(|x| x.lib.as_deref() == Some(e.name.as_str()) && x.code != "LI")
                .map(|x| format!("{}:{}", type_label(&x.code), x.name))
                .collect();
            out.push(LibraryInfo { name: e.name.clone(), filepath: path, status: status.into(), linked });
        }
        out
    }

    fn actions(&self) -> Vec<ActionInfo> {
        let mut users: HashMap<u64, Vec<String>> = HashMap::new();
        for e in &self.ids.all {
            if e.placeholder || !e.r.has("adt") {
                continue;
            }
            let Some(adt) = e.r.deref("adt") else { continue };
            let label = format!("{}:{}", type_label(&e.code), e.name);
            let mut add = |p: u64| {
                if p != 0 {
                    push_unique(users.entry(p).or_default(), &label);
                }
            };
            add(adt.ptr("action"));
            for track in adt.list("nla_tracks") {
                for strip in track.list("strips") {
                    add(strip.ptr("act"));
                }
            }
        }
        self.ids
            .of("AC")
            .map(|e| {
                let mut info = if e.placeholder {
                    ActionInfo { name: e.name.clone(), ..Default::default() }
                } else {
                    anim::action_info(e.r)
                };
                info.users = users.get(&e.addr()).cloned().unwrap_or_default();
                info
            })
            .collect()
    }

    fn texts(&mut self) -> Vec<TextInfo> {
        let texts: Vec<IdEntry<'a>> = self.ids.of("TX").filter(|e| !e.placeholder).cloned().collect();
        let mut out = Vec::new();
        for e in texts {
            let external = e.r.string("filepath|name").filter(|s| !s.is_empty());
            if let Some(p) = &external {
                self.add_external("text", e.name.clone(), p, false);
            }
            out.push(TextInfo { name: e.name.clone(), lines: e.r.list_len("lines"), external });
        }
        out
    }

    fn other_externals(&mut self) {
        let entries: Vec<IdEntry<'a>> = self
            .ids
            .all
            .iter()
            .filter(|e| !e.placeholder && matches!(e.code.as_str(), "SO" | "VF" | "MC" | "CF" | "VO"))
            .cloned()
            .collect();
        for e in entries {
            let (kind, field) = match e.code.as_str() {
                "SO" => ("sound", "filepath|name"),
                "VF" => ("font", "filepath|name"),
                "MC" => ("movieclip", "filepath|name"),
                "CF" => ("cachefile", "filepath"),
                _ => ("volume", "filepath"),
            };
            let path = e.r.string(field).unwrap_or_default();
            if path == "<builtin>" {
                continue;
            }
            let packed = e.r.ptr("packedfile") != 0;
            self.add_external(kind, e.name.clone(), &path, packed);
        }
    }
}

// DNA flag values (see Blender's DNA_*_types.h).
const BASE_HIDDEN: i64 = 1 << 8;
const LAYER_COLLECTION_EXCLUDE: i64 = 1 << 4;
const LAYER_COLLECTION_HIDE: i64 = 1 << 7;
const OB_DUPLICOLLECTION: i64 = 1 << 8;
const PARBONE: i64 = 7;
const SEQ_MUTE: i64 = 1 << 5;
const CONSTRAINT_OFF: i64 = 1 << 9;

fn gp_layers(group: SRef<'_>, out: &mut Vec<String>, depth: usize) {
    if depth > 32 {
        return;
    }
    for child in group.list("children") {
        if child.type_name() == "GreasePencilLayerTreeGroup" {
            gp_layers(child, out, depth + 1);
        } else {
            out.push(child.string("base.name").or_else(|| child.string("name")).unwrap_or_default());
        }
    }
}

fn empty_detail(ob: SRef<'_>) -> Option<DataDetail> {
    let display = match ob.int("empty_drawtype").unwrap_or(2) {
        1 => "arrows",
        2 => "plain axes",
        3 => "circle",
        4 => "single arrow",
        5 => "cube",
        6 => "sphere",
        7 => "cone",
        8 => "image",
        _ => "empty",
    };
    Some(DataDetail::Empty { display: display.into(), size: round6(ob.float("empty_drawsize").unwrap_or(1.0)) })
}

fn world_info(e: &IdEntry<'_>, tree: Option<TreeInfo>) -> WorldInfo {
    let mut color = Some(rgb(&[
        e.r.float("horr").unwrap_or(0.0),
        e.r.float("horg").unwrap_or(0.0),
        e.r.float("horb").unwrap_or(0.0),
    ]));
    let mut strength = None;
    let mut environment = None;
    if let Some(t) = &tree {
        for n in &t.nodes {
            if n.idname == "ShaderNodeBackground" {
                match n.inputs.get("Color") {
                    Some(Value::Array(c)) => color = Some(rgb(&c.iter().filter_map(Value::as_f64).collect::<Vec<_>>())),
                    _ => {
                        if t.links.iter().any(|l| l.to_node == n.name && l.to_socket == "Color") {
                            color = None;
                        }
                    }
                }
                strength = n.inputs.get("Strength").and_then(Value::as_f64);
            }
            if n.idname == "ShaderNodeTexEnvironment" {
                environment = n.uses.clone();
            }
        }
    }
    WorldInfo { name: e.name.clone(), color, strength, environment, nodes: tree }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_paths() {
        assert_eq!(modifier_kind("SubsurfModifierData"), "Subdivision");
        assert_eq!(modifier_kind("NodesModifierData"), "GeometryNodes");
        assert_eq!(modifier_kind("BevelModifierData"), "Bevel");
        assert_eq!(constraint_kind("bTrackToConstraint"), "TrackTo");
        assert_eq!(natural_key("Socket_10"), ("Socket_".to_string(), 10));
        let p = resolve_path("//tex/a.png", Path::new("proj"));
        assert_eq!(p, Path::new("proj").join("tex/a.png"));
        assert_eq!(resolve_path("//t/<UDIM>.png", Path::new("")), Path::new("t/1001.png"));
    }
}
