//! Node trees (materials, worlds, geometry/shader/compositor node groups).
//!
//! Input values equal to the node type's default are left out, using a table
//! generated from Blender itself (`tools/gen_node_defaults.py`), so listings
//! show what a user actually set.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::fmt::{num, num_fine, q, round6};
use crate::view::SRef;

/// `bNodeSocket.flag` bits.
const SOCK_HIDDEN: i64 = 1 << 1;
const SOCK_UNAVAIL: i64 = 1 << 3;
const SOCK_HIDE_VALUE: i64 = 1 << 7;
/// `bNode.flag` bits.
const NODE_DO_OUTPUT: i64 = 1 << 6;
const NODE_MUTED: i64 = 1 << 9;
/// `bNodeLink.flag` bit.
const NODE_LINK_MUTED: i64 = 1 << 4;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct NodeInfo {
    pub name: String,
    /// Node type, e.g. `ShaderNodeBsdfPrincipled`.
    #[serde(rename = "type")]
    pub idname: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Datablock used by the node: image, node group, object, ...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uses: Option<String>,
    /// Node settings such as a Math node's operation.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub muted: bool,
    /// Active output node.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub active_output: bool,
    /// Values of visible, unconnected inputs that differ from the defaults.
    /// Keys are socket names; `Value[1]` when a name is shared (index as in
    /// Python's `node.inputs[1]`).
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub inputs: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LinkInfo {
    pub from_node: String,
    pub from_socket: String,
    pub to_node: String,
    pub to_socket: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub muted: bool,
}

impl LinkInfo {
    pub fn text(&self) -> String {
        format!("{}.{}->{}.{}", q(&self.from_node), q(&self.from_socket), q(&self.to_node), q(&self.to_socket))
    }
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct SocketDecl {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub socket_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    /// Enclosing interface panels, outermost first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub panel: Vec<String>,
    /// The boolean shown in its panel's header (it switches the panel on and off).
    #[serde(skip_serializing_if = "is_false")]
    pub panel_toggle: bool,
    #[serde(skip)]
    pub identifier: String,
    /// For menu sockets: item names by value.
    #[serde(skip)]
    pub menu: MenuItems,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Names of menu items by their stored value.
pub type MenuItems = BTreeMap<i64, String>;

/// `bNodeTreeInterfaceSocket.flag` bits.
const IFACE_INPUT: i64 = 1;
const IFACE_OUTPUT: i64 = 1 << 1;
const IFACE_PANEL_TOGGLE: i64 = 1 << 8;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct TreeInfo {
    /// `shader`, `geometry`, `compositor`, `texture`, or the raw idname.
    pub kind: String,
    pub nodes: Vec<NodeInfo>,
    pub links: Vec<LinkInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<SocketDecl>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<SocketDecl>,
}

pub fn tree_kind(idname: &str) -> String {
    match idname {
        "ShaderNodeTree" => "shader".into(),
        "GeometryNodeTree" => "geometry".into(),
        "CompositorNodeTree" => "compositor".into(),
        "TextureNodeTree" => "texture".into(),
        other => other.to_string(),
    }
}

// ------------------------------------------------------------- defaults

#[derive(Deserialize, Default)]
struct Table {
    /// node idname -> socket identifier -> default value
    defaults: HashMap<String, HashMap<String, Value>>,
    /// node idname -> menu socket identifier -> stored value -> item name
    menus: HashMap<String, HashMap<String, HashMap<String, String>>>,
}

/// One option of a node type: its name in Python, the stored field, its default, and how to read it
/// (see `tools/gen_node_settings.py`).
#[derive(Deserialize)]
struct Setting(String, String, Value, #[serde(default)] Value);

/// Node idname -> its options, in Blender's order.
fn setting_table() -> &'static HashMap<String, Vec<Setting>> {
    static TABLE: OnceLock<HashMap<String, Vec<Setting>>> = OnceLock::new();
    TABLE.get_or_init(|| serde_json::from_str(include_str!("node_settings.json")).unwrap_or_default())
}

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| serde_json::from_str(include_str!("node_defaults.json")).unwrap_or_default())
}

/// Default value of an input socket of a built-in node type (Blender 5.3).
pub fn builtin_default(idname: &str, identifier: &str) -> Option<&'static Value> {
    table().defaults.get(idname)?.get(identifier)
}

/// Name of a menu item, e.g. Glare `Type` 2 -> `Streaks`.
pub fn menu_item(idname: &str, identifier: &str, value: i64) -> Option<&'static str> {
    table().menus.get(idname)?.get(identifier)?.get(&value.to_string()).map(String::as_str)
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-5 * a.abs().max(b.abs()).max(1.0)
}

/// Whether a stored value equals a default, allowing for float rounding,
/// booleans stored as ints and a scalar default for a vector value.
pub fn same_value(a: &Value, b: &Value) -> bool {
    let num_of = |v: &Value| match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(x) => Some(if *x { 1.0 } else { 0.0 }),
        _ => None,
    };
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same_value(p, q)),
        (Value::Array(x), s) | (s, Value::Array(x)) => {
            num_of(s).is_some_and(|s| !x.is_empty() && x.iter().all(|v| num_of(v).is_some_and(|v| close(v, s))))
        }
        (Value::String(x), Value::String(y)) => x == y,
        _ => match (num_of(a), num_of(b)) {
            (Some(x), Some(y)) => close(x, y),
            _ => false,
        },
    }
}

// --------------------------------------------------------------- reading

fn json_f(x: f64) -> Value {
    serde_json::Number::from_f64(round6(x)).map(Value::Number).unwrap_or(Value::Null)
}

