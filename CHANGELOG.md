# Changelog

## 0.9.0

norepeat now saves tokens in Codex too, and needs no Rust on macOS and Linux.

Codex:

- Every chat starts with short rules that are written for the way Codex works: one script can do many steps, and what it prints stays in the chat. In seven small programming jobs with GPT-6.3-Astra, four runs each, Codex wrote 14% fewer tokens and cost 14% less. Until now the rules came only with `$lean`, and 0.8.0 saved nothing in the same test, because Codex's current models run commands from a script whose results a plugin can't shorten.
- The page on blendpeek says how to print it whole and how to wait for Blender inside the script. Codex saw only a fifth of the page for photos before, and came back again and again while a picture was being made.
- The note about a long chat comes after each 100K tokens, and works for Codex's chats at all.
- `norepeat scan --codex` shows what the chats cost at OpenAI's API prices: what weighs most, the share of helper agents, and what lost caches cost.
- Six photo-realistic Blender scenes, one run on each side: 44% fewer tokens written and 24% less cost than with Python scripts. Three AI judges preferred each side in 9 of 18 comparisons.

The report, for both:

- It replays your chats at other compacting sizes and says if one of them would have cost over 5% less, with the setting for it. The size it named before was worked out from averages and could be wrong. For one person's Codex chats, compacted at 245K tokens on average, it finds 110K about 27% cheaper; for the same person's Claude Code chats, no size that is worth changing.
- Helper agents are counted apart from chats. For Claude Code, the report called each of them a chat.
- `norepeat scan --short` prints only the main numbers, without any names, to paste somewhere. `norepeat scan --help` lists the options, and a misspelled one is an error.
- What a smaller start would have saved is worked out from all the logs it needs. The report stopped reading after four seconds before, and on a slow computer the number could be much too low.

blendpeek:

- The first picture is there in seconds. With an NVIDIA card, Blender's OptiX compiled for three minutes before the first picture with worn edges, and inside Codex's sandbox before every picture, which made some scenes take a quarter of an hour. Now blendpeek uses CUDA, which starts at once, unless OptiX is compiled already.
- `±` can also be written as `?` before a number. Windows PowerShell turns it into that on the way to a program, and the text was refused.

Installing:

