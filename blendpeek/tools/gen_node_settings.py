# Finds where a .blend file stores each option of each built-in node type
# (`operation`, `wave_type`, `use_clamp`, ...), so blendpeek can print them.
# Every option is set on its own node, and `blendpeek show` tells which stored
# field changed.
#
#   cargo build
#   blender -b --factory-startup --python tools/gen_node_settings.py -- target/debug/blendpeek src/node_settings.json
#
# Output, per node idname, a list in the order Blender lists the options:
#   ["<option>", "<field>", default, {"<int>": "<item>", ...}]   an enum
#   ["<option>", "<field>", default, <bit mask>]                 on/off; a negative mask means a set bit is off
#   ["<option>", "<field>", default]                             a number or a string
import json
import os
import subprocess
import sys
import tempfile

import bpy

peek, out_path = sys.argv[sys.argv.index("--") + 1:]
TREE_TYPES = ["ShaderNodeTree", "GeometryNodeTree", "CompositorNodeTree", "TextureNodeTree"]
BASE = {p.identifier for p in bpy.types.Node.bl_rna.properties}
SKIP = {"is_active_output", "pair_with_output"}


def node_classes():
    for name in dir(bpy.types):
        cls = getattr(bpy.types, name, None)
        if isinstance(cls, type) and issubclass(cls, bpy.types.Node) and cls is not bpy.types.Node:
            yield getattr(cls, "bl_idname", "") or name


def tree_types(idname):
    prefix = {"ShaderNode": "ShaderNodeTree", "GeometryNode": "GeometryNodeTree", "FunctionNode": "GeometryNodeTree",
              "CompositorNode": "CompositorNodeTree", "TextureNode": "TextureNodeTree"}
    home = next((t for p, t in prefix.items() if idname.startswith(p)), None)
    return sorted(TREE_TYPES, key=lambda t: t != home)


def new_tree(idname, n):
    """A tree that accepts the node type, or None."""
    for t in tree_types(idname):
        tree = bpy.data.node_groups.new("T%d" % n, t)
        try:
            tree.nodes.remove(tree.nodes.new(idname))
            return tree
        except Exception:
            bpy.data.node_groups.remove(tree)
    return None


def plain(v):
    return v if isinstance(v, (bool, int, float, str)) else [float(x) for x in v]


def variants(node, p):
    """Values to try for one option."""
    now = getattr(node, p.identifier)
    if p.type == "ENUM":
        if p.is_enum_flag:
            return []
        items = p.enum_items_static or p.enum_items
        return list(dict.fromkeys(e.identifier for e in items if e.identifier))
    if p.type == "BOOLEAN":
        return [] if p.is_array else [False, True]
    if p.type == "INT" and not p.is_array:
        return [v for v in (p.hard_min, p.hard_min + 1, now + 1, now + 2) if p.hard_min <= v <= p.hard_max and v != now][:2]
    if p.type == "FLOAT" and p.is_array:
        return [[0.25 + 0.125 * i for i in range(p.array_length)], [0.75 - 0.125 * i for i in range(p.array_length)]]
    if p.type == "FLOAT":
        lo, hi = max(p.hard_min, now - 8), min(p.hard_max, now + 8)
        return [lo + (hi - lo) * k for k in (0.25, 0.625)]
    return ["zq", "zqx"] if p.type == "STRING" else []


plans = {}
for n, idname in enumerate(sorted(set(node_classes()))):
    tree = new_tree(idname, n)
    if tree is None:
        continue
    base = tree.nodes.new(idname)
    base.name = "base"
    tree.use_fake_user = True
    opts = []
    for p in base.bl_rna.properties:
        if p.identifier in BASE or p.identifier in SKIP or p.is_readonly or p.identifier.startswith(("active_", "inspection_")):
            continue
        try:
            values = variants(base, p)
        except Exception:
            continue
        made = []
        for v in values:
            node = tree.nodes.new(idname)
            try:
                setattr(node, p.identifier, v)
                stored = plain(getattr(node, p.identifier))
            except Exception:
                tree.nodes.remove(node)
                continue
            if p.type in ("ENUM", "BOOLEAN", "STRING") and stored != v:
                tree.nodes.remove(node)
                continue
            node.name = "%s|%d" % (p.identifier, len(made))
            made.append(stored)
        if made:
            opts.append((p.identifier, p.type, plain(getattr(base, p.identifier)), made))
    if opts:
        plans[idname] = (tree.name, opts)

path = os.path.join(tempfile.mkdtemp(), "settings.blend")
bpy.ops.wm.save_as_mainfile(filepath=path, compress=False)


def stored_fields(tree):
    """Node name -> {field path: value}, for the fields that can hold options."""
    raw = subprocess.run([peek, "show", path, "nodegroup:" + tree, "nodes", "-d", "2", "--all", "--json"], capture_output=True, check=True)
    nodes = {}
    for key, v in json.loads(raw.stdout).items():
        i, dot, field = key[len("nodes["):].partition("].")
        if dot:
            nodes.setdefault(i, {})[field] = v
    keep = lambda f: f.startswith(("custom", "storage.")) and "[" not in f
    return {f["name"]: {k: v for k, v in f.items() if keep(k)} for f in nodes.values()}


def same(a, b):
    if isinstance(a, list) and isinstance(b, list):
        return len(a) == len(b) and all(map(same, a, b))
    return abs(a - b) <= 1e-5 * max(abs(a), abs(b), 1) if isinstance(a, float) and type(b) in (int, float) else a == b


table, lost = {}, []
for idname, (tree, opts) in plans.items():
    nodes = stored_fields(tree)
    rows = []
    for prop, kind, default, values in opts:
        seen = [nodes["%s|%d" % (prop, i)] for i in range(len(values))]
        found = None
        for f in nodes["base"]:
            got = [s.get(f) for s in seen]
            if kind == "ENUM":
                if all(type(g) is int for g in got) and len(set(got)) == len(got) and len(got) > 1:
                    found = [prop, f, default, {str(g): v for g, v in zip(got, values)}]
            elif kind == "BOOLEAN":
                if len(got) == 2 and all(type(g) is int for g in got) and got[0] != got[1]:
                    mask = got[0] ^ got[1]
                    if mask & (mask - 1) == 0:
                        found = [prop, f, default, mask if got[1] & mask else -mask]
            elif all(g is not None and type(g) in (type(v), int) and same(v, g) for g, v in zip(got, values)):
                short = [round(x, 6) for x in default] if isinstance(default, list) else default
                found = [prop, f, round(short, 6) if isinstance(short, float) else short]
            if found:
                break
        if found:
            rows.append(found)
        else:
            lost.append("%s.%s" % (idname, prop))
    if rows:
        table[idname] = rows

# Check: the default node must read back as its own defaults.
for idname, rows in table.items():
    base = stored_fields(plans[idname][0])["base"]
    for row in rows:
        v = base[row[1]]
        if len(row) == 4 and isinstance(row[3], dict):
            v = row[3].get(str(v))
        elif len(row) == 4:
            v = bool(v & abs(row[3])) == (row[3] > 0)
        if v is not None and not same(row[2], v):
            print("DEFAULT_CHECK_FAILED", idname, row, v)

with open(out_path, "w", encoding="utf-8", newline="\n") as f:
    json.dump(table, f, separators=(",", ":"), sort_keys=True)
print("NODE_SETTINGS", sum(map(len, table.values())), "options of", len(table), "node types ->", out_path)
print("NOT_FOUND", len(lost), " ".join(lost))