/// The value held by a `bNodeSocketValue*` struct.
fn value_struct(dv: SRef<'_>) -> Option<Value> {
    let (fld, _) = dv.field("value|value_euler")?;
    if fld.is_ptr() {
        let id = dv.deref("value")?;
        return id.id_name().map(Value::String);
    }
    if fld.ty == "char" && fld.count() > 1 {
        return dv.string("value").map(Value::String);
    }
    let vals = dv.scalars(&fld.name)?;
    let conv = |s: &crate::view::Scalar| match s {
        crate::view::Scalar::I(i) => Value::from(*i),
        crate::view::Scalar::F(x) => json_f(*x),
    };
    let mut items: Vec<Value> = vals.iter().map(conv).collect();
    // Vector sockets may store 4 slots but use fewer dimensions.
    if let Some(dims) = dv.int("dimensions") {
        if dims > 0 && (dims as usize) < items.len() {
            items.truncate(dims as usize);
        }
    }
    if dv.type_name() == "bNodeSocketValueBoolean" {
        return Some(Value::Bool(items.first().and_then(Value::as_i64).unwrap_or(0) != 0));
    }
    match items.len() {
        0 => None,
        1 => items.pop(),
        _ => Some(Value::Array(items)),
    }
}

/// Value of a node socket's `default_value`.
pub fn socket_value(sock: SRef<'_>) -> Option<Value> {
    value_struct(sock.deref("default_value")?)
}

fn interface(tree: SRef<'_>) -> (Vec<SocketDecl>, Vec<SocketDecl>) {
    let mut ins = Vec::new();
    let mut outs = Vec::new();
    if let Some(root) = tree.sub("tree_interface.root_panel") {
        collect_panel(root, &mut Vec::new(), &mut ins, &mut outs);
    } else {
        // Before 4.0 the group interface was two socket lists on the tree.
        for (list, dst) in [("inputs", &mut ins), ("outputs", &mut outs)] {
            for s in tree.list(list) {
                dst.push(SocketDecl {
                    name: s.string("name").unwrap_or_default(),
                    socket_type: s.string("idname").unwrap_or_default(),
                    default: socket_value(s),
                    identifier: s.string("identifier").unwrap_or_default(),
                    ..SocketDecl::default()
                });
            }
        }
    }
    if ins.iter().any(|d| d.socket_type == "NodeSocketMenu") {
        let menus = group_menus(tree, &mut Memo::new());
        for d in ins.iter_mut().filter(|d| d.socket_type == "NodeSocketMenu") {
            if let Some(items) = menus.get(&d.identifier) {
                d.menu = items.clone();
                d.default = d.default.take().map(|v| menu_value(v, &d.menu));
            }
        }
    }
    (ins, outs)
}

fn collect_panel(panel: SRef<'_>, path: &mut Vec<String>, ins: &mut Vec<SocketDecl>, outs: &mut Vec<SocketDecl>) {
    if path.len() > 16 {
        return;
    }
    let n = panel.int("items_num").unwrap_or(0).max(0) as usize;
    for item in panel.ptr_array("items_array", n).into_iter().flatten() {
        match item.type_name() {
            "bNodeTreeInterfaceSocket" => {
                let flag = item.int("flag").unwrap_or(0);
                let decl = SocketDecl {
                    name: item.string("name").unwrap_or_default(),
                    socket_type: item.string("socket_type").unwrap_or_default(),
                    default: item.deref("socket_data").and_then(value_struct),
                    panel: path.clone(),
                    panel_toggle: flag & IFACE_PANEL_TOGGLE != 0,
                    identifier: item.string("identifier").unwrap_or_default(),
                    menu: MenuItems::new(),
                };
                if flag & IFACE_INPUT != 0 {
                    ins.push(decl.clone());
                }
                if flag & IFACE_OUTPUT != 0 {
                    outs.push(decl);
                }
            }
            "bNodeTreeInterfacePanel" => {
                path.push(item.string("name").unwrap_or_default());
                collect_panel(item, path, ins, outs);
                path.pop();
            }
            _ => {}
        }
    }
}

/// Input declarations of a node group keyed by identifier (`Socket_2`), for
/// labelling geometry-node modifier inputs and spotting default values.
pub fn input_decls(tree: SRef<'_>) -> HashMap<String, SocketDecl> {
    let (ins, _) = interface(tree);
    ins.into_iter().map(|d| (d.identifier.clone(), d)).collect()
}

/// A menu socket's stored value as its item name, when known.
pub fn menu_value(v: Value, items: &MenuItems) -> Value {
    match v.as_i64().and_then(|i| items.get(&i)) {
        Some(name) => Value::String(name.clone()),
        None => v,
    }
}

/// Items of a Menu Switch node, from its storage.
fn menu_switch_items(node: SRef<'_>) -> Option<MenuItems> {
    let st = node.deref("storage")?;
    let n = st.int("enum_definition.items_num").unwrap_or(0).clamp(0, 4096) as usize;
    let items = st.deref_array("enum_definition.items_array", n);
    Some(items.iter().map(|it| (it.int("identifier").unwrap_or(0), it.string("name").unwrap_or_default())).collect())
}

/// Items of the menu behind an input socket of `node`: a Menu Switch's own
/// menu, a built-in node's menu, or a nested group's menu input.
fn node_input_menu(node: SRef<'_>, idname: &str, socket: &str, memo: &mut Memo) -> Option<MenuItems> {
    if idname.ends_with("MenuSwitch") && socket == "Menu" {
        return menu_switch_items(node);
    }
    if is_group_node(idname) {
        return group_menus(node.deref("id")?, memo).get(socket).cloned();
    }
    let items = table().menus.get(idname)?.get(socket)?;
    Some(items.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v.clone()))).collect())
}

/// Menu items behind each menu input of a node group, by interface socket
/// identifier. A group's menu has no items of its own: they come from
/// whatever its Group Input socket feeds (through reroutes).
/// Menus already resolved, by the node tree's offset in the file.
type Memo = HashMap<usize, HashMap<String, MenuItems>>;

