# norepeat

A plugin for Claude Code and Codex that saves tokens. It works by itself in every chat, builds Blender scenes from short text instead of Python scripts, and shows where your tokens really go. Written in Rust, with a small JavaScript module for the start of a chat. It runs on your computer and sends nothing anywhere.

Measured at API prices, against the same Claude without it ([how](#how-much-it-saves)):

| | tokens written | cost |
|---|---|---|
| seven small programming jobs | 25% fewer | **55% less** |
| six photo-realistic Blender scenes | 44% fewer | **37% less** |

In Claude Code it does six things, and you don't have to do anything for the first four:

1. **Makes every chat start smaller.** A chat starts with descriptions of all your tools, skills and connectors, and every turn sends them again. norepeat looks at your latest chats and puts away what you never use. Nothing is removed: tools wait behind Claude Code's own tool search, skills are listed by name, and a connector's instructions come when Claude first uses it.
2. **Gives Claude short rules against waste.** Read everything at once, edit at once, check once, write little. They are 130 words, and they are also a skill, `/norepeat:lean`.
3. **Makes large command output smaller.** Claude gets the start, the end, the lines that look like errors or warnings, and a few examples of lines that look alike. The whole output is kept in a file that Claude can read from.
4. **Stops repeats.** When a tool returns something Claude already has in the chat, Claude gets one line that points to it. If a file changed, Claude gets only the changed part. After compacting, old skills come back as their beginning and not whole.
5. **Finds waste.** `/norepeat:waste` reads your past chats and shows what they cost in dollars at API prices, what took the most, how often a whole chat was sent again because its cache was gone, and the size at which compacting would cost you least.
6. **Builds Blender scenes from short text.** When you mention Blender, Claude gets one page on [blendpeek](blendpeek/README.md), the second program in this plugin. It then writes one line per part instead of a Python script, changes scenes the same way, and reads `.blend` files as short text. See [Blender](#blender).

In Codex it does 3 to 6. See [Codex](#codex).

## What it looks like

Claude reads a file, changes line 30, and runs `cat a.js`. Without the plugin, the whole file comes back. With it:

```text
[norepeat: 29 lines skipped, identical to lines 1-29 of Read of src/a.js]
export const value30 = compute(30, "changed");
[norepeat: 30 lines skipped, identical to lines 31-60 of Read of src/a.js]
```

Claude runs a build that prints 347 lines. With the plugin it gets 13 of them:

```text
Building app
   Compiling crate-0 v1.0.0
   Compiling crate-1 v1.0.1
[norepeat: 297 more lines like these]
   Compiling crate-299 v1.0.299
warning: unused variable: `x`
 --> src/main.rs:3:9
  |
3 |     let x = 1;
  |         ^
test group0::case_0 ... ok
test group1::case_1 ... ok
[norepeat: 37 more lines like these]
test group4::case_39 ... ok
test result: ok. 40 passed; 0 failed
[norepeat: 13 of 347 lines are shown. Only lines that look like their neighbours were left out. The
whole output is in <the plugin's data folder>/full/3f9a....txt. To see more, use Read with offset and
limit, or Grep, on that file.]
```

## Blender

Ask for what you want, for example "make a glass of whisky in Blender". Claude writes the scene as text, and blendpeek has Blender build it in the background. These lines are the whisky and the ice cube in the picture below:

```text
Whisky: fill .035 whisky
Ice: ice .045 at 0 0 .043 rot 14 -9 28
```

![Twelve renders of six scenes: a glass of whisky, a living room, a game of chess, an old camera, a cabin at dusk and a donut, each built by Claude once with a Python script and once with blendpeek](blendpeek/docs/comparison.jpg)

In each pair Claude wrote Python on the left and used blendpeek on the right: 44% fewer tokens written for all six, and 37% cheaper.

The whole whisky scene is [36 lines](blendpeek/examples/whisky.txt), the living room is [42](blendpeek/examples/living-room.txt), and the chess is [51](blendpeek/examples/chess.txt). Claude changes a scene with a few more lines. What the text has no words for, such as a rig or a simulation, goes through `blendpeek run`, which takes Python and answers just as briefly. Mistakes come back with their line numbers before anything is written, and the answer to a small build lists the finished sizes, so a part can be checked without a picture.

blendpeek also works without the plugin and without Claude. [Its own page](blendpeek/README.md) has all commands, the text format, and how to see `.blend` files in `git diff`.

## How much it saves

It depends on what you have installed and what you do, so run the report on your own chats. Measured here:

**The start of a chat.** One person's normal setup, with connectors and 166 skills. How much a chat holds after two small commands, before any real work (Claude Haiku 5.5, and nearly the same each time):

| | tokens in the chat |
|---|---|
| nothing installed | 69,700 |
| norepeat | 21,500 |

**Whole jobs.** Seven small programming jobs: fix bugs, add a feature, build a program, build a web page, explain code, refactor, and run a noisy test. Claude Opus 5.5 did each one twice without norepeat and four times with it (two of them with an earlier build of this version), with no other plugins, skills or connectors. Every result passed an automatic check.

| | cost | generated tokens | tokens at the start |
|---|---|---|---|
| nothing installed | 100% | 100% | 39,900 |
| norepeat | **45%** (43 to 47) | 75% | 12,600 |

The cost is at API prices, as if each chat were the first in an hour, so that its start is not in the cache yet. Here the starts were partly cached by the chats before. In the first two rounds, which ran side by side, the bill would really have been $2.41 and not $3.40, which is 29% less. Most of the saving is the smaller start. In a separate run of six of the jobs, the rules took 17% off what was left.

**Past chats.** The report replays the plugin over old logs. For one heavy user (about 24,700 turns, 7.7 billion input tokens, $3,691 at API prices), what norepeat does by itself would have saved about **8.5% of the cost**: 6.9% from the smaller start, 1.0% from old skills after compacting, 0.5% from large command output and 0.2% from repeats. This is an estimate, and the rules are not in it. It is less than in the jobs above because these chats were long: the longer a chat, the smaller the share of its start. Version 0.4 only had the last two.

What else that report showed, which only you can change:

- **Long chats.** 87% of all input came from turns with more than 200K tokens in the chat. A new chat for a new task removes that. Compacting earlier doesn't always help: there, about 409K was the cheapest size to compact at, close to what Claude Code did by itself.
- **Lost caches.** 8.5% of the cost was sending a whole chat again because its cache was gone, most of it after a break of more than an hour or a change of model in a running chat.
- **Codex.** In chats from the Codex desktop app (about 2,100 turns), 1.6% of all input was repeated output, and there the plugin can't remove it.

**Blender.** Six scenes, as photo-realistic as possible: a glass of whisky, a living room, a game of chess, an old camera, a cabin at dusk and a donut. Claude Opus 5.6 built each of them once with a Python script and once with blendpeek, from the same description. Each time a fresh helper agent did it, at the same effort (the highest):

| | tokens written | tokens read | cost |
|---|---|---|---|
| Python scripts | 743,258 | 13,269,034 | $26.20 |
| blendpeek | 419,938 (**44% fewer**) | 12,601,772 (5% fewer) | $16.63 (**37% less**) |

Are the pictures as good? Close, but not quite. Three AI judges saw the pairs without knowing which was which, and preferred Python's picture in 16 of 18 comparisons, though they called 13 of the 18 close or nearly equal. Only the whisky went to blendpeek, 2 to 1. blendpeek was improved on these scenes first, so expect less on yours. [All runs and what to know about them](blendpeek/README.md#how-much-it-saves)

## Compared with token-optimizer-mcp

[token-optimizer-mcp](https://github.com/ooples/token-optimizer-mcp) does more kinds of things: a knowledge graph, a dashboard, a proxy, 16 clients. This compares only what both do by themselves in Claude Code. Version 7.12.0 did the same seven jobs, with a home folder of its own: twice in a new folder, and four times at its best, side by side with norepeat.

| | norepeat | token-optimizer-mcp, in a new folder | token-optimizer-mcp, at its best |
|---|---|---|---|
| cost of the seven jobs (nothing installed: 100%) | 45% (43 to 47) | 95% (93 to 98) | 48% (46 to 50) |
| generated tokens | 75% | 82% | 87% |
| tokens before any real work, normal setup (nothing installed: 69,700) | 21,500 | 70,400 | 24,700 |

It also puts away unused skills and tools, but it learns the tools for each folder separately: it needs a few chats there and then an hour without any. "At its best" is what it could reach after that. For this test, every tool it may remove was removed, including all 529 connector tools, and every unused skill was set to name only.

So in a new folder norepeat costs less than half as much. At its best, token-optimizer-mcp is close: norepeat cost 6% less (2 to 10%), and was cheaper in four of the seven jobs. Other jobs can turn out the other way. What norepeat does differently:

- It works from the first chat in every folder, because it learns from all your chats, as soon as there are ten.
- It removes nothing. A tool that token-optimizer-mcp has put away is gone until it notices that you wanted it. Here it waits behind tool search.
- It doesn't write to your settings.
- Skills that came with plugins are put away too.

Its authors measured 29% lower cost on larger tasks from SWE-bench. Those were not run here, with either tool.

## Install

For Codex, see [Codex](#codex). Run these in Claude Code:

```text
/plugin marketplace add zhoskicoder/norepeat
/plugin install norepeat@norepeat
```

Start a new chat afterwards. To try it without installing: `claude --plugin-dir path/to/norepeat`.

**Windows** (64-bit): ready to use, the two programs are in `bin/`.

**macOS and Linux:** build them once with [Rust](https://rustup.rs) 1.89 or newer, in the repository folder:

```sh
cargo build --release
cp target/release/norepeat target/release/blendpeek bin/
```

Building scenes also needs [Blender](https://www.blender.org) itself. Reading `.blend` files doesn't.

## Use

Everything that saves by itself needs nothing from you. For the rest:

| | |
|---|---|
| `/norepeat:waste` | Claude runs the report and tells you what to change |
| `/norepeat:lean` | gives Claude the short rules again, for example in a chat that is drifting |
| `norepeat scan` | the report itself. `--top 20` lists more single results, `--top 0` none |
| `norepeat scan --codex` | the same report for Codex chats |
| `norepeat start --show` | what your chats no longer start with, and why |
| `norepeat saved` | what was left out of tool results since you installed the plugin |
| `blendpeek FILE.blend` | what is in a Blender file. [All commands](blendpeek/README.md#commands) |
| `NOREPEAT_OFF=1` | environment variable that switches everything off |
| `NOREPEAT_START=off` | leaves the start of a chat as it is |
| `NOREPEAT_KEEP=name,name` | tools, connectors (with all their tools) or skills that always stay in front, for example `NOREPEAT_KEEP=WebSearch,pdf,Blender` |
| `NOREPEAT_RULES=off` | doesn't give Claude the short rules |
| `NOREPEAT_SHRINK=off` | leaves large command output whole. It can also change the limits, for example `lines=200,chars=15000,head=60,tail=60,trouble=40`. `norepeat scan` uses the same limits, so you can try them on your past chats first |
| `NOREPEAT_QUIET=1` | no note about long chats |

Large output means more than 80 lines or 6,000 characters, and half of that for programs that build, test or install. Runs of 8 or more lines that look alike become 3 of them; outside of such programs, only lines that differ in nothing but numbers. Of what is left, 25 lines stay from each end, and up to 30 from the middle around lines with words such as `error`, `warning` or `failed`, with the indented lines that follow them.

Uninstall with `/plugin uninstall norepeat@norepeat`.

## Codex

Add the plugin from a terminal, then start a new chat:

```sh
codex plugin marketplace add zhoskicoder/norepeat
codex plugin add norepeat@norepeat
```

Codex doesn't run a plugin's hooks until you have looked at them. Approve the five norepeat hooks once: type `/hooks` in the terminal version, or open **Settings > Hooks** in the desktop app. Codex asks again after each update of the plugin. On macOS and Linux, build the two programs first, as described under [Install](#install).

What is different in Codex:

- **The start of a chat stays as it is.** A plugin can't change it there without editing your Codex settings. The short rules are only given when you ask for them with `$lean`, because what they save was measured with Claude only.
- **Repeats are stopped, and large output is made smaller, only where Codex runs a command itself.** That is the default in the terminal version. The desktop app runs its commands from inside a script tool. A hook's text reaches the model there, but the script still gets the original result, so there is nothing a plugin can shorten. norepeat leaves those calls alone, and the report shows how much repeated output there was.
- **What is covered.** Shell commands and connector (MCP) tools that return plain text. What Codex wrote with `apply_patch` counts as seen.
- **How a result is shortened.** Codex doesn't let a hook change a result, only put its own message in the result's place. norepeat uses that, so Codex's list of hooks shows it as having stopped the result. The work goes on as usual.
- **No exit code.** A shortened shell result doesn't show the command's exit code or timing. A result with nothing to leave out is untouched and shows both.
- **Blender.** Codex gets the same page on blendpeek when you mention Blender, with the full path of the program, because Codex doesn't put a plugin's programs on the path. The skill is `$blender`.
- **The report.** `norepeat scan --codex` reads Codex's chats in `~/.codex/sessions`, and the `$waste` skill has Codex run it and explain it. Helper agents have chats of their own there, and are counted.

To run `norepeat saved` yourself, use the copy in the plugin's `bin` folder under `~/.codex/plugins/cache/norepeat`. Remove the plugin with `codex plugin remove norepeat@norepeat`.

This was checked with Codex 0.178 on Windows: it installs the plugin, lists the skill and finds the five hooks, and the hook command runs through both PowerShell and cmd. The answers the program gives follow Codex's published format and source. The report was run on 27 chats from the desktop app, and its totals match a separate count. The automatic part has not been tried in a live Codex chat yet.

## How it stays safe

- **Only exact matches.** A run of lines is left out only if every line of it is the same, in the same order, as in something Claude was shown in full. A changed line is always shown.
- **It forgets when Claude does.** After compacting or `/clear`, everything is shown in full again. Helper agents have their own chat, so they have their own memory here too.
- **Asking again works.** If Claude repeats the same call, it gets the full output. For output that was made smaller, the third time.
- **What is put away can be found.** Names of tools and skills stay in the chat, so Claude knows they are there. Only connectors with more than 24 tools that you never used are described by what their tools do. What you use in one chat of ten comes back to the front, and nothing is put away before there are 10 chats to judge by, or when tool search is switched off. The file, search, shell, plan and question tools always stay.
- **Your settings stay yours.** norepeat writes to none of Claude Code's files. Switch it off and the next chat is as before.
- **Nothing is cut without a copy.** Before large output is made smaller, all of it is written to a file, and the last line Claude gets names that file. If the file can't be written, nothing is cut. Every place where lines were left out is marked with their number.
- **A different result is never called alike.** A failed or skipped test is not counted among the "more lines like these" of hundreds that passed, and neither is a web request with another status.
- **What you asked to see stays whole.** Commands that print a file, a diff, a listing or search results (`cat`, `Get-Content`, `git diff`, `git log`, `ls`, `find`, `grep`, `rg` and others) are never made smaller, and neither is output Claude already cut to size itself, as in `cargo test | tail -50`. Only repeats are removed from those. Results of Read, Grep and connectors are never made smaller either.
- **Small savings are skipped.** Nothing is replaced unless it saves at least 1,000 characters, because one extra call by a confused Claude would cost more.
- **Errors do nothing.** If anything goes wrong, the original output goes through unchanged. Nothing is ever blocked.
- **What is stored.** The names of tools and skills your latest chats used, in `start.json`. For each chat, the plugin keeps hashes of lines and short labels such as `Read of src/a.js` or the first 80 characters of a command, in its own data folder. The whole text of command output that was made smaller is kept there too, in the `full` folder. Files untouched for three days are deleted when a chat starts. Connector instructions that were cut are kept in the chat's own log, so that a resumed chat still has them. Nothing leaves your computer.

## How it works

The start of a chat is changed by a small module, [`hooks/register.js`](hooks/register.js), which Claude Code loads with the plugin. Once per session it runs `norepeat start`, which reads what is new in the logs of the latest 60 chats (3 seconds the first time with 2 GB of logs here, 0.03 seconds after that) and answers with names only. The answer is kept for a day, so that chats start alike and Claude Code's cache keeps working. The module needs a Claude Code that supports such modules. It was tested with 2.1.332 and 2.1.352, also after `/clear`, after compacting, and in resumed chats. If the module can't load, the rest of the plugin still works. Older versions were not tested.

The rules come from [`skills/lean/SKILL.md`](skills/lean/SKILL.md) through the `SessionStart` and `SubagentStart` hooks, so you can read them in one place.

Claude Code also runs `norepeat hook` after each tool call (a `PostToolUse` hook) and passes the result as JSON. If the plugin finds a repeat, it returns the shorter text as `updatedToolOutput`. Older versions of Claude Code ignore that for some tools; this too was tested with 2.1.332 and 2.1.352 on Windows. Covered are Read, Bash, PowerShell, Grep, WebFetch and connector (MCP) tools, and what Claude wrote with Write and Edit counts as seen. Output of Bash and PowerShell is made smaller first, and only what Claude was then shown counts as seen. Claude Code already cuts shell output above 30,000 characters by itself, and the plugin leaves that alone.

The note about a long chat comes from the `UserPromptSubmit` hook. It reads the size of the last turn from the end of the chat's log and returns a `systemMessage`, which Claude Code shows to you and not to Claude, so it costs no tokens.

Codex runs `norepeat hook --codex` the same way. It has no field for a changed result, so the shorter text is returned as the hook's message with `continue: false`, which Codex shows the model in place of the result. Calls made from Codex's script tool have ids that start with `exec-`, and for those the program does nothing.

## Limitations

- It can't shrink what is already in the chat, and long chats with large files in them are mostly that. A smaller start helps most in short and medium chats.
- A tool that was put away costs one extra step, a tool search, when it is needed after all.
- For a skill listed by name only, Claude has to judge by the name whether it fits. Name it, start it with `/`, or use `NOREPEAT_KEEP`.
- A line of large output that matters but has none of the trouble words can be left out, and Claude has to read it from the file. How often that happens has not been measured.
- The jobs and scenes above are few, and were run in one setup. They show a direction, not what you will save.
- It was tested in live chats run from the terminal, with the version of Claude Code that the desktop app uses too, but not inside the app itself. The report counts chats of both.
- The plugin's own cost is the rules, about 170 tokens in each chat, the page on blendpeek, about 2,000 tokens in a chat where Blender comes up, and 10 to 20 milliseconds per tool call.
- The report reads Claude Code's and Codex's log files, whose formats aren't documented and may change. Its prices are those of December 2026.

## Similar tools

- [token-optimizer-mcp](https://github.com/ooples/token-optimizer-mcp): see [above](#compared-with-token-optimizer-mcp).
- [rtk](https://github.com/rtk-ai/rtk), [snip](https://github.com/edouard-claude/snip), [tokenjuice](https://github.com/vincentkoc/tokenjuice) and [squeez](https://docs.rs/crate/squeez) shorten command output with filters made for single programs. They shorten some output much more. norepeat has no such filters and keeps a whole copy instead.
- [caveman](https://github.com/JuliusBrussee/caveman) makes Claude answer in very few words. In the chats measured here, the text people read was about 0.3% of the cost, and thinking and tool calls were most of what Claude wrote, so norepeat's rules leave answers readable.
- [context-mode](https://github.com/mksglu/context-mode), [lean-ctx](https://github.com/yvgude/lean-ctx) and [headroom](https://github.com/chopratejas/headroom) give Claude other tools or a proxy to read through.
- [claude-usage-analyzer](https://github.com/SingggggYee/claude-usage-analyzer) reports on usage.

Only token-optimizer-mcp was run side by side with norepeat. The others were only read.

## Development

Both programs are in one workspace: norepeat in `src` and blendpeek in `blendpeek`. The plugin's files for Claude Code are in `hooks`, `skills` and `types`, and those for Codex in `codex`.

```sh
cargo test                        # both programs; tests that build scenes are skipped without Blender
node --test tests/start.test.mjs  # the module for the start of a chat
```

What changed in each version is in the [changelog](CHANGELOG.md).

## License

MIT
