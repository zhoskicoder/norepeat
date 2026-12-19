---
name: blender
description: Build, change, render or look inside Blender files (.blend, .glb) with a few lines of text instead of Python. Use for any Blender work.
---

The `blendpeek` program comes with this plugin. It is not on the path: run it from the shell by its full path, `bin/blendpeek` (`bin\blendpeek.exe` on Windows) in the plugin's folder, which is three levels above this file.

Below it is written as `blendpeek`. It starts Blender itself, in the background. Write TEXT in the command, in single quotes; Windows PowerShell needs \" for each double quote in it. If it is over 5,000 characters, save it and give the file instead:

    blendpeek build 'TEXT' -o room.blend       makes a file; .glb too; -f replaces an old one
    blendpeek edit room.blend 'TEXT'           changes a file in place
    blendpeek room.blend                       what is in a file: names, sizes, places, modifiers, materials (of some: room.blend 'Chair_*')

`build` and `edit` check the text and print what they made or changed, with its measurements, so there is no need to look before or after. If something is wrong, such as a name, nothing is written and the message lists what there is. `--render view.png --render-size 640x360` after either one shows how it looks; correct a picture with `edit`.

## TEXT

One line per part. Meters, degrees, Z up, .5 not 0.5. Write only what is asked for: no floor, light, camera or color unless wanted.
[Name:] SHAPE words | step | step ...

SHAPE (round ones are smooth as they are)
 cube WxDxH  sphere rR  cylinder rR hH  cone rBOTTOM TOP hH  torus rRING TUBE  plane WxD
 leaf LxW  bent, from its stem at at along +X
 lathe r,z r,z ...  outline turned around Z, closed to the axis
 prism x,y x,y ... hH  outline, z from -H/2 to H/2; prism y x,z x,z ... hH  upright, along y; prism x y,z y,z ... hH  along x
 tube x,y,z x,y,z ... rR  pipe along points
   in these three a point in brackets is the middle of an arc: 1,0 (1.2,.5) 1,1
 text "Hi" SIZE extrude E    copy Name
words, in any order
 at X Y Z  the center, 0 0 0 if left out; lathe, prism and tube are moved by it
 on 0 | on Name  stands on that, at X Y; a Z, also in its steps, counts from there
 rot X Y Z    x | y  lies along that axis (cylinder, cone, torus, lathe)    sides 6  a hexagon, one corner at +X
 from X Y Z to X Y Z  instead of at and h, for cylinder and cone
 ±1  one on each side: at ±1 ±.5 0 makes 4
 x6 ring R  around at, turned outward | x5 step X Y Z  a row, the first at at | x3x3 step X Y centered  a grid, its middle at at
 x40 scatter WxD gap G scale .7..1.3 rot 0..360  at random around at
   Leg_{1} numbers the names of copies from 1, Tile_{row}_{col} from 0
 #c22 metal rough .4  or the name of a material    #c22/#3a6/Oak  copies take them in turn, a grid like a chessboard
steps, done in order, leave one closed solid; ± and copies work in them too
 add SHAPE | cut SHAPE | keep SHAPE  with at in the same coordinates, not relative to the first shape
 hole rR [at X Y]  through everything, along z; hole y rR at X Y Z; hole WxD; depth D if not through
 bevel WIDTH seg N vertical top bottom left right front back  these edges, or all sharp ones
 shell WALL open top|bottom|front|...|closed  a pipe: open top bottom
 mirror x    move X Y Z  the finished part: build it around 0 0 0, then place it
 noise 3 size 12  bumps 3 high and about 12 wide: hills on plane 60x60 (clear 8 keeps its middle flat), a rock from icosphere r.5 flat
 puff H  its flat sides swell out like a cushion's; cube .5x.02x.5 | puff .07 is a pillow
also after | : mods Bevel(width .02, segments 3), Array(count 4)   keys rot 1:0 60:360 loop   parent Name   hidden

Indented under a part = its child: at is relative to the parent. Folder/ = a collection.
material Red: #c22 rough .6  also glass 1.5, glow 2, alpha .5, image "oak.png"
material Oak: wood #b98a56 rough .4  one word gives a real texture, in any color: wood fabric leather plaster concrete marble stone
 leaf, linen (thin, lets light through), brushed (metal); wood 2 is twice as coarse
world #89a .6, or image "sky.hdr" .6, or one that Blender has: image sunset|courtyard|forest|city|interior|studio|night .6
light sun 3    light point 100 at X Y Z    light area 200 size 2x1 | spot 200 cone 45  at X Y Z aim Name
camera 35 aim Name  frames it; or give at X Y Z; dof Name 2.8  blurs what is nearer or farther
scene 1920x1080 cycles 64 samples frames 1-120 @24fps

To change a file, write lines about what is in it, with only what gets different:
 Table: at 0 0 1 size 2x1x.1 Oak | hole r.1
 Lamp, Chair_*, Kitchen/*: scale 1 1 1 | mods Bevel(width .05), -Array    sets or adds the Bevel; Kitchen/* is all in that folder
 - Name   - Folder/   deletes. A new name adds. For another shape: - Vase, then Vase: SHAPE words

This page is enough for most work. Only constraints and node trees need a second one: `blendpeek syntax more`. Other commands: `blendpeek --help`. Use Python only for what is missing here, such as rigging, sculpting or simulation.