fn group_menus(tree: SRef<'_>, memo: &mut Memo) -> HashMap<String, MenuItems> {
    if let Some(done) = memo.get(&tree.off) {
        return done.clone();
    }
    // Marks the tree as in progress: a group nested in itself (only possible
    // in a damaged file) resolves to nothing instead of looping.
    memo.insert(tree.off, HashMap::new());
    let mut out = HashMap::new();
    let nodes = tree.list("nodes");
    let by_addr: HashMap<u64, SRef<'_>> = nodes.iter().map(|n| (n.addr(), *n)).collect();
    let mut sock_ident: HashMap<u64, String> = HashMap::new();
    for n in &nodes {
        for list in ["inputs", "outputs"] {
            for s in n.list(list) {
                sock_ident.insert(s.addr(), s.string("identifier").unwrap_or_default());
            }
        }
    }
    let mut links_from: HashMap<u64, Vec<(u64, u64)>> = HashMap::new();
    for l in tree.list("links") {
        links_from.entry(l.ptr("fromsock")).or_default().push((l.ptr("tonode"), l.ptr("tosock")));
    }
    for gi in nodes.iter().filter(|n| n.string("idname").as_deref() == Some("NodeGroupInput")) {
        for s in gi.list("outputs") {
            let ident = s.string("identifier").unwrap_or_default();
            if out.contains_key(&ident) {
                continue;
            }
            let mut stack = vec![s.addr()];
            let mut seen = HashSet::new();
            let mut found = None;
            while let Some(from) = stack.pop() {
                if found.is_some() || !seen.insert(from) {
                    continue;
                }
                for &(to_node, to_sock) in links_from.get(&from).into_iter().flatten() {
                    let Some(node) = by_addr.get(&to_node) else { continue };
                    let idname = node.string("idname").unwrap_or_default();
                    if idname == "NodeReroute" {
                        stack.extend(node.list("outputs").iter().map(|o| o.addr()));
                    } else if let Some(items) =
                        sock_ident.get(&to_sock).and_then(|sock| node_input_menu(*node, &idname, sock, memo))
                    {
                        found = Some(items);
                        break;
                    }
                }
            }
            if let Some(items) = found {
                out.insert(ident, items);
            }
        }
    }
    memo.insert(tree.off, out.clone());
    out
}

// Enum tables below were dumped from Blender 5.3's own RNA definitions.

const MATH_OPS: &[(i64, &str)] = &[
    (0, "ADD"),
    (1, "SUBTRACT"),
    (2, "MULTIPLY"),
    (3, "DIVIDE"),
    (4, "SINE"),
    (5, "COSINE"),
    (6, "TANGENT"),
    (7, "ARCSINE"),
    (8, "ARCCOSINE"),
    (9, "ARCTANGENT"),
    (10, "POWER"),
    (11, "LOGARITHM"),
    (12, "MINIMUM"),
    (13, "MAXIMUM"),
    (14, "ROUND"),
    (15, "LESS_THAN"),
    (16, "GREATER_THAN"),
    (17, "MODULO"),
    (18, "ABSOLUTE"),
    (19, "ARCTAN2"),
    (20, "FLOOR"),
    (21, "CEIL"),
    (22, "FRACT"),
    (23, "SQRT"),
    (24, "INVERSE_SQRT"),
    (25, "SIGN"),
    (26, "EXPONENT"),
    (27, "RADIANS"),
    (28, "DEGREES"),
    (29, "SINH"),
    (30, "COSH"),
    (31, "TANH"),
    (32, "TRUNC"),
    (33, "SNAP"),
    (34, "WRAP"),
    (35, "COMPARE"),
    (36, "MULTIPLY_ADD"),
    (37, "PINGPONG"),
    (38, "SMOOTH_MIN"),
    (39, "SMOOTH_MAX"),
    (40, "FLOORED_MODULO"),
];

const VECTOR_MATH_OPS: &[(i64, &str)] = &[
    (0, "ADD"),
    (1, "SUBTRACT"),
    (2, "MULTIPLY"),
    (3, "DIVIDE"),
    (4, "CROSS_PRODUCT"),
    (5, "PROJECT"),
    (6, "REFLECT"),
    (7, "DOT_PRODUCT"),
    (8, "DISTANCE"),
    (9, "LENGTH"),
    (10, "SCALE"),
    (11, "NORMALIZE"),
    (12, "SNAP"),
    (13, "FLOOR"),
    (14, "CEIL"),
    (15, "MODULO"),
    (16, "FRACTION"),
    (17, "ABSOLUTE"),
    (18, "MINIMUM"),
    (19, "MAXIMUM"),
    (20, "WRAP"),
    (21, "SINE"),
    (22, "COSINE"),
    (23, "TANGENT"),
    (24, "REFRACT"),
    (25, "FACEFORWARD"),
    (26, "MULTIPLY_ADD"),
    (27, "POWER"),
    (28, "SIGN"),
    (29, "ROUND"),
];

const BOOLEAN_OPS: &[(i64, &str)] =
    &[(0, "AND"), (1, "OR"), (2, "NOT"), (3, "NAND"), (4, "NOR"), (5, "XNOR"), (6, "XOR"), (7, "IMPLY"), (8, "NIMPLY")];

const COMPARE_OPS: &[(i64, &str)] = &[
    (0, "LESS_THAN"),
    (1, "LESS_EQUAL"),
    (2, "GREATER_THAN"),
    (3, "GREATER_EQUAL"),
    (4, "EQUAL"),
    (5, "NOT_EQUAL"),
    (6, "BRIGHTER"),
    (7, "DARKER"),
];

/// Socket data types used by Compare and Mix nodes.
const SOCKET_TYPES: &[(i64, &str)] = &[
    (0, "FLOAT"),
    (1, "VECTOR"),
    (2, "RGBA"),
    (3, "SHADER"),
    (4, "BOOLEAN"),
    (6, "INT"),
    (7, "STRING"),
    (14, "ROTATION"),
    (15, "MENU"),
    (16, "MATRIX"),
];

