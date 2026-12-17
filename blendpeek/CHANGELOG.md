# Changelog

## 0.1.0

First release.

- `summary` (the default command), `nodes`, `show`, `diff`, `check`, `deps`, `ids` and `dna`, with text and JSON output.
- Parses files from Blender 2.4x to 5.x: 4- and 8-byte pointers, both byte orders, the Blender 5 block header, and zstd or gzip compression. Summaries are tested on files from Blender 4.3 to 5.3.
- `build` makes a `.blend`, `.glb` or `.gltf` from a scene written as text, using an installed Blender, and `syntax` prints how to write one. The text is the style the summaries use, and node trees are written exactly as `nodes` prints them.
- Git integration through `textconv` and `git difftool -x "blendpeek diff"`.
