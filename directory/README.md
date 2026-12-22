# norepeat skills

Two skills for Claude that save tokens. They are the part of [norepeat](https://github.com/zhoskicoder/norepeat) that is only text: this plugin has no hooks, no programs, no scripts and no MCP servers.

## What is in it

**`/norepeat-skills:lean`** gives Claude short rules for the chat you are in: read everything at once, edit at once, check once, write little. Start it yourself, or ask Claude to save tokens. It needs nothing else.

**`/norepeat-skills:blender`** teaches Claude the short text of blendpeek, which builds, changes, renders and reads Blender files. Claude writes one line per part instead of a Python script. For example, these two lines are a drink and its ice cube:

```text
Whisky: fill .035 whisky
Ice: ice .045 at .002 0 .046 rot 14 -10 31
```

## What the Blender skill needs

It works only where you have installed two free programs yourself: [Blender](https://www.blender.org) and [blendpeek](https://github.com/zhoskicoder/norepeat/blob/main/blendpeek/README.md#install), which is open source and made by the author of this plugin. Neither comes with this plugin, and the skill tells Claude not to download or install them. Without blendpeek, Claude says so and works as it would without the skill.

## What it runs, reads and sends

- The plugin itself runs nothing, sends nothing and fetches nothing.
- With the Blender skill, Claude runs the `blendpeek` you installed, in the shell and with your usual permissions. blendpeek starts Blender in the background, reads the Blender files that Claude names, and writes the files and pictures that Claude names.
- For work that its text has no words for, Claude can hand Python code to Blender with `blendpeek run`. That code can do what any Python script on your computer can do. Claude writes it in the command, so you can read it before you allow it.
- blendpeek works on your computer and has no network code of its own.

## How much it saves

Claude Opus 5.6 built six photo-realistic scenes once with Python scripts and once with blendpeek. With blendpeek it wrote 44% fewer tokens, and the work cost 37% less at API prices. blendpeek was improved on these scenes first, so expect less on yours. [All numbers and how they were measured](https://github.com/zhoskicoder/norepeat/blob/main/blendpeek/README.md#how-much-it-saves)

In six small programming jobs, the rules took 17% off the cost that was left after the savings of the full norepeat plugin. There, Claude had them from the start of each chat.

## License

MIT
