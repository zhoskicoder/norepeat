---
name: blender
description: Build Blender scenes or look inside .blend files with far less text than Python scripts. Use before writing bpy code or opening a .blend.
---

`blendpeek` is on the Bash tool's PATH while this plugin is on.

Look inside a file, without starting Blender:

    blendpeek FILE.blend                    overview
    blendpeek nodes FILE.blend              node trees in short text
    blendpeek --help                        everything else

Build a scene (needs Blender installed):

1. Run `blendpeek syntax` once. It prints the whole scene language with examples.
2. Create the scene file with the Write tool, not through the shell. Use `x6` with `ring`, `step` or `scatter`, and `±`, instead of listing similar objects.
3. `blendpeek build scene.txt -o scene.blend --render view.png`. Use `.glb` for a game engine. Problems come with line numbers, and nothing is written until they are fixed.
4. Look at the picture, change the few lines that are wrong with the Edit tool, build again with `--force`.

Write Python only for what the scene text can't do, such as rigging, sculpting or simulation, and run it on the built `.blend`.