- The programs for macOS (Apple silicon and Intel) and Linux (x64 and ARM) come with the plugin. GitHub builds all of them from this source, those for Windows too, and runs them once before they are added.
- The programs for Windows no longer need Microsoft's Visual C++ runtime.
- On a system without a program for it, the plugin does nothing, instead of failing at every call.
- Every version is also a [release](https://github.com/zhoskicoder/norepeat/releases) with single files, so that anyone can see the report on their own chats with one command and without installing anything.

## 0.8.0

Pictures from blendpeek look more like photos, and an agent gets there by itself.

blendpeek:

- Pictures have the contrast of a photo by themselves: more of it in light ones, less where much is dark already. The glow of `scene lens` is weaker and has hardly any color, so that window frames have no blue fringe.
- The exposure fits what is in focus, not the dark room behind it.
- `world sky 16 onto Sofa` turns the sun so that it falls on the sofa through the window, and says from where. After a picture of a room the answer says what the sun falls on.
- Dark pictures no longer have burnt lights beside black shadows: where much is dark, the brightest parts are held back, and the contrast is softer.
- An evening sky has a wide orange band where the sun went down, and lamps in it are yellow, not pink. It shows itself darker than its light is, as behind a photographer's filter, so that the land under it isn't black.
- Exposure, contrast and white need no words any more, and the page for agents asks to leave them alone: pictures with numbers of their own were nearly always worse.
- The pages of a closed book have lines that one can see. Cloth is no longer blotchy from across a room, and a meadow has fewer dry stalks.
- The grain of wood runs in long lines along the board, as in real wood, instead of short ripples. `worn 2` on wood is an old table: cracks along the grain, darker and paler parts, and the rings of cups.
- Plaster has a relief that low sun shows. Woods on far hills stand in groups with glades between them.
- `at 1 2; 3 4; 5 6` puts a copy at each of these places.
- `text "Hi" .01 | arc .05` puts letters around a dial, `arc -.05` at its lower side.
- `--near Mug` works with `--render` after `build`, `edit` and `run` too.
- What is cut out of a row of boards is cut out of all of them where they are, like out of one wall: a gable, or a window.
- `sofa 2.1x.95x.85` is a sofa with loose cushions, and narrow, `sofa .9x.9x.85`, an armchair. `seats 3` says how many cushions it has. A pillow that is put on one, `on Sofa`, stands on the seat and leans at the back by itself, or at the pillow behind it.
- The grain of wood and of leather fits small things by itself: it is finer on handles and knobs than on a table, and a camera isn't as coarse as an armchair. On small turned pieces, such as those of a chess set, one still sees little of it.
- Wood is softer to look at: finer fibers, rings that run in long arcs, and no hard black dots. With `rough .3` it is varnished and mirrors the window, with `.55` it is bare.
- `worn` now is what use leaves on a thing, and not only an uneven gloss: fine scratches, rubbed edges, dirt in the corners, some dust, and smears on glass. It is as fine on a camera as it has to be. `worn .5` is cared for, `worn 2` old. New leather has the pebbles of real leather, also from near.
- Landscapes: `hills 90x70x1.2` is land that goes down into the water at an uneven shore, or a mountain far away, with uneven grass; `lake` is calm water that mirrors, with ripples where the wind is; `mist 250` is air that one sees 250 m far in, thinner higher up.
- `grass | pile .3` is a meadow with thin blades, dry stalks and dark soil under them, `hills … | pile 12` a hill with a wood of tens of thousands of trees, which costs next to nothing, and a `rock` that lies on land is sunk into it.
- `world sky 24 clouds .4` has clouds on so much of the sky, white by day and pink in the evening, never in front of the sun. After sunset the horizon glows where the sun went down, and the picture stays an evening instead of becoming a pale day.
- `books .9x.2x.28` is a row of different books that fills that space, with printed backs, some of them leaning.
- `tree spruce h9`, and pine, birch and olive. Many copies of a tree, a bush, a rock or a plant have three different shapes, so that a wood isn't one tree many times.
- `on Name` also works for parts of something, which stand on it or on each other however it is turned.
- Rooms that are lit through a window are brighter, and the sky after sunset is not burnt out though the land under it is dark.
- Woods have the color that the text gives them. They came out more saturated, single boards nearly twice as much, so that floors and tables looked orange, and dark ones too dark. Curtains, napkins and other thin linen came out darker than their color.
- Dark scenes are brighter: a bar in the evening had a quarter of the picture almost black, and a street at night nearly all of it. How strong the lights are really doesn't matter now.
- `scene white auto` takes out a part of the warmth of lamps and of a low sun, as a camera does, more of it in a room than outside, and little of the blue of dusk. It also takes out the pink that lamps and wood give the light: white walls came out mauve, and dark wood reddish. The glow of `scene lens` is only around what is really bright, not a veil over the picture, and its grain is finer.
- After a picture the report says how large the thing in focus is, `Mug is 39% as high as the picture`, and how dark the picture is if its exposure is one of your own: `middle tone 31%, 3% black`. `edit --render` and `render` say it too.
- `fill 66% whisky` fills a glass or a bottle to two thirds of what it holds, however deep it is and whatever its shape.
- Blurred lights, `scatter view 3..6`, are spread more evenly, and their circles stay beside what is in front.
- Text that is bent around something, `| wrap .035`, keeps all of its letters outside. `torus y` and `torus x` stand upright.
- Pictures with grass or many trees are ready in half the time. Mist in the sun has no stripes.
- `| mirror y` after `| rot` or `| move` works on a part with an `add` or a `cut` too. It gave back only the first half, without a word.
- A line under a ready-made material that names a node together with its type, `Rows: TexBrick(offset=.5) | Scale=2`, changes that node and keeps the rest of it. It put a new one in its place.
- A camera or a lamp that aims at a thing aims at its middle, not at its foot, and sees all there is, also mountains farther away than a kilometer. Steps after an outline count from the 0 0 0 of that outline, `flute from .004 to .047` too.
- Fixed: a lathe whose outline ends where it began was open there when it had grooves. A third pillow on a sofa floated above the seat.
- The answer says which step took everything away and where it is, and when something is added far from the rest. How high a thing is in the picture counts its parts too.
- Sizes of small things are told to a tenth of a millimeter, and small numbers in nodes with two digits.
- The report begins with what the camera is about, then what is near it. A `flute` in the wrong place is told where the part is.
- A tree outside that is only there for its shadow (`unseen`) no longer shows in the glass of the window.
- `blendpeek syntax photo` has better advice about the camera. A room is taken straight at its back wall, as in a magazine, or from a corner, a thing fills about half of the height, and nothing that was asked for is cut off by the edge. It also says how to work: first the large things in a few lines and a look at them, then part by part. And it has recipes for a garden behind a window and for a cabin by a lake.

The rest:

- `directory` is a small plugin with only the two skills `lean` and `blender`, for the Claude plugin directory, which takes programs and hooks only from Verified organizations. It has no program in it: blendpeek is installed separately. The full plugin is unchanged.

## 0.7.0

Photo-realistic scenes from blendpeek look better, and need no more text for it.

blendpeek:

- `blendpeek syntax photo` is a new page for agents: how to light and frame a picture that should look like a photo, with an example.
- `fill .08 whisky` puts a drink, or soil, into a glass, a cup or a pot. It takes the shape of the inside without a gap, and a drink stands a little higher at the wall.
- Drinks have the color that they really have, the darker the deeper they are: `whisky`, `wine`, `white wine`, `beer`, `tea`, `coffee`, `cola`, `olive oil`, `honey`, `juice`, `milk`. `ice .04` is an ice cube that has begun to melt.
- Ready-made shapes that are uneven like real ones: `planks`, `pillow`, `book`, `plant`, `branch`, `tree`, `bush` (a shrub with clumps and shoots, or a hedge), `rock` (a boulder with broken faces), `napkin`, `towel` (thick, with short loops), `spoon`, `fork`, `knife`, and `room` for walls, ceiling and skirting boards.
- `tube` takes several radii, `r.01,.03,.01`, and gets thicker and thinner on its way. `r.02x.004` is flat.
- `pile` and `fur` grow hairs, for rugs, lawns and animals. None grow under a path or a book that lies there, and a large lawn is thickest where the camera looks. `flute` cuts grooves around a glass or a column, as a round wheel does it, and `wrap` bends a label around a jar.
- Pillows, and cushions from `puff`, look sewn when they are of cloth: with folds, a narrow edge and a seam. The threads of `fabric` and `linen` can be seen from near.
- `melt .004` lets the parts of a shape flow into each other like clay: the handle of a cup, an animal, a figure. With `puff` before it, a thin outline becomes a carved figure, such as the knight of a chess set.
- `cut x9 cube .1 step .2` works as well as `cut cube x9 .1 step .2`.
- Materials can be written as people say them: `black leather`, `brushed brass`, `walnut #46301f rough .2`. Copies can take whole phrases in turn, as in `oak rough .3/black leather`.
- A line under a ready-made material changes one of its nodes, and `bump 2` makes its texture twice as deep. `blendpeek nodes room.blend 'wal*'` prints every material with such a name.
- `dof .8 2.8` focuses 80 cm away, where nothing has to stand.
- `scene lens` adds what a real lens and film do: a glow around what is brighter than white, darker corners, grain. `scene white 5400` sets the white balance, and `scene white auto` finds it as a photographer does: half of the tint of lamps and of a low sun goes.
- `blendpeek run room.blend 'CODE'` runs Python on a file, for what the text has no words for: a rig, a simulation, a sculpted shape. It opens and saves the file by itself, says what is different, and a mistake comes back with its line and changes nothing.
- `blendpeek render room.blend view.png` renders a file as it is, and `--near Lamp` only that part of the picture, as large as the whole.
- Node lines in an `edit` change only the nodes that they name.
- `scatter view 2..5` puts copies where the camera sees them, for lights far behind, and not behind a glass if there is room beside it. `glow 2..9` gives each copy its own strength.
- The report has the finished sizes also when a picture is rendered, of the first 12 shapes. If there are more, it says how to see them.
- The exposure fits the light of the scene by itself, as a photographer does it: a white room stays white, and a bar of dark wood dark. The answer says what it is. `scene exposure 1` sets another, `scene exposure auto` fits it again after an edit.
- New files have the colors and the contrast of a photo (AgX, medium high contrast). `scene look none` turns the contrast off.
- In Cycles, ice takes its place in the drink around it, round shapes are finer, and pictures are rendered on the graphics card if there is one.
- `world sky 30` is a fine day with a little haze: Blender's own sky, with the sun as high as you say. `haze 2` has softer shadows and less contrast, as a sunny room wants them, and `haze 0` is clear and hard.
- New materials: `brick`, `tiles`, `shingles`, `asphalt`, `soil`, `sand`, `water`, `rust`, `clay`, `bark`, `paper`, `cork`, `painting`, `porcelain`, `juice`. Kinds have names of their own, such as `oak`, `walnut`, `maple`, `rosewood`, `velvet`, `denim`, `granite`, `slate` and `terracotta`. `grass` has a texture. `wood` has real rings, different in each board: calm in maple, birch, beech and boxwood, dark streaks in rosewood. `leaf` has veins. `leaf` and `linen` were too dark, because half of them was missing.
- Area lights are brighter in their middle than at their edges, like real softboxes, and as strong as before. Glass, metal and ice show it (Cycles only).
- The light images that come with Blender are smooth where they were blocky, and `seen 4` shows one brighter in a window than the light it gives.
- The summary of a file and the answer to an edit show the exposure.
- Large new files are saved compressed.
- If Blender crashes while it starts, as graphics drivers sometimes make it when several start at once, blendpeek tries once more.
- Fixed: children of a turned or scaled part with steps stayed as if it were neither. They turn and grow with it now.
- Fixed: when a part was copied, a child of it with a step at a given place could be left on the first copy only.
- House plants that people know: `plant fig h1.6`, `monstera`, `palm`, `snake` and `olive`.
- Patterns for every material, also on the hairs of a rug: `wool #eee diamonds #222 .3`, `linen stripes`, `marble checks`, `gingham`, `plaid`, `dots`, `zigzag`.
- `planks 4x3 oak/walnut/pine` makes one floor of several woods.
- `worn` gives any material the uneven gloss of something used: `walnut rough .25 worn`. `old`, `aged`, `weathered` and `scratched` do the same, and `frosted glass` is glass that light comes through but no picture. Smooth wood shines like varnish.
- More colors by name: `navy`, `teal`, `sage`, `olive`, `mustard`, `burgundy`, `beige`, `cream`, `ivory`, `charcoal` and others.
- A camera that stands behind a wall is noticed, before a picture is rendered.
- `unseen` hides a part from the camera, but not from mirrors and glass, like a bright card behind a drink. One that glows casts no shadow.
- `scatter view` gives each copy a place of its own, so that the others stay where they are when something is put before one.
- A `plant` says how many leaves it has.
- A render says what is not in the picture, and what its edge cuts off: `not in the picture: Lamp; cut off by its edge: Chair`.
- The dark pores of wood mirror less than the wood between them, so a shining table shows its grain.
- The steps of a `lathe` or `prism` are read from the 0 0 0 of its points, so they go where the part goes and turn with it. One wrong step of many doesn't move the others any more.
- An `unseen` card that glows has soft edges, in mirrors and in glass.
- Many copies of a step that are outside the part give one note, not one each.
- Fixed: drinks and colored glass in a file that an edit takes from EEVEE to Cycles kept a flat color. They are darker now the deeper they are, as in a new file.
- Fixed: materials in turn with a color of their own, as in `oak/walnut #6b4a30/pine` or `#eee/rough .2 #c33`, were split at the wrong places.
- Fixed: in a ring around a part that lies on its side, copies with a tilt of their own were turned in the wrong order.
- Fixed: where the wall of a `shell` is as thick as the rounding of its edges, the space inside could miss a corner. Drinks in wide cups could have their surface inside out.
- Fixed: `shell` refused pots and bowls with a rounded rim.

## 0.6.0

norepeat and blendpeek are one project now, with one build, one version number and one changelog.

norepeat:

- When Blender comes up in a chat, Claude and Codex get the whole page on blendpeek's text right away. Before, they got a hint and had to ask for the page.

blendpeek:

- `edit` changes a `.blend` with a few lines: `Table: at 0 0 1 | hole r.1`, `Chair_*: #c22`, `- Vase`. It says what is different afterwards, and changes nothing if a line is wrong.
- `build` and `edit` take the text as an argument, so a part is one command.
- The text is shorter: `cube 2x1x.1 at 0 0 .75 Wood`, without commas, brackets or a `materials:` section. The earlier way of writing still works.
- Steps make one closed solid from several shapes: `add`, `cut`, `keep`, `hole`, `bevel`, `shell`, `mirror`. Outlines (`prism`, `lathe`) can have arcs.
- One word gives a real texture, in any color: `wood #b98a56`, `fabric`, `linen`, `leather`, `plaster`, `concrete`, `marble`, `stone`, `leaf`, `brushed`.
- `puff` makes cushions, `leaf` makes leaves, and `shell` also hollows bottles and takes several open sides.
- In Cycles light falls through glass, colored glass and drinks get darker with their depth, and lamps cast soft shadows.
- The light images that come with Blender work by name, `world image sunset .6`, and are kept in the file, so that it can be moved to another computer.
- `noise` makes hills and rocks. `#c33/#3a6` gives copies colors in turn.
- The report lists the finished shapes with their measured sizes (up to 20, or 8 when a picture is rendered too), and for solids whether they are closed and how many pieces and holes they have.
- A text in the command that failed is kept: `--fix '27: Lamp: ...'` sends only the corrected line.
- The overview puts numbered objects on one line with their size and where they are, and `blendpeek room.blend 'Chair_*'` prints only these.
- `syntax` is 3.5 KB; `syntax more` has the rest.
- Round shapes get more sides when they are large.

## 0.5.0

- Chats start without the tools, skills and connectors that the latest chats never used. Nothing is removed: tools wait behind tool search, skills are listed by name, and a connector's instructions come with its first use.
- Claude and its helper agents get short rules against waste. They are also a skill, `lean`.
- Runs of lines that look alike become a few examples, and a different result is never counted among them.
- After compacting, old skills come back as their beginning.
- The report shows dollars, lost caches, and the cheapest size to compact at.

## 0.4.0

- Large command output is made smaller, and the whole of it is kept in a file.
- A note when a chat gets long.

## 0.3.0

- `norepeat scan --codex` and the Codex skill `waste` show where the tokens of past Codex chats went.
- Calls made from Codex's script tool are left alone, because a hook can't change what a script gets.

## 0.2.0

- norepeat works in Codex too.

## 0.1.0

First release.

- norepeat replaces tool output that is already in the chat with a pointer to it, and `norepeat scan` shows what took the most tokens in past chats.
- blendpeek reads `.blend` files as short text: `summary` (the default command), `nodes`, `show`, `diff`, `check`, `deps`, `ids` and `dna`, with text and JSON output. It parses files from Blender 2.4x to 5.x, and summaries are tested on files from Blender 4.3 to 5.3.
- `blendpeek build` makes a `.blend`, `.glb` or `.gltf` from a scene written as text, using an installed Blender.
- `.blend` files in `git diff` through `textconv` and `git difftool -x "blendpeek diff"`.
