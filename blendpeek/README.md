# blendpeek

Read Blender `.blend` files as short text, and build them from short text.

`blendpeek` is a small command-line tool that prints a compact, plain-text summary of a `.blend` file: scenes, the collection tree, objects with their modifiers and materials, node graphs, images, linked libraries, animation and missing files. The output is sized for an AI coding agent's context window. People can use it too, in code review or in `git diff`. Reading needs no Blender.

It also works the other way: [`blendpeek build`](#build) turns a scene written in the same style into a `.blend` or `.glb`, using an installed Blender.

```text
$ blendpeek scene.blend
scene.blend: Blender 5.3, 621.3 KB
contains: 2 scenes, 1 library, 10 objects, 2 collections, 4 meshes, 1 light, 1 camera, 1 material, 1 node group, 1 image, 1 action, 1 text

scene Alt: frames 1-48 @24fps, 1920x1080, EEVEE 64 samples, no camera
  Scene Collection/ (empty)

scene Main (active): frames 1-120 @24fps, 1280x720, EEVEE 64 samples, camera Camera
  Scene Collection/
    Hero: mesh Cube 8v 6f 12tris, size 2x2x2, at (0, 0, 3) | mods Subdivision(levels 2), Bevel(width 0.1, segments 1) | mats RedPaint | action HeroAction
    Ground: mesh Plane 4v 1f 2tris, size 10x10x0 | mods GeoNodes(GeometryNodes, -> nodegroup:Scatter)
    Camera: camera 50mm, at (7, -7, 5)
    Sun: light sun strength 3, at (4, 4, 8)
    Target: empty, at (0, 0, 4)
    Tree: linked from lib.blend
    ForestInst: empty instancing Forest, at (-6, 0, 0)
    Boulder: mesh Cylinder from lib.blend (override of object:Boulder from lib.blend), at (-2, 0, 0)
    Props/
      Ball: mesh Sphere 482v 512f 960tris, size 2x2x2, at (3, 0, 1) | parent Hero | mods Array(count 4)

materials (1):
  RedPaint: BsdfPrincipled{Roughness<-Image Texture.Color, Base Color=(0.8, 0.05, 0.05)}; images wood; 3 nodes <- Hero

node groups (1):
  Scatter (geometry): in [Geometry] out [Geometry]; nodes DistributePointsOnFaces <- object:Ground

images (1):
  wood: file //textures/wood.png MISSING <- material:RedPaint

libraries:
  lib.blend: //lib.blend -> collection:Forest, object:Boulder, object:Tree, mesh:Cylinder

actions (1):
  HeroAction: location[0-2]; 6 keys on 3 curves, frames 1-60 <- object:Hero

texts: rig_tools.py (3 lines)

MISSING FILES (1):
  image wood: //textures/wood.png
```

That is 1.7 KB, about 400 tokens, for a 621 KB file. It takes about 50 ms and needs no Blender.

- **Reading needs no Blender, Python, add-on or server.** A single binary of about 2 MB. It reads the struct catalog (SDNA) that every `.blend` file carries, which is how Blender itself reads files from other versions.
- **Current.** Reads Blender 5.x files, including the new 64-bit block headers, as well as older ones, and compressed files (zstd, and gzip from before Blender 3.0).
- **Built for agents.** Start with the short overview, then go deeper only where needed: one node graph in full, the raw stored fields of one datablock, a semantic diff of two versions, or a list of problems.

## Why

AI agents can't read `.blend` files: they are binary. The usual workarounds are slow or expensive:

- Launching Blender in the background with a throwaway Python script for every question. That takes 1.3–2.3 s per call on the machine used for the numbers below, and the script itself is tokens too.
- A Blender MCP server, which needs Blender running and returns large JSON responses.
- Dumping raw struct data. For the file above, the stored fields of all datablocks, without even following pointers, come to 96 KB, about 24,000 tokens: almost 60 times the summary.

blendpeek answers the common questions (what's in this file, what changed, what's broken) in a few hundred tokens.

## Install

With Rust 1.87 or newer, in a clone of this repository:

```sh
cargo install --path .
```

Prebuilt binaries for Windows, macOS and Linux are attached to each GitHub release. The release workflow builds them when a version tag such as `v0.1.0` is pushed.

## Commands

| Command | Prints |
|---|---|
| `blendpeek FILE...` (or `summary`) | The overview shown above |
| `nodes FILE TREE` | One node tree in full: every node, every changed value, every link |
| `show FILE ID [FIELDS...]` | The raw stored fields of one datablock: the escape hatch for anything else |
| `diff OLD NEW` | What changed between two files, by name |
| `check FILE...` | Missing files, broken references and common mistakes. Exits 1 on errors |
| `deps FILE...` | External files (images, libraries, caches, sounds, fonts, ...) and whether they exist |
| `ids FILE` | Datablocks by type, with libraries and fake users |
| `build TEXT -o FILE` | Makes a `.blend`, `.glb` or `.gltf` from a scene written as text. Needs Blender |
| `syntax` | How to write that text, on one page |
| `dna FILE [STRUCT]` | The struct catalog stored in the file, for use with `show` |

Every command that reads files except `dna` takes `--json`, or `--pretty` for indented JSON. Run `blendpeek help <command>` for all options.

Datablocks are named `type:name`, for example `object:Hero`, `material:RedPaint`, `nodegroup:Scatter`, `world:Studio` or `scene:Main`. Blender's prefixed names (`OBHero`) work too, and so does a bare name if it is unique.

Exit codes: 0 means OK; 1 means problems were found (`check`, `deps --missing`, `diff --exit-code`); 2 means an error.

### summary

Each object takes one line: its name, type and data, then `|`-separated parts that only appear when they apply:

```text
Hero: mesh Cube 8v 6f 12tris, size 2x2x2, at (0, 0, 3) | mods Subdivision(levels 2), Bevel(width 0.1, segments 1) | mats RedPaint | action HeroAction
```

- `8v 6f 12tris` counts vertices, faces and triangles. `size` is the base mesh's size times the object's scale, before modifiers. `at` is the location; it is left out at the origin, and so are rotation and scale when unchanged.
- The parts are modifiers with their key settings (including Geometry Nodes inputs that differ from the group's defaults), materials, parent, constraints, animation, drivers, particle systems, custom properties and visibility flags.
- Each material gets one line showing the inputs of its main shader node (`<-` for a link, `=` for a changed value). Each node group gets its interface and the node types it uses. `<-` at the end of a line lists the users.
- Collections longer than `--max-objects` (default 100) are cut short with a count of the rest. `--full` removes all limits and adds full node graphs.
- `--no-file-check` skips checking whether referenced files exist.

### nodes

```text
$ blendpeek nodes nodes.blend nodegroup:Ops
nodegroup:Ops (geometry tree, 9 nodes, 9 links)
  interface: in [Geometry:Geometry, Threshold:Float=0.5] out [Geometry:Geometry]
  Group Input: GroupInput
  Group Output: GroupOutput (active) | Geometry<-Store Named Attribute.Geometry
  Position: InputPosition
  Separate XYZ: SeparateXYZ | Vector<-Position.Position
  Compare: Compare(FLOAT GREATER_THAN) | A<-Separate XYZ.Z, B<-Group Input.Threshold
  Boolean Math: BooleanMath(XOR) | Boolean[0]<-Compare.Result
  Delete Geometry: DeleteGeometry | Selection<-Boolean Math.Boolean, Geometry<-Group Input.Geometry
  Set Position: SetPosition (muted) | Geometry<-Delete Geometry.Geometry
  Store Named Attribute: StoreNamedAttribute(FLOAT_VECTOR FACE) | Geometry<-Set Position.Geometry, Name="rest"
```

Each node is shown as `name: type(settings) | inputs`. `Input<-Node.Output` is a link and `Input=value` is a value that differs from the node's default; `--all` prints the default values too. Links through reroutes are followed, menu values are shown by name, and muted nodes and links are marked. `TREE` can be a material, world, light, node group, scene (its compositor) or object (its Geometry Nodes modifiers). For `material:Mixed` in `nodes.blend`, `nodes` prints 0.7 KB, while `show -d 3` on the same material prints 81 KB.

### show

The overview leaves things out on purpose. `show` prints the fields of one datablock exactly as stored:

```text
$ blendpeek show scene.blend object:Hero loc rot size parent
object:Hero (Object)
parent = null
loc = [0, 0, 3]
size = [1, 1, 1]
rot = [0, 0, 0]
```

Fields use the names stored in the file, which are not always the Python names. blendpeek says what it could not find and suggests the stored name:

```text
$ blendpeek show scene.blend object:Hero scale
object:Hero (Object)
blendpeek: no field 'scale' in Object; similar: size, dscale
```

`-d N` follows pointers and lists N levels deep (`show scene.blend object:Hero modifiers -d 1`). Zeros, padding and runtime data are hidden unless you pass `--all` or name the field. `blendpeek dna FILE Object` lists every field of a struct.

### diff

```text
$ blendpeek diff scene.blend scene_v2.blend
~ collection Main/Scene Collection: objects -Target +Donut
~ material RedPaint: input Principled BSDF.Base Color (0.8, 0.05, 0.05) -> (0.05, 0.2, 0.8)
+ object Donut: mesh Torus 576v 576f 1152tris, size 2.5x2.5x0.5, at (-3, 0, 1)
~ object Hero: location (0, 0, 3) -> (2, 0, 3); modifiers -"Bevel(width 0.1, segments 1)" +"Mirror(axis X)"
- object Target: empty, at (0, 0, 4)
~ scene Main: frames 1-120 -> 1-250
1 added, 1 removed, 4 changed
```

Datablocks are matched by name, so moving data around in memory between saves doesn't show up as a change. This is a quick way to check what a Blender script or an agent actually did to a file.

### check

```text
$ blendpeek check features.blend
features.blend: 2 errors, 4 warnings, 3 notes
error strip:Features/Shot: file not found: //footage/shot_0001.png (looked at footage/shot_0001.png)
error volume:Fog: file not found: //cache/fog.vdb (looked at cache/fog.vdb)
warning object:Bool: modifier Boolean has no operand object or collection; it does nothing
warning object:Loose: constraint Copy Location has no target
warning object:Props: has an empty material slot (renders with the default material)
warning object:Quat: negative scale (-1, 2, 1): normals are flipped until scale is applied
note object:Bool: modifier Wireframe is render only
note object:EyeHidden: hidden in the viewport but still renders
note object:HiddenViewport: hidden in the viewport but still renders
```

It exits 1 on errors, or on warnings as well with `--strict`, so it can run in CI.

### build

Blender scripts are long, and an agent pays for every line it writes. `build` takes the scene in the style the summary prints: one line per thing, with short forms for what scripts need loops and math for.

```text
scene Breakfast: 960x540, EEVEE 64 samples
world: color #8899aa, strength 0.6
materials:
  Wood: color #8a5a2b, roughness 0.5
  Glow: emission #ffcc88 8
  Moss:
    Noise: TexNoise | Scale=6
    Ramp: Mix(RGBA) | Factor<-Noise.Factor, A=#2f3d1e, B=#7a8a45
    Skin: BsdfPrincipled | Base Color<-Ramp.Result, Roughness=0.9

Furniture/
  Table: cube size 2x1x0.08, at (0, 0, 0.72) | mats Wood | mods Bevel(width 0.02, segments 3)
    Leg: cylinder size 0.08x0.68, at (±0.9, ±0.4, -0.38) | mats Wood
  Stool x6: cylinder size 0.4x0.06, at (0, 0, 0.45), ring 1.5 | mats Wood
    Foot: cylinder size 0.04x0.46, at (±0.12, ±0.12, -0.22), rot (±8, ∓8, 0) | mats Wood
  Vase: lathe [(0,0), (0.08,0), (0.13,0.14), (0.04,0.26), (0.06,0.3)], at (0.5, 0.1), on Table, smooth | mats #3366aa
  Candle x3: cylinder size 0.05x0.15, at (-0.6, 0, 0), step (0.15, 0, 0), on Table | mats Glow
Floor: plane size 14
Pebble x60: icosphere, scale 0.04..0.12, scatter 8x8 gap 0.4, rot (0..360, 0..360, 0), on Floor | mats Moss
Cam: camera 40mm, at (3.5, -4.5, 3), aim (0, 0, 0.5)
Sun: light sun strength 3 color #ffe8cc, rot (35, 25, 0)
```

```sh
blendpeek build examples/table.txt -o table.blend --render table.png
```

![The rendered scene: a wooden table with a blue vase and three candles, six stools around it, and moss-covered pebbles](docs/table.png)

That is 102 objects in 24 lines:

- `±` makes one copy per side, so one `Leg` line gives four legs.
- `x6` with `ring`, `step` or `scatter` makes six copies in a circle, a row or at random without overlaps. `0.04..0.12` is a random value per copy. The same text always gives the same scene.
- Indented objects are children, and every copy of the parent gets its own.
- `on Table` rests an object on what is below it, terrain included, and `aim` points a camera or light.
- Materials are one line, or a node tree in exactly the text that `blendpeek nodes` prints. Node groups for Geometry Nodes work the same way, so an agent can print one, change it and build it again.
- Any modifier, constraint or node can be used by its Blender name, with its Python setting names.

`blendpeek syntax` prints the whole format on one page (under 6 KB), which is all an agent has to read.

Mistakes are reported together, with line numbers and suggestions, and then nothing is written:

```text
line 3: unknown modifier 'Bevl'; did you mean Bevel or Weld?
line 7: material 'Wod': no such material; did you mean 'Wood'?
blendpeek: 2 problems in room.txt; nothing was written
```

The text is data, never code, so building a file can't run anything from it. Existing files are only replaced with `--force`, and Blender then keeps the old `.blend` as `.blend1`. `--script out.py` writes a Python script instead, which adds the scene to an open Blender, for example through an MCP server: `exec(open("out.py").read())`.

Blender is looked for in `--blender PATH`, the `BLENDER` environment variable, `PATH` and the usual install folders.

Does it save tokens? Two measurements, both with fresh Claude agents given the same request and told only which way to build:

| | Python script | scene text |
|---|---|---|
| six scenes: size of what was written | 56,435 characters | 18,394 (3× shorter) |
| six scenes: tokens generated | 77,958 | 59,611 (24% fewer) |
| one campsite, 8 runs each: tokens generated, average | 7,785 | 4,943 (37% fewer) |
| one campsite, 8 runs each: cost of the whole run, average | $0.237 | $0.193 (18% less) |

The gain in cost is smaller than the gain in text, because an agent also reads its own chat again at every step. Runs differ a lot: the campsite took 5,174 to 9,639 tokens with Python and 3,412 to 6,074 with scene text. That scene was also used to find and fix problems in the format, so expect the result for others to be closer to the first one. The Python scenes tended to have a little more detail.

## Using it with AI agents

Add this to your `CLAUDE.md`, `AGENTS.md` or other agent instructions:

```markdown
## Blender files
`.blend` files are binary. Read them with `blendpeek`:
- `blendpeek file.blend`: overview; start here
- `blendpeek nodes file.blend material:Name`: one node tree in full (also nodegroup:, world:, scene:, object:)
- `blendpeek show file.blend object:Name loc rot size`: raw stored fields the overview leaves out
- `blendpeek diff old.blend new.blend`: what changed
- `blendpeek check file.blend`: missing files and common mistakes
To make a new scene, don't write a bpy script: run `blendpeek syntax` once, write the scene as text,
then `blendpeek build scene.txt -o scene.blend --render view.png`.
Add `--json` for machine-readable output.
```

If the agent changes files through Blender (a script or an MCP server), have it save a copy first and run `blendpeek diff` afterwards. That checks what actually changed without screenshots or large responses.

## Git integration

To make `git diff`, `git log -p` and pull requests show `.blend` changes as text, add this to `.gitattributes`:

```gitattributes
*.blend diff=blend
```

Then run this once per clone:

```sh
git config diff.blend.textconv "blendpeek summary --no-file-check"
git config diff.blend.cachetextconv true
```

`git diff` then shows changes like this:

```diff
-scene Main (active): frames 1-120 @24fps, 1280x720, EEVEE 64 samples, camera Camera
+scene Main (active): frames 1-250 @24fps, 1280x720, EEVEE 64 samples, camera Camera
   Scene Collection/
-    Hero: mesh Cube 8v 6f 12tris, size 2x2x2, at (0, 0, 3) | mods Subdivision(levels 2), Bevel(width 0.1, segments 1) | mats RedPaint | action HeroAction
+    Hero: mesh Cube 8v 6f 12tris, size 2x2x2, at (2, 0, 3) | mods Subdivision(levels 2), Mirror(axis X) | mats RedPaint | action HeroAction
```

For the shorter semantic diff of one file between two commits:

```sh
git difftool -y -x "blendpeek diff" HEAD~1 HEAD -- scene.blend
```

## Output size and speed

| File | On disk | Summary | Tokens (≈ characters ÷ 4) |
|---|---|---|---|
| `fixtures/default.blend`, Blender's factory startup scene | 559 KB | 0.7 KB | ~170 |
| `fixtures/scene.blend`, the example above | 621 KB | 1.7 KB | ~410 |
| `fixtures/features.blend`, 32 objects of every type | 744 KB | 4.0 KB | ~1,000 |
| `procedural_hair_node_assets.blend`, bundled with Blender 5.3, 32 node groups | 2.4 MB | 13 KB | ~3,300 |

Each file takes 50–120 ms, including process start, on a Windows laptop. On the same machine, opening `scene.blend` in background Blender to print a single number takes 1.3–2.3 s.

## What it reads

- **Scenes:** frame range, frame rate, resolution, render engine and samples, active camera, world, unit scale, compositor node group, video sequencer strips.
- **Collections:** the tree, with exclude, render, viewport and select flags, and instancing.
- **Objects:** type and data, transform, parent, modifiers (including Geometry Nodes inputs), constraints, material slots (including empty ones), visibility, actions and drivers, custom properties, particle systems.
- **Data:** meshes (counts, size, UV maps, color attributes, typed attributes, shape keys, vertex groups), curves, text, surfaces, metaballs, lattices, armatures, hair curves, point clouds, volumes, Grease Pencil, lights, cameras, light probes, speakers and empties.
- **Materials, worlds and node groups:** node graphs with links and changed values, group interfaces with panels, and users.
- **Images, libraries, linked data and library overrides, actions and texts.**
- **External files:** images, libraries, volumes, sequencer strips, sounds, fonts, movie clips and caches, with missing ones flagged.

## Limitations

- Only `build` writes `.blend` files, and only new ones: it can't change a file that already has things in it.
- `build` is tested with Blender 5.3. It covers objects, collections, modifiers, constraints, materials, shader and geometry node trees, instancing, lights, cameras and keyframes. It does not cover armatures and skinning, physics, compositor nodes, the sequencer, or geometry nodes that use bundles and closures.
- Not every node tree can be rebuilt from its text. Of 158 trees from 23 files, most of them Blender's own assets, 114 could be built again and 111 of those printed the same text afterwards. The others mostly use bundles and closures, need an image that isn't there, or have panels inside panels.
- It shows what is saved, not what Blender computes. Modifier and Geometry Nodes results, driver values and simulation caches are not evaluated, so mesh counts are those of the base mesh.
- Linked data appears as a reference to its library. Run blendpeek on the library file for the details.
- Blender 5 does not save user counts, so blendpeek computes them from references. In unusual setups they can differ from Blender's own numbers.
- Node default values come from a table generated with Blender 5.3. Node types the table doesn't know print all their values.
- A truncated file can't be read, because the struct catalog is stored at its end. Blender can't read one either.
- The summary is tested on files saved by Blender 4.3 to 5.3: the fixtures here and the 20 `.blend` files bundled with Blender 5.3. Older container formats (4- and 8-byte pointers, little- and big-endian, back to Blender 2.4x) are tested with synthetic files. Details that much older versions stored differently may be missing from their summaries.

## How it works

A `.blend` file is a memory dump of Blender's data structures: a header, then blocks of struct data, then the SDNA, a catalog of every struct's fields, types and sizes in that Blender version. blendpeek parses the SDNA and reads every field by name rather than by fixed offset, so one binary handles files from many Blender versions. Where a field was renamed between versions, it tries both names (`totvert|verts_num`). Pointers are matched to blocks by their stored addresses, which is how references between objects, meshes, materials and node trees are followed.

`build` works differently: writing a file that every Blender version accepts is Blender's job. blendpeek checks the text, works out copies and placement, and runs Blender in the background to create the data and save it. Then it reads the new file back and reports what is in it.

## Development

```sh
cargo test
```

Tests that build files are skipped if Blender isn't installed. This runs unit tests, CLI tests, exact-output tests on the fixtures, and synthetic tests: legacy headers in every pointer size and byte order, truncated files, and randomly corrupted files. For a longer corruption run, give rounds, seed and fixture:

```sh
BLENDPEEK_FUZZ="5000 42 features.blend" cargo test --release --test synthetic corrupted
```

Regenerating the fixtures and the node default table needs Blender 5.x:

```sh
blender -b --factory-startup --python fixtures/make_fixtures.py -- fixtures
blender -b --factory-startup --python tools/gen_node_defaults.py -- src/node_defaults.json
blender -b --factory-startup --python tools/gen_node_settings.py -- path/to/blendpeek src/node_settings.json
```

`make_fixtures.py` removes the user name and absolute paths that Blender leaves in saved files, so the fixtures carry nothing from the machine that made them. A test checks this.

## Related projects

- [Blender Asset Tracer](https://projects.blender.org/blender/blender-asset-tracer): a Python library that reads `.blend` files to find and rewrite asset paths, used for render farm packing.
- `blend2json.py` in Blender's `tools/utils`: dumps a `.blend` file to JSON, for Blender developers.
- The Rust crates [`blend`](https://lib.rs/crates/blend) and [`blend-rs`](https://docs.rs/blend-rs), and the [Kaitai Struct spec](https://formats.kaitai.io/blender_blend): low-level parsers to build tools on.
- Blender MCP servers such as [blender-mcp](https://github.com/ahujasid/blender-mcp): they let an agent drive a running Blender. They work well with blendpeek: use blendpeek to look and the MCP server to change things.
- [VersionProof](https://superhivemarket.com/products/versionproof-what-changed-between-versions): a Blender add-on that compares two versions of a file inside Blender.

## License

MIT
