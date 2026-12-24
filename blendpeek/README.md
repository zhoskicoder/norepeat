# blendpeek

Read Blender `.blend` files as short text, and build and change them with short text.

This is the Blender part of [norepeat](../README.md), a plugin that saves tokens in Claude Code and Codex. With the plugin, Claude uses it by itself. It also works alone, with any agent or by hand.

`blendpeek` is a small command-line tool that prints a compact, plain-text summary of a `.blend` file: scenes, the collection tree, objects with their modifiers and materials, node graphs, images, linked libraries, animation and missing files. The output is sized for an AI coding agent's context window. People can use it too, in code review or in `git diff`. Reading needs no Blender.

It also works the other way: [`blendpeek build`](#build) turns a few lines of text into a `.blend` or `.glb`, and [`blendpeek edit`](#edit) changes a file that is there. Both use an installed Blender. Claude built six photo-realistic scenes this way with [44% fewer tokens written and for 37% less](#how-much-it-saves) than with Python scripts, and Codex with 44% fewer and for 24% less.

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

- **Reading needs no Blender, Python, add-on or server.** A single binary of less than 3 MB. It reads the struct catalog (SDNA) that every `.blend` file carries, which is how Blender itself reads files from other versions.
- **Current.** Reads Blender 5.x files, including the new 64-bit block headers, as well as older ones, and compressed files (zstd, and gzip from before Blender 3.0).
- **Built for agents.** Start with the short overview, then go deeper only where needed: one node graph in full, the raw stored fields of one datablock, a semantic diff of two versions, or a list of problems.

## Why

AI agents can't read `.blend` files: they are binary. The usual workarounds are slow or expensive:

- Launching Blender in the background with a throwaway Python script for every question. That takes 1.3–2.3 s per call on the machine used for the numbers below, and the script itself is tokens too.
- A Blender MCP server, which needs Blender running and returns large JSON responses.
- Dumping raw struct data. For the file above, the stored fields of all datablocks, without even following pointers, come to 96 KB, about 24,000 tokens: almost 60 times the summary.

blendpeek answers the common questions (what's in this file, what changed, what's broken) in a few hundred tokens.

## Install

With Claude Code or Codex, [install norepeat](../README.md#install) and it is there.

Alone: download the programs for your system from the [latest release](https://github.com/zhoskicoder/norepeat/releases/latest). blendpeek is one file that needs nothing else. macOS stops programs that a browser downloaded, until you run `xattr -d com.apple.quarantine blendpeek`. Or build it yourself, with [Rust](https://rustup.rs) 1.89 or newer:

```sh
cargo install --locked --git https://github.com/zhoskicoder/norepeat blendpeek
```

`build` and `edit` also need [Blender](https://www.blender.org).

## Commands

| Command | Prints |
|---|---|
| `blendpeek FILE...` (or `summary`) | The overview shown above. With names after the file, only those: `blendpeek room.blend 'Chair_*' Lamp` |
| `nodes FILE TREE` | One node tree in full: every node, every changed value, every link |
| `show FILE ID [FIELDS...]` | The raw stored fields of one datablock: the escape hatch for anything else |
| `diff OLD NEW` | What changed between two files, by name |
| `check FILE...` | Missing files, broken references and common mistakes. Exits 1 on errors |
| `deps FILE...` | External files (images, libraries, caches, sounds, fonts, ...) and whether they exist |
| `ids FILE` | Datablocks by type, with libraries and fake users |
| `build TEXT -o FILE` | Makes a `.blend`, `.glb` or `.gltf` from a few lines of text. Needs Blender |
| `edit FILE TEXT` | Changes a `.blend` in place, or into another file with `-o`. Needs Blender |
| `run FILE CODE` | Runs Python on a `.blend` and saves it, for what the text has no words for. Needs Blender |
| `render FILE PICTURE [SIZE]` | Renders a `.blend` as it is, or with `--near Lamp` one part of it from near. `--near` also works with `--render` after `build`, `edit` and `run`. Needs Blender |
| `syntax` | How to write that text, on one page; `syntax photo` is about pictures that should look like photos, `syntax more` has the rest |
| `dna FILE [STRUCT]` | The struct catalog stored in the file, for use with `show` |

Every command that reads files except `dna` takes `--json`, or `--pretty` for indented JSON. Run `blendpeek help <command>` for all options.

Datablocks are named `type:name`, for example `object:Hero`, `material:RedPaint`, `nodegroup:Scatter`, `world:Studio` or `scene:Main`. Blender's prefixed names (`OBHero`) work too, and so does a bare name if it is unique.

Exit codes: 0 means OK; 1 means problems were found (`check`, `deps --missing`, `diff --exit-code`) or that the file has nothing with the names asked for; 2 means an error.

### summary

Each object takes one line: its name, type and data, then `|`-separated parts that only appear when they apply:

```text
Hero: mesh Cube 8v 6f 12tris, size 2x2x2, at (0, 0, 3) | mods Subdivision(levels 2), Bevel(width 0.1, segments 1) | mats RedPaint | action HeroAction
```

- `8v 6f 12tris` counts vertices, faces and triangles. `size` is the base mesh's size times the object's scale, before modifiers. `at` is the location; it is left out at the origin, and so are rotation and scale when unchanged.
- The parts are modifiers with their key settings (including Geometry Nodes inputs that differ from the group's defaults), materials, parent, constraints, animation, drivers, particle systems, custom properties and visibility flags.
- Each material gets one line showing the inputs of its main shader node (`<-` for a link, `=` for a changed value). Each node group gets its interface and the node types it uses. `<-` at the end of a line lists the users.
- Objects that differ only in the number in their name and in where they are share one line: `Leg_1 .. Leg_4 (4 objects): mesh 8v 6f 12tris, size 0.1x0.1x0.7, at x -0.9..0.9, y -0.4..0.4, z -0.4`.
- Collections longer than `--max-objects` (default 100) are cut short with a count of the rest. `--full` removes all limits and adds full node graphs.
- Names after the file print only those objects, each on its own line: `Table`, `'Chair_*'`, `'Kitchen/*'` for a whole collection. The name of a material works too, and `lights` or `cameras`. If nothing fits, the whole file is printed.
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

Blender scripts are long, and an agent pays for every token it writes. `build` takes one line per part instead, with short forms for what scripts need loops and math for:

```text
scene Breakfast: 960x540
world #8899aa .6
material Wood: #8a5a2b rough .5
material Glow: glow #ffcc88 8
material Moss:
  Noise: TexNoise | Scale=6
  Ramp: Mix(RGBA) | Factor<-Noise.Factor, A=#2f3d1e, B=#7a8a45
  Skin: BsdfPrincipled | Base Color<-Ramp.Result, Roughness=.9

Furniture/
  Table: cube 2x1x.08 at 0 0 .72 Wood | bevel .02 seg 3
    Leg: cylinder r.04 h.68 at ±.9 ±.4 -.38 Wood
  Stool x6: cylinder r.2 h.06 at 0 0 .45 ring 1.5 Wood
    Foot: cylinder r.02 h.46 at ±.12 ±.12 -.22 rot ±8 ∓8 0 Wood
  Vase: lathe 0,0 .08,0 (.12,.14) .04,.26 .06,.3 at .5 .1 on Table #3366aa | shell .01 open top
  Candle x3: cylinder r.025 h.15 at -.6 0 step .15 0 0 on Table Glow
Floor: plane 14x14
Pebble x60: icosphere scale .04..0.12 scatter 8x8 gap .4 rot 0..360 0..360 0 on Floor Moss
camera 40 at 3.5 -4.5 3 aim 0 0 .5
light sun 3 #ffe8cc rot 35 25 0
```

```sh
blendpeek build examples/table.txt -o table.blend --render table.png
```

![The rendered scene: a wooden table with a blue vase and three candles, six stools around it, and moss-covered pebbles](docs/table.png)

That is 102 objects in 19 lines:

- `±` makes one copy per side, so one `Leg` line gives four legs.
- `x6` with `ring`, `step` or `scatter` makes six copies in a circle, a row or at random without overlaps. `.04..0.12` is a random value per copy. The same text always gives the same scene. `#c33/#3a6/Oak` gives copies these colors in turn, in a grid like a chessboard, and `oak/walnut` does the same for the boards of a floor.
- Indented objects are children, and every copy of the parent gets its own.
- `on Table` rests an object on what is below it, terrain included, and works for children too. `aim` points a camera or light, and a camera without a place is put where it sees what it aims at.
- A color after a shape is its material, said as people say it: `#c44`, `black leather`, `brushed brass`. One word gives it a real texture, in any color: `oak`, `wood #b98a56`, `fabric`, `leather`, `marble`, `brick`, `shingles`, `grass` and many more. Materials with more to them have one line, or a node tree in exactly the text that `blendpeek nodes` prints. A line under a ready-made one changes one of its nodes. `worn` gives it what use leaves on a thing: fine scratches, rubbed edges, dirt in the corners and some dust. Any material can have a pattern: `wool #eee diamonds #222 .3` is a rug with dark diamonds of 30 cm, and there are `stripes`, `checks`, `gingham`, `plaid`, `dots` and `zigzag`.
- Some things are ready-made, and uneven like real ones: `planks`, `sofa`, `pillow`, `book`, `books` for a whole row, `napkin`, `towel`, `spoon`, `plant`, `tree`, `bush`, `branch`, `rock`, and `room` for walls and a ceiling to cut windows into. House plants have names: `plant fig h1.6`, also `monstera`, `palm`, `snake` and `olive`. So have trees: `tree spruce h9`, and `pine`, `birch` and `olive`; many copies of one have three different shapes.
- Landscapes: `hills 90x70x1.2` is land that goes down into the water at an uneven shore, or a mountain, `lake` is calm water that mirrors it, and `mist 250` is air that one sees 250 m far in. `grass | pile .3` makes a meadow of it, and `pile 12` a wood.
- `cube .4 at 1 2; 3 4; 5 6` is one at each of these places, and `x6 ring 2`, `x5 step 1 0 0` and `x40 scatter 30x30` are other ways to make copies.
- `fill .08 whisky` under a glass is what is in it, and takes the shape of the inside. Drinks have the color that they really have, the darker the deeper they are: `wine`, `beer`, `tea`, `coffee`, `cola`, `milk`, `juice`, `honey`, `olive oil`. Soil fills a pot the same way, and `ice .04` is a cube that has begun to melt.
- `world image sunset .6` lights the scene with one of the light images that come with Blender. The image is kept in the file. `world sky 30` is a fine day with the sun that high, `haze 2` makes its shadows softer, and `clouds .4` puts clouds on so much of it. `world sky 16 onto Sofa` turns the sun so that it falls on the sofa, also through a window. With the sun below the horizon, `sky -3`, it is dusk.
- Pictures follow a camera: the exposure fits the light of the scene and how light the things in it are, `scene white auto` takes a part of the tint out of its light, colors have the contrast of a photo, and in Cycles ice takes its place in the drink around it, so that light bends as it should. `scene lens` adds what a real lens and film do. A bright card behind a drink makes it glow, and with `unseen` the camera sees the card only through the glass.
- Any modifier, constraint or node can be used by its Blender name, with its Python setting names.

The text can be an argument, a file or standard input, so a single part is one command. Steps after `|` cut, join, drill, bevel and hollow shapes, and the result is always one closed solid:

```sh
blendpeek build 'Bracket: cube 4x2x.4 | bevel z .3 seg 8 | hole z r.15 at ±1.6 ±.6 | hole z r.5' -o bracket.glb
```

```text
built bracket.glb
Bracket: x -2..2, y -1..1, z -0.2..0.2; closed, 1 piece, 5 holes through
```

The report lists up to 20 finished shapes with their measured sizes (12 when a picture is rendered too), so an agent can check a part without looking at it. `noise 3 size 12` is a step too: it makes hills from a plane and rocks from a ball. `puff .07` makes a cushion, `pile .015` a rug or a lawn, and `flute 32 .0014` cuts grooves around a glass or a column, as a round wheel does it. `arc .05` puts the letters of a text around a dial. What is cut out of a row of boards is cut out of all of them, like out of one wall. `melt .004` lets the parts of a shape flow into each other like clay, for the handle of a cup. A thin outline with `puff` and then `melt` becomes a carved figure, such as the knight of a chess set.

`blendpeek syntax` prints what an agent has to know on one page of 6 KB. `blendpeek syntax photo` is about pictures that should look like photos, and `blendpeek syntax more` has the rest, such as node trees.

Mistakes are reported together, with line numbers and suggestions, and then nothing is written. A text that was part of the command is kept, so only its wrong lines have to be sent again:

```text
line 2: unknown kind 'cylindr'; did you mean 'cylinder'?
line 4: unknown section 'shel'; did you mean 'shell'?
blendpeek: 2 problems in the text; nothing was written
The text is kept; to send only the corrected lines: blendpeek build --fix '2: Lamp: ...
4: Cup: ...' -o room.blend (and the other options as before)
```

The text is data, never code, so building a file can't run anything from it (code has a command of its own, [`run`](#run)). Existing files are only replaced with `--force`, and Blender then keeps the old `.blend` as `.blend1`. `--script out.py` writes a Python script instead, which adds the scene to an open Blender, for example through an MCP server: `exec(open("out.py").read())`.

Blender is looked for in `--blender PATH`, the `BLENDER` environment variable, `PATH` and the usual install folders. A simple build takes about 2 seconds, most of which is Blender starting. The scenes in `examples` take 2 to 5, without the render.

### edit

To change a file, write lines about what is in it, with only what gets different:

```sh
blendpeek edit table.blend 'Candle*: #c44
Vase: move .3 0 0
Cup: cylinder r.04 h.1 at .2 -.2 on Table Glow | shell .005 open top
- Pebble*'
```

```text
saved table.blend
+ Cup: x 0.16..0.24, y -0.24..-0.16, z 0.76..0.86; closed, 1 piece | Glow
+ material c44
Candle, Candle.001, Candle.002: materials Glow -> c44
- Pebble .. Pebble.059
Vase: location (0.5, 0.1, 0.76) -> (0.8, 0.1, 0.76)
```

- A name that is in the file is changed, a new one is added, and `- Name` deletes. `Chair_*`, `Lamp, Vase` and `Kitchen/*` mean several at once.
- What can be changed: place, rotation, scale and size, colors and materials, modifiers and constraints (`mods Bevel(width .05), -Array`), keys, parent, visibility, name, and the settings of lights, cameras and text. Steps such as `hole` and `bevel` work on closed meshes that are in the file.
- The answer lists what is different, read back from the saved file, and warnings that weren't there before. If something is wrong, such as a name, the file stays as it was and the message says what there is.
- The file is changed in place, and Blender keeps the old one as `.blend1`. With `-o other.blend` it stays as it is. `--render view.png` adds a picture.
- A file from a newer Blender than the installed one is refused, because saving it would lose data.

### run

For what the text has no words for, such as a rig, a simulation or a sculpted shape, `blendpeek run` takes Python:

```console
$ blendpeek run room.blend 'D.objects["Flag"].modifiers.new("Cloth", "CLOTH").settings.quality = 8
> bpy.ops.object.effector_add(type="WIND", location=(-2, 0, 2), rotation=(0, 1.5708, 0))'
saved room.blend
Flag: +Cloth
+ Wind: empty single arrow, at (-2, 0, 2), rot (0, 90, 0)deg
```

- The code is the argument itself, a file such as `rig.py`, or standard input. `bpy`, `bmesh`, `math`, `random`, `np`, `Vector`, `Matrix`, `Euler`, `D` (`bpy.data`) and `C` (`bpy.context`) are there already.
- Nothing has to be opened or saved. The answer is as short as that of `edit`: what the code printed, and what is different in the file. With `--render view.png` there is a picture too.
- If the code has a mistake, the file stays as it was. The message names the line, and `--fix '3: ...'` sends only that line again.
- This is the only command that runs code, and it runs whatever you give it. Use it with code that you trust.

## How much it saves

![Twelve renders of six scenes: a glass of whisky, a living room, a game of chess, an old camera, a cabin at dusk and a donut, each built by Claude once with a Python script and once with blendpeek](docs/comparison.jpg)

Six scenes, each as photo-realistic as possible. Claude Opus 5.6 built each of them in Claude Code, once with a Python script that runs in background Blender (left) and once with blendpeek 0.8.0 (right). Each time a fresh helper agent did it, with the same description and at the same effort, the highest. The Python side was also told where Blender is and to run a script in the background, and the blendpeek side got the page that the plugin gives Claude.

| | | tokens written | tokens read | cost |
|---|---|---|---|---|
| Whisky | Python | 121,878 | 1,606,648 | $4.06 |
| | blendpeek | 37,231 | 1,195,205 | $1.60 |
| Living room | Python | 110,581 | 2,657,397 | $4.34 |
| | blendpeek | 48,149 | 1,145,621 | $1.87 |
| Chess | Python | 159,282 | 2,794,025 | $5.63 |
| | blendpeek | 100,132 | 3,004,818 | $3.85 |
| Camera | Python | 132,928 | 2,990,149 | $4.44 |
| | blendpeek | 89,536 | 2,242,293 | $3.42 |
| Cabin at dusk | Python | 118,684 | 1,866,628 | $4.32 |
| | blendpeek | 56,588 | 2,033,575 | $2.61 |
| Donut | Python | 99,905 | 1,354,187 | $3.41 |
| | blendpeek | 88,302 | 2,980,260 | $3.28 |
| All six | | **44% fewer** | 5% fewer | **37% less** |

Tokens and costs are those that Claude Code records, at API prices. The pictures are the ones the helpers delivered.

**Are the pictures as good?** Close, but not quite. Three AI judges, also fresh helper agents, saw the six pairs in mixed order and without names, and chose the one that a person would more likely take for a photo. Python won 16 of the 18 comparisons; the whisky went to blendpeek, 2 to 1. They called 13 of the 18 close or nearly equal. For realism they gave Python's pictures 8.1 of 10 points on average and blendpeek's 6.9. What they missed most in blendpeek's: grain in the wood of the chess pieces, clear boards on the cabin's gable, a film strip that isn't flat, plant leaves that don't shine like plastic, and icing that runs down unevenly.

What to know about these numbers:

- blendpeek was improved on these scenes, over five rounds with the same judging, so expect less on yours. What you see is the last round. The donut was new to it in the round before: there it wrote 20% fewer tokens than Python, at the same price.
- It is one run for each picture, and runs of the same scene differ, so the sums say more than a single line.
- The Python side was run once and kept, five scenes at the start and the donut in the fourth round. The blendpeek side was run anew in each round.
- blendpeek isn't faster: its six runs took 153 minutes and Python's 113, with several of them at the same time on one computer.
- After this round 0.8.0 got slightly rougher ice and two corrections, which the changelog names (a mirrored part, and nodes of a ready-made material).
- 0.7.0 was measured on the first three of these scenes, with Claude Opus 5.5: 64% fewer tokens written and 45% less cost. On the same three it is now 53% fewer and 48% less, with Claude Opus 5.6.

### In Codex

![The same six scenes, each built by Codex once with a Python script and once with blendpeek](docs/codex.jpg)

The same six descriptions, given to GPT-6.3-Astra at medium effort in Codex 0.180. Each scene was a new chat, once without norepeat (left) and once with it (blendpeek 0.9.0, right).

| | | tokens written | tokens read | cost |
|---|---|---|---|---|
| Whisky | Python | 5,398 | 287,347 | $0.43 |
| | blendpeek | 2,510 | 201,790 | $0.33 |
| Living room | Python | 7,321 | 287,121 | $0.51 |
| | blendpeek | 2,850 | 240,781 | $0.35 |
| Chess | Python | 7,802 | 275,071 | $0.53 |
| | blendpeek | 4,142 | 199,136 | $0.39 |
| Camera | Python | 8,418 | 257,405 | $0.55 |
| | blendpeek | 6,134 | 205,122 | $0.49 |
| Cabin at dusk | Python | 8,266 | 367,466 | $0.59 |
| | blendpeek | 4,300 | 175,018 | $0.39 |
| Donut | Python | 6,757 | 315,880 | $0.53 |
| | blendpeek | 4,631 | 250,494 | $0.44 |
| All six | | **44% fewer** | 29% fewer | **24% less** |

**Are the pictures as good?** Here, yes. Three AI judges saw the six pairs in mixed order and without names, as above. Each side won 9 of the 18 comparisons, and for realism they gave Python's pictures 7.1 of 10 points on average and blendpeek's 7.0. All three agreed on every scene: blendpeek's chess, living room and cabin, and Python's whisky, camera and donut. What they missed in blendpeek's: a table without bright gaps between its boards, wood grain that isn't smeared, and icing that doesn't end in even teeth.

It is one run for each picture. blendpeek needed 57 tool calls and Python 90, but it took 32 minutes in total and Python 29, because of the cabin: 14 minutes instead of 6.

### The scenes

They are in `examples` as Claude left them: 36 lines for [the whisky](examples/whisky.txt), 42 for [the living room](examples/living-room.txt), 51 for [the chess](examples/chess.txt), 91 for [the camera](examples/camera.txt), 82 for [the cabin](examples/cabin.txt) and 150 for [the donut](examples/donut.txt), with [the prompts](examples/prompts.md). To build one yourself:

```sh
blendpeek build examples/whisky.txt -o whisky.blend --render whisky.png
```

## Using it with AI agents

The norepeat plugin does this by itself. Without it, add this to your `CLAUDE.md`, `AGENTS.md` or other agent instructions:

```markdown
## Blender files
`.blend` files are binary. Read them with `blendpeek`:
- `blendpeek file.blend`: overview; start here
- `blendpeek nodes file.blend material:Name`: one node tree in full (also nodegroup:, world:, scene:, object:)
- `blendpeek show file.blend object:Name loc rot size`: raw stored fields the overview leaves out
- `blendpeek diff old.blend new.blend`: what changed
- `blendpeek check file.blend`: missing files and common mistakes
To make or change one, don't write a bpy script: run `blendpeek syntax` once, then
`blendpeek build 'TEXT' -o new.blend --render view.png` or `blendpeek edit file.blend 'TEXT'`.
Add `--json` for machine-readable output.
```

If the agent changes files in another way (a script or an MCP server), have it save a copy first and run `blendpeek diff` afterwards. That checks what actually changed without screenshots or large responses.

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

- Only `build` and `edit` write files, and they work on files, not on a scene that is open in Blender. If the file is open there too, load it again to see a change.
- `build` and `edit` are tested with Blender 5.3. They cover objects, collections, modifiers, constraints, materials, shader and geometry node trees, instancing, lights, cameras and keyframes. They do not cover armatures and skinning, sculpting, physics, compositor nodes, the sequencer, or geometry nodes that use bundles and closures.
- Not every node tree can be rebuilt from its text. Of 158 trees from 23 files, most of them Blender's own assets, 114 could be built again and 111 of those printed the same text afterwards. The others mostly use bundles and closures, need an image that isn't there, or have panels inside panels.
- It shows what is saved, not what Blender computes. Modifier and Geometry Nodes results, driver values and simulation caches are not evaluated, so mesh counts are those of the base mesh.
- Linked data appears as a reference to its library. Run blendpeek on the library file for the details.
- Blender 5 does not save user counts, so blendpeek computes them from references. In unusual setups they can differ from Blender's own numbers.
- Node default values come from a table generated with Blender 5.3. Node types the table doesn't know print all their values.
- A truncated file can't be read, because the struct catalog is stored at its end. Blender can't read one either.
- The summary is tested on files saved by Blender 4.3 to 5.3: the fixtures here and the 20 `.blend` files bundled with Blender 5.3. Older container formats (4- and 8-byte pointers, little- and big-endian, back to Blender 2.4x) are tested with synthetic files. Details that much older versions stored differently may be missing from their summaries.

## How it works

A `.blend` file is a memory dump of Blender's data structures: a header, then blocks of struct data, then the SDNA, a catalog of every struct's fields, types and sizes in that Blender version. blendpeek parses the SDNA and reads every field by name rather than by fixed offset, so one binary handles files from many Blender versions. Where a field was renamed between versions, it tries both names (`totvert|verts_num`). Pointers are matched to blocks by their stored addresses, which is how references between objects, meshes, materials and node trees are followed.

`build` and `edit` work differently: writing a file that every Blender version accepts is Blender's job. blendpeek checks the text, works out copies and placement, and runs Blender in the background to create the data and save it. Then it reads the new file back and reports what is in it or what is different.

## Development

In the folder of the whole repository:

```sh
cargo test -p blendpeek
```

Tests that build files are skipped if Blender isn't installed. This runs unit tests, CLI tests, exact-output tests on the fixtures, and synthetic tests: legacy headers in every pointer size and byte order, truncated files, and randomly corrupted files. For a longer corruption run, give rounds, seed and fixture:

```sh
BLENDPEEK_FUZZ="5000 42 features.blend" cargo test -p blendpeek --release --test synthetic corrupted
```

Regenerating the fixtures and the node default table needs Blender 5.x, in the `blendpeek` folder:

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