const BLEND_TYPES: &[(i64, &str)] = &[
    (0, "MIX"),
    (1, "ADD"),
    (2, "MULTIPLY"),
    (3, "SUBTRACT"),
    (4, "SCREEN"),
    (5, "DIVIDE"),
    (6, "DIFFERENCE"),
    (7, "DARKEN"),
    (8, "LIGHTEN"),
    (9, "OVERLAY"),
    (10, "DODGE"),
    (11, "BURN"),
    (12, "HUE"),
    (13, "SATURATION"),
    (14, "VALUE"),
    (15, "COLOR"),
    (16, "SOFT_LIGHT"),
    (17, "LINEAR_LIGHT"),
    (18, "EXCLUSION"),
];

const RAMP_INTERP: &[(i64, &str)] = &[(0, "LINEAR"), (1, "EASE"), (2, "B_SPLINE"), (3, "CARDINAL"), (4, "CONSTANT")];
const RAMP_MODES: &[(i64, &str)] = &[(0, "RGB"), (1, "HSV"), (2, "HSL")];
const MAP_RANGE_INTERP: &[(i64, &str)] = &[(0, "LINEAR"), (1, "STEPPED"), (2, "SMOOTHSTEP"), (3, "SMOOTHERSTEP")];
const IMAGE_INTERP: &[(i64, &str)] = &[(0, "Linear"), (1, "Closest"), (2, "Cubic"), (3, "Smart")];
const IMAGE_EXTENSION: &[(i64, &str)] = &[(0, "REPEAT"), (1, "EXTEND"), (2, "CLIP"), (3, "MIRROR")];
const IMAGE_PROJECTION: &[(i64, &str)] = &[(0, "FLAT"), (1, "BOX"), (2, "SPHERE"), (3, "TUBE")];

fn lookup(table: &[(i64, &str)], v: i64) -> String {
    table.iter().find(|(k, _)| *k == v).map(|(_, n)| n.to_string()).unwrap_or_else(|| v.to_string())
}

/// `EASE`, `stops 0:(0, 0, 0) 0.4:(1, 0.5, 0)`: what differs from a new color ramp.
fn ramp_settings(ramp: SRef<'_>) -> Vec<String> {
    let mut out = Vec::new();
    let interp = ramp.int("ipotype").unwrap_or(0);
    if interp != 0 {
        out.push(lookup(RAMP_INTERP, interp));
    }
    let mode = ramp.int("color_mode").unwrap_or(0);
    if mode != 0 {
        out.push(lookup(RAMP_MODES, mode));
    }
    let n = ramp.int("tot").unwrap_or(0).clamp(0, 32) as usize;
    let stops: Vec<String> = (0..n)
        .filter_map(|i| ramp.sub_at("data", i))
        .map(|s| {
            let f = |k: &str| s.float(k).unwrap_or(0.0);
            let (r, g, b, a) = (num(f("r")), num(f("g")), num(f("b")), f("a"));
            let alpha = if a == 1.0 { String::new() } else { format!(", {}", num(a)) };
            format!("{}:({r}, {g}, {b}{alpha})", num(f("pos")))
        })
        .collect();
    if stops != ["0:(0, 0, 0)", "1:(1, 1, 1)"] && !stops.is_empty() {
        out.push(format!("stops {}", stops.join(" ")));
    }
    out
}

/// Options that differ from a new node's, except the ones `node_settings` words itself.
/// An item that only one option of the node has is printed alone: `TexWave(RINGS)`.
fn other_settings(n: SRef<'_>, idname: &str, done: &[&str], out: &mut Vec<String>) {
    let Some(rows) = setting_table().get(idname) else { return };
    let storage = n.deref("storage");
    for Setting(name, field, default, how) in rows.iter().filter(|r| !done.contains(&r.0.as_str())) {
        let (at, field) = match field.strip_prefix("storage.") {
            Some(f) => (storage, f),
            None => (Some(n), field.as_str()),
        };
        let Some(at) = at else { continue };
        let owners = |word: &str| {
            let has = |r: &&Setting| r.3.as_object().is_some_and(|m| m.values().any(|v| v.as_str() == Some(word)));
            rows.iter().filter(has).count()
        };
        match how {
            Value::Object(items) => {
                let item = at.int(field).and_then(|v| items.get(&v.to_string())).and_then(Value::as_str);
                match item {
                    Some(i) if default.as_str() == Some(i) => {}
                    Some(i) if owners(i) == 1 => out.push(i.to_string()),
                    Some(i) => out.push(format!("{name}={i}")),
                    None => {}
                }
            }
            Value::Number(mask) => {
                let (Some(v), Some(mask)) = (at.int(field), mask.as_i64()) else { continue };
                let on = (v & mask.abs() != 0) == (mask > 0);
                if default.as_bool() != Some(on) {
                    out.push(if on { name.clone() } else { format!("{name}=false") });
                }
            }
            _ => match default {
                Value::String(d) => {
                    if let Some(v) = at.string(field).filter(|v| v != d) {
                        out.push(format!("{name}={v:?}"));
                    }
                }
                Value::Array(_) => {
                    let Some(v) = at.floats(field) else { continue };
                    if !same_value(&serde_json::json!(v), default) {
                        out.push(format!("{name}=({})", v.iter().map(|x| num_fine(*x)).collect::<Vec<_>>().join(", ")));
                    }
                }
                _ => {
                    let Some(v) = at.float(field).or_else(|| at.int(field).map(|v| v as f64)) else { continue };
                    if default.as_f64().is_some_and(|d| !close(v, d)) {
                        out.push(format!("{name}={}", num_fine(v)));
                    }
                }
            },
        }
    }
}

