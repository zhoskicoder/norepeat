# Dumps the default input values of every built-in node type, and the items of
# their menu sockets, so blendpeek can print only the values a user changed and
# show menu values by name.
#
#   blender -b --factory-startup --python tools/gen_node_defaults.py -- src/node_defaults.json
#
# Output:
#   {"defaults": {"<node idname>": {"<socket identifier>": value, ...}, ...},
#    "menus":    {"<node idname>": {"<socket identifier>": {"<int>": "<item>", ...}}}}
import ctypes
import json
import re
import sys

import bpy

out_path = sys.argv[sys.argv.index("--") + 1]
TREE_TYPES = ["ShaderNodeTree", "GeometryNodeTree", "CompositorNodeTree", "TextureNodeTree"]
trees = {t: bpy.data.node_groups.new("defaults_" + t, t) for t in TREE_TYPES}

# Python exposes a menu socket's value only as an item name. Its stored integer
# is read from memory: bNodeSocket.default_value (offset from the file's own
# SDNA, `blendpeek dna file.blend bNodeSocket`) -> bNodeSocketValueMenu.value.
DEFAULT_VALUE_OFFSET = 240


def menu_int(sock):
    ptr = ctypes.c_void_p.from_address(sock.as_pointer() + DEFAULT_VALUE_OFFSET).value
    return ctypes.c_int.from_address(ptr).value if ptr else None


def menu_names(sock):
    """Valid items, taken from the error that an invalid assignment raises."""
    try:
        sock.default_value = "\x01"
    except TypeError as e:
        m = re.search(r"not found in \((.*)\)", str(e))
        if m:
            return re.findall(r"'((?:[^'\\]|\\.)*)'", m.group(1))
    return []


def menu_items(sock):
    default = sock.default_value
    items = {}
    for name in menu_names(sock):
        sock.default_value = name
        items[menu_int(sock)] = name
    sock.default_value = default
    return items


def node_classes():
    # Built-in node types are RNA types, not Python subclasses of Node.
    for name in dir(bpy.types):
        cls = getattr(bpy.types, name, None)
        if isinstance(cls, type) and issubclass(cls, bpy.types.Node) and cls is not bpy.types.Node:
            yield getattr(cls, "bl_idname", "") or name


def plain(value):
    if isinstance(value, bool):
        return value
    if isinstance(value, int):
        return value
    if isinstance(value, float):
        return round(value, 6)
    if isinstance(value, str):
        return value
    try:
        items = list(value)
    except TypeError:
        return None
    if items and all(isinstance(x, (int, float)) and not isinstance(x, bool) for x in items):
        return [round(float(x), 6) for x in items]
    return None  # matrices, IDs and other values blendpeek compares differently


def home_trees(idname):
    """Tree types to try, the node's own first: a few nodes (Switch, Index
    Switch, Menu Switch) start with a different data type in other trees."""
    prefix = {"ShaderNode": "ShaderNodeTree", "GeometryNode": "GeometryNodeTree", "FunctionNode": "GeometryNodeTree",
              "CompositorNode": "CompositorNodeTree", "TextureNode": "TextureNodeTree"}
    home = next((t for p, t in prefix.items() if idname.startswith(p)), None)
    return sorted(trees.values(), key=lambda tree: tree.bl_idname != home)


defaults, menus = {}, {}
menus_ok = True
for idname in sorted(set(node_classes())):
    for tree in home_trees(idname):
        try:
            node = tree.nodes.new(idname)
        except Exception:
            continue
        values, node_menus = {}, {}
        for sock in node.inputs:
            if sock.type == "MENU" and menus_ok:
                current = sock.default_value
                value = menu_int(sock)
                items = menu_items(sock)
                if not items or items.get(value) != current or len(set(items.values())) != len(items):
                    print("MENU_CHECK_FAILED", idname, sock.identifier, current, value, items)
                    menus_ok = False
                    continue
                values[sock.identifier] = value
                node_menus[sock.identifier] = {str(k): v for k, v in sorted(items.items())}
                continue
            if sock.type in {"MENU", "OBJECT", "IMAGE", "COLLECTION", "MATERIAL", "TEXTURE"}:
                continue
            if not hasattr(sock, "default_value"):
                continue
            v = plain(sock.default_value)
            if v is not None:
                values[sock.identifier] = v
        tree.nodes.remove(node)
        if values:
            defaults[idname] = values
        if node_menus:
            menus[idname] = node_menus
        break

if not menus_ok:
    menus = {}  # the offset does not match this Blender build: no menu names

with open(out_path, "w", encoding="utf-8") as f:
    json.dump({"defaults": defaults, "menus": menus}, f, separators=(",", ":"), sort_keys=True)
print("NODE_DEFAULTS", len(defaults), "node types,", sum(len(m) for m in menus.values()), "menus ->", out_path)
