# Changelog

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