/// Settings that change what a node does and are not sockets.
fn node_settings(n: SRef<'_>, idname: &str) -> Vec<String> {
    let c1 = n.int("custom1").unwrap_or(0);
    let c2 = n.int("custom2").unwrap_or(0);
    let storage = n.deref("storage");
    let st = |field: &str| storage.and_then(|s| s.int(field));
    let st_str = |field: &str| storage.and_then(|s| s.string(field)).filter(|s| !s.is_empty());
    let mut out = Vec::new();
    let done: &[&str] = match idname {
        "ShaderNodeMath" | "CompositorNodeMath" | "TextureNodeMath" => {
            out.push(lookup(MATH_OPS, c1));
            if c2 & 1 != 0 {
                out.push("clamp".into());
            }
            &["operation", "use_clamp"]
        }
        "ShaderNodeVectorMath" => {
            out.push(lookup(VECTOR_MATH_OPS, c1));
            &["operation"]
        }
        "FunctionNodeBooleanMath" => {
            out.push(lookup(BOOLEAN_OPS, c1));
            &["operation"]
        }
        "FunctionNodeCompare" => {
            if let Some(dt) = st("data_type") {
                out.push(lookup(SOCKET_TYPES, dt));
            }
            if let Some(op) = st("operation") {
                out.push(lookup(COMPARE_OPS, op));
            }
            &["data_type", "operation"]
        }
        "ShaderNodeMix" => {
            let dt = st("data_type").unwrap_or(0);
            out.push(lookup(SOCKET_TYPES, dt));
            if dt == 2 {
                out.push(lookup(BLEND_TYPES, st("blend_type").unwrap_or(0)));
            }
            if st("clamp_result").unwrap_or(0) != 0 {
                out.push("clamp result".into());
            }
            &["data_type", "blend_type", "clamp_result"]
        }
        "ShaderNodeMixRGB" | "CompositorNodeMixRGB" | "TextureNodeMixRGB" => {
            out.push(lookup(BLEND_TYPES, c1));
            &["blend_type"]
        }
        "ShaderNodeMapRange" => {
            if st("data_type") == Some(48) {
                out.push("VECTOR".into());
            }
            let interp = st("interpolation_type").unwrap_or(0);
            if interp != 0 {
                out.push(lookup(MAP_RANGE_INTERP, interp));
            }
            &["data_type", "interpolation_type"]
        }
        "ShaderNodeTexImage" | "ShaderNodeTexEnvironment" => {
            let interp = st("interpolation").unwrap_or(0);
            if interp != 0 {
                out.push(lookup(IMAGE_INTERP, interp));
            }
            let ext = st("extension").unwrap_or(0);
            if ext != 0 && idname == "ShaderNodeTexImage" {
                out.push(lookup(IMAGE_EXTENSION, ext));
            }
            let proj = st("projection").unwrap_or(0);
            if proj != 0 && idname == "ShaderNodeTexImage" {
                out.push(lookup(IMAGE_PROJECTION, proj));
            }
            if idname == "ShaderNodeTexImage" {
                &["interpolation", "extension", "projection"]
            } else {
                &["interpolation"]
            }
        }
        "ShaderNodeValToRGB" | "CompositorNodeValToRGB" | "TextureNodeValToRGB" => {
            if let Some(ramp) = storage {
                out.extend(ramp_settings(ramp));
            }
            &[]
        }
        "ShaderNodeAttribute" => {
            if let Some(name) = st_str("name") {
                out.push(format!("{name:?}"));
            }
            &["attribute_name"]
        }
        "ShaderNodeUVMap" | "ShaderNodeNormalMap" | "ShaderNodeTangent" => {
            if let Some(uv) = st_str("uv_map") {
                out.push(format!("uv {uv:?}"));
            }
            &["uv_map"]
        }
        "ShaderNodeVertexColor" => {
            if let Some(l) = st_str("layer_name") {
                out.push(format!("{l:?}"));
            }
            &["layer_name"]
        }
        _ => &[],
    };
    other_settings(n, idname, done, &mut out);
    out
}

/// Display keys for a node's sockets: the name, or `name[i]` when several
/// available sockets share it (`i` as in Python's `node.inputs[i]`).
fn socket_keys(socks: &[SRef<'_>]) -> Vec<String> {
    let names: Vec<String> = socks.iter().map(|s| s.string("name").unwrap_or_default()).collect();
    let avail: Vec<bool> = socks.iter().map(|s| s.int("flag").unwrap_or(0) & SOCK_UNAVAIL == 0).collect();
    (0..socks.len())
        .map(|i| {
            let shared = avail[i] && (0..socks.len()).filter(|&j| avail[j] && names[j] == names[i]).count() > 1;
            if shared {
                format!("{}[{i}]", names[i])
            } else {
                names[i].clone()
            }
        })
        .collect()
}

fn is_group_node(idname: &str) -> bool {
    idname.ends_with("NodeGroup") || idname == "NodeCustomGroup"
}

/// Read a node tree. Values equal to defaults are dropped unless
/// `keep_defaults`; reroute nodes are dropped and links through them are
/// joined, so `Roughness<-Math.Value` reads through any reroutes.
pub fn tree_info_with(tree: SRef<'_>, keep_defaults: bool) -> TreeInfo {
    let idname = tree.string("idname").unwrap_or_default();
    let nodes = tree.list("nodes");
    let mut node_names: HashMap<u64, String> = HashMap::new();
    let mut sock_keys: HashMap<u64, String> = HashMap::new();
    let mut reroutes: HashSet<String> = HashSet::new();
    for n in &nodes {
        let name = n.string("name").unwrap_or_default();
        if n.string("idname").as_deref() == Some("NodeReroute") {
            reroutes.insert(name.clone());
        }
        node_names.insert(n.addr(), name);
        for list in ["inputs", "outputs"] {
            let socks = n.list(list);
            for (s, key) in socks.iter().zip(socket_keys(&socks)) {
                sock_keys.insert(s.addr(), key);
            }
        }
    }

    let lookup = |map: &HashMap<u64, String>, p: u64| map.get(&p).cloned().unwrap_or_else(|| "?".into());
    let mut raw = Vec::new();
    let mut linked_inputs: HashSet<u64> = HashSet::new();
    for l in tree.list("links") {
        linked_inputs.insert(l.ptr("tosock"));
        raw.push(LinkInfo {
            from_node: lookup(&node_names, l.ptr("fromnode")),
            from_socket: lookup(&sock_keys, l.ptr("fromsock")),
            to_node: lookup(&node_names, l.ptr("tonode")),
            to_socket: lookup(&sock_keys, l.ptr("tosock")),
            muted: l.int("flag").unwrap_or(0) & NODE_LINK_MUTED != 0,
        });
    }
    let into_reroute: HashMap<&str, &LinkInfo> =
        raw.iter().filter(|l| reroutes.contains(&l.to_node)).map(|l| (l.to_node.as_str(), l)).collect();
    let mut links = Vec::new();
    for l in raw.iter().filter(|l| !reroutes.contains(&l.to_node)) {
        let mut link = l.clone();
        for _ in 0..64 {
            let Some(src) =
                reroutes.contains(&link.from_node).then(|| into_reroute.get(link.from_node.as_str())).flatten()
            else {
                break;
            };
            link.from_node = src.from_node.clone();
            link.from_socket = src.from_socket.clone();
            link.muted |= src.muted;
        }
        links.push(link);
    }

    let mut out_nodes = Vec::new();
    for n in &nodes {
        let node_idname = n.string("idname").unwrap_or_default();
        if node_idname == "NodeReroute" {
            continue;
        }
        let group_defaults: HashMap<String, SocketDecl> = if is_group_node(&node_idname) {
            n.deref("id").map(input_decls).unwrap_or_default()
        } else {
            HashMap::new()
        };
        let mut inputs = Map::new();
        for s in n.list("inputs") {
            let flag = s.int("flag").unwrap_or(0);
            if flag & (SOCK_UNAVAIL | SOCK_HIDDEN | SOCK_HIDE_VALUE) != 0 || linked_inputs.contains(&s.addr()) {
                continue;
            }
            let Some(v) = socket_value(s) else { continue };
            let ident = s.string("identifier").unwrap_or_default();
            // Menu values are stored as numbers; show and compare them by item name.
            let menu: Option<MenuItems> = match group_defaults.get(&ident) {
                Some(d) => Some(d.menu.clone()).filter(|m| !m.is_empty()),
                None if v.is_i64() => node_input_menu(*n, &node_idname, &ident, &mut Memo::new()),
                None => None,
            };
            let named = |x: Value| match &menu {
                Some(m) => menu_value(x, m),
                None => x,
            };
            let v = named(v);
            if !keep_defaults {
                let default = builtin_default(&node_idname, &ident)
                    .cloned()
                    .map(named)
                    .or_else(|| group_defaults.get(&ident).and_then(|d| d.default.clone()));
                if default.is_some_and(|d| same_value(&v, &d)) {
                    continue;
                }
            }
            let key = sock_keys.get(&s.addr()).cloned().unwrap_or(ident);
            inputs.entry(key).or_insert(v);
        }
        let flag = n.int("flag").unwrap_or(0);
        out_nodes.push(NodeInfo {
            name: n.string("name").unwrap_or_default(),
            settings: node_settings(*n, &node_idname),
            label: n.string("label").filter(|l| !l.is_empty()),
            uses: n.deref("id").and_then(|id| id.id_name()),
            muted: flag & NODE_MUTED != 0,
            active_output: flag & NODE_DO_OUTPUT != 0 && node_idname.contains("Output"),
            idname: node_idname,
            inputs,
        });
    }
    let (ins, outs) = interface(tree);
    TreeInfo { kind: tree_kind(&idname), nodes: out_nodes, links, inputs: ins, outputs: outs }
}

/// [`tree_info_with`] without default values.
pub fn tree_info(tree: SRef<'_>) -> TreeInfo {
    tree_info_with(tree, false)
}

/// Short type name: `ShaderNodeBsdfPrincipled` -> `BsdfPrincipled`.
pub fn short_idname(idname: &str) -> &str {
    for prefix in ["ShaderNode", "GeometryNode", "CompositorNode", "FunctionNode", "TextureNode", "Node"] {
        if let Some(rest) = idname.strip_prefix(prefix) {
            if !rest.is_empty() {
                return rest;
            }
        }
    }
    idname
}

// ------------------------------------------------------------------ text

/// `0.8` / `(0.8, 0.1, 0.1)` (alpha dropped when 1) / `"text"` / `true`.
pub fn value_text(v: &Value) -> String {
    match v {
        Value::Array(a) => {
            let mut f: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
            if f.len() != a.len() {
                return crate::props::short(v);
            }
            if f.len() == 4 && (f[3] - 1.0).abs() < 1e-6 {
                f.pop();
            }
            format!("({})", f.iter().map(|&x| num_fine(x)).collect::<Vec<_>>().join(", "))
        }
        Value::Number(n) => n.as_f64().map(num_fine).unwrap_or_else(|| n.to_string()),
        other => crate::props::short(other),
    }
}

/// `Math(MULTIPLY)`, `TexImage[wood]`, `Group[Scatter]`.
pub fn node_kind_text(n: &NodeInfo) -> String {
    let mut s = short_idname(&n.idname).to_string();
    if !n.settings.is_empty() {
        s.push_str(&format!("({})", n.settings.join(" ")));
    }
    if let Some(u) = &n.uses {
        s.push_str(&format!("[{}]", q(u)));
    }
    if n.muted {
        s.push_str(" (muted)");
    }
    s
}

/// A socket key for display: `q(name)`, keeping a `[i]` index suffix unquoted.
fn key_text(key: &str) -> String {
    if let Some((base, idx)) = key.strip_suffix(']').and_then(|k| k.rsplit_once('[')) {
        if !idx.is_empty() && idx.bytes().all(|b| b.is_ascii_digit()) {
            return format!("{}[{idx}]", q(base));
        }
    }
    q(key)
}

/// Inputs of one node: linked ones as `Socket<-Node.Out`, others as values.
pub fn node_inputs_text(t: &TreeInfo, n: &NodeInfo) -> Vec<String> {
    let mut out = Vec::new();
    for l in t.links.iter().filter(|l| l.to_node == n.name) {
        let mut s = format!("{}<-{}.{}", key_text(&l.to_socket), q(&l.from_node), key_text(&l.from_socket));
        if l.muted {
            s.push_str(" (muted)");
        }
        out.push(s);
    }
    for (k, v) in &n.inputs {
        out.push(format!("{}={}", key_text(k), value_text(v)));
    }
    out
}

/// Inputs worth showing in a one-line material summary.
fn key_inputs(t: &TreeInfo, n: &NodeInfo) -> Vec<String> {
    let all = node_inputs_text(t, n);
    if n.idname != "ShaderNodeBsdfPrincipled" {
        return all;
    }
    // Principled has ~30 inputs; keep the ones that define the look.
    const KEY: &[&str] = &[
        "Base Color",
        "Metallic",
        "Roughness",
        "Alpha",
        "Normal",
        "Emission Color",
        "Emission Strength",
        "Transmission Weight",
        "Coat Weight",
        "Subsurface Weight",
        "Sheen Weight",
        "IOR",
    ];
    let total = all.len();
    let kept: Vec<String> = all
        .into_iter()
        .filter(|s| {
            let name = s.split(['=', '<']).next().unwrap_or("").trim_matches('"');
            KEY.contains(&name)
        })
        .collect();
    let mut kept = kept;
    if kept.len() < total {
        kept.push(format!("+{} more", total - kept.len()));
    }
    kept
}

/// One-line digest of a material/world tree: the shader feeding the active
/// output, plus images and groups used.
pub fn shader_digest(t: &TreeInfo) -> String {
    let mut parts = Vec::new();
    let is_out = |n: &&NodeInfo| n.idname == "ShaderNodeOutputMaterial" || n.idname == "ShaderNodeOutputWorld";
    let output = t.nodes.iter().filter(is_out).find(|n| n.active_output).or_else(|| t.nodes.iter().find(is_out));
    let by_name: HashMap<&str, &NodeInfo> = t.nodes.iter().map(|n| (n.name.as_str(), n)).collect();
    if let Some(out) = output {
        for sock in ["Surface", "Volume", "Displacement"] {
            let Some(l) = t.links.iter().find(|l| l.to_node == out.name && l.to_socket == sock && !l.muted) else {
                continue;
            };
            let Some(mut src) = by_name.get(l.from_node.as_str()) else { continue };
            // Of a mix the main shader says the most.
            let mut others = String::new();
            if src.idname == "ShaderNodeMixShader" {
                let into = |l: &&LinkInfo| l.to_node == src.name && l.to_socket.starts_with("Shader");
                let mut mixed: Vec<&&NodeInfo> =
                    t.links.iter().filter(into).filter_map(|l| by_name.get(l.from_node.as_str())).collect();
                if let Some(i) = mixed.iter().position(|n| n.idname == "ShaderNodeBsdfPrincipled") {
                    src = mixed.remove(i);
                    others = mixed.iter().map(|n| format!(" mixed with {}", node_kind_text(n))).collect();
                }
            }
            let ins = key_inputs(t, src);
            let mut s = node_kind_text(src);
            // A material that blendpeek made from one word, such as `wood`.
            let paint = by_name.get("Paint").filter(|p| by_name.contains_key("Along") && p.label.is_some());
            if let Some((p, word)) = paint.and_then(|p| Some((p, p.label.as_ref()?))) {
                let color = key_inputs(t, p).into_iter().find(|i| i.starts_with("Color="));
                let plain = ins.iter().filter(|i| !i.contains("<-") && !i.starts_with('+'));
                let says: Vec<String> = color.into_iter().chain(plain.cloned()).collect();
                s = format!("{word}{{{}}}", says.join(", "));
            } else if !ins.is_empty() {
                s.push_str(&format!("{{{}}}", ins.join(", ")));
            }
            if paint.is_none() {
                s.push_str(&others);
            }
            parts.push(if sock == "Surface" { s } else { format!("{} {}", sock.to_lowercase(), s) });
        }
        if parts.is_empty() {
            parts.push("output not connected".into());
        }
    } else if !t.nodes.is_empty() {
        parts.push("no output node".into());
    }
    let images: Vec<String> = t
        .nodes
        .iter()
        .filter(|n| n.idname.contains("TexImage") || n.idname.contains("TexEnvironment"))
        .filter_map(|n| n.uses.as_ref().map(|u| q(u)))
        .collect();
    if !images.is_empty() {
        parts.push(format!("images {}", dedup(images).join(", ")));
    }
    let groups: Vec<String> =
        t.nodes.iter().filter(|n| is_group_node(&n.idname)).filter_map(|n| n.uses.as_ref().map(|u| q(u))).collect();
    if !groups.is_empty() {
        parts.push(format!("groups {}", dedup(groups).join(", ")));
    }
    let muted = t.nodes.iter().filter(|n| n.muted).count();
    if muted > 0 {
        parts.push(format!("{muted} muted"));
    }
    parts.push(format!("{} nodes", t.nodes.iter().filter(|n| !is_layout(n)).count()));
    parts.join("; ")
}

/// Frames and reroutes only arrange a tree; they compute nothing.
pub fn is_layout(n: &NodeInfo) -> bool {
    matches!(n.idname.as_str(), "NodeFrame" | "NodeReroute")
}

fn dedup(v: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    v.into_iter().filter(|x| seen.insert(x.clone())).collect()
}

/// Node types with counts, e.g. `SetPosition, Math(MULTIPLY) x3`.
pub fn type_census(t: &TreeInfo, max: usize) -> String {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for n in t.nodes.iter().filter(|n| !is_layout(n)) {
        if matches!(n.idname.as_str(), "NodeGroupInput" | "NodeGroupOutput") {
            continue;
        }
        let k = node_kind_text(n);
        if !counts.contains_key(&k) {
            order.push(k.clone());
        }
        *counts.entry(k).or_default() += 1;
    }
    let total = order.len();
    let mut parts: Vec<String> = order
        .into_iter()
        .take(max)
        .map(|k| match counts[&k] {
            1 => k,
            c => format!("{k} x{c}"),
        })
        .collect();
    if total > max {
        parts.push(format!("+{} more types", total - max));
    }
    parts.join(", ")
}

/// Full multi-line listing of a tree: one line per node with its inputs.
pub fn tree_text(t: &TreeInfo, indent: &str) -> String {
    let mut o = String::new();
    if !t.inputs.is_empty() || !t.outputs.is_empty() {
        let ins = decl_list(&t.inputs, usize::MAX, |s| socket_decl_text(s, true));
        let outs = decl_list(&t.outputs, usize::MAX, |s| socket_decl_text(s, false));
        o.push_str(&format!("{indent}interface: in [{ins}] out [{outs}]\n"));
    }
    for n in &t.nodes {
        let mut line = format!("{indent}{}: {}", q(&n.name), node_kind_text(n));
        if let Some(l) = &n.label {
            line.push_str(&format!(" {l:?}"));
        }
        if n.active_output {
            line.push_str(" (active)");
        }
        let ins = node_inputs_text(t, n);
        if !ins.is_empty() {
            line.push_str(" | ");
            line.push_str(&ins.join(", "));
        }
        o.push_str(&line);
        o.push('\n');
    }
    // Links are listed on their target node; also list links whose target
    // node is unknown so nothing is silently dropped.
    let names: HashSet<&str> = t.nodes.iter().map(|n| n.name.as_str()).collect();
    for l in &t.links {
        if !names.contains(l.to_node.as_str()) {
            o.push_str(&format!("{indent}link {}\n", l.text()));
        }
    }
    o
}

/// A socket's name, or `toggle` for the boolean in the header of the panel it is named after.
pub fn decl_name(s: &SocketDecl) -> String {
    if s.panel_toggle && s.panel.last() == Some(&s.name) {
        "toggle".into()
    } else {
        q(&s.name)
    }
}

/// Interface sockets as a list, panels as `Panel{...}`; at most `cap` sockets.
pub fn decl_list(decls: &[SocketDecl], cap: usize, item: impl Fn(&SocketDecl) -> String) -> String {
    let mut out = String::new();
    let mut open: Vec<&str> = Vec::new();
    let mut sep = false;
    for d in decls.iter().take(cap) {
        let common = open.iter().zip(&d.panel).take_while(|(a, b)| **a == b.as_str()).count();
        while open.len() > common {
            out.push('}');
            open.pop();
            sep = true;
        }
        for p in &d.panel[common..] {
            if sep {
                out.push_str(", ");
            }
            out.push_str(&q(p));
            out.push('{');
            open.push(p);
            sep = false;
        }
        if sep {
            out.push_str(", ");
        }
        out.push_str(&item(d));
        sep = true;
    }
    for _ in &open {
        out.push('}');
    }
    if decls.len() > cap {
        let _ = write!(out, "{}+{} more", if out.is_empty() { "" } else { ", " }, decls.len() - cap);
    }
    out
}

fn socket_decl_text(s: &SocketDecl, with_default: bool) -> String {
    let ty = s.socket_type.strip_prefix("NodeSocket").unwrap_or(&s.socket_type);
    let mut out = if ty.is_empty() { decl_name(s) } else { format!("{}:{}", decl_name(s), ty) };
    if let Some(d) = s.default.as_ref().filter(|_| with_default) {
        out.push_str(&format!("={}", value_text(d)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn short_names() {
        assert_eq!(short_idname("ShaderNodeBsdfPrincipled"), "BsdfPrincipled");
        assert_eq!(short_idname("GeometryNodeSetPosition"), "SetPosition");
        assert_eq!(short_idname("NodeFrame"), "Frame");
        assert_eq!(lookup(MATH_OPS, 2), "MULTIPLY");
        assert_eq!(lookup(MATH_OPS, 999), "999");
    }

    #[test]
    fn defaults_table() {
        let base = builtin_default("ShaderNodeBsdfPrincipled", "Base Color").expect("Principled in table");
        assert!(same_value(&json!([0.8, 0.8, 0.8, 1.0]), base));
        assert!(!same_value(&json!([0.8, 0.0, 0.0, 1.0]), base));
        assert!(same_value(&json!(0.5), builtin_default("ShaderNodeMath", "Value_001").unwrap()));
        assert_eq!(menu_item("CompositorNodeGlare", "Type", 2), Some("Streaks"));
        assert_eq!(menu_item("CompositorNodeGlare", "Type", 99), None);
    }

    #[test]
    fn value_comparison() {
        assert!(same_value(&json!(0.30000001192092896), &json!(0.3)));
        assert!(same_value(&json!(true), &json!(1)));
        assert!(same_value(&json!([0.0, 0.0, 0.0]), &json!(0.0)));
        assert!(!same_value(&json!([0.0, 1.0, 0.0]), &json!(0.0)));
        assert!(!same_value(&json!([1.0, 2.0]), &json!([1.0, 2.0, 3.0])));
        assert!(!same_value(&json!("a"), &json!(0)));
        assert_eq!(value_text(&json!([0.8, 0.05, 0.05, 1.0])), "(0.8, 0.05, 0.05)");
        assert_eq!(key_text("Value[1]"), "Value[1]");
        assert_eq!(key_text("A, B[2]"), "\"A, B\"[2]");
        assert_eq!(key_text("Odd[x]"), "\"Odd[x]\"");
    }
}
