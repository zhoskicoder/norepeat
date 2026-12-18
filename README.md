# norepeat

A plugin for Claude Code and Codex that saves tokens by itself, and a report that shows where your tokens really go. Written in Rust. It runs on your computer and sends nothing anywhere.

It does three things:

1. **Stops repeats.** When a tool returns something Claude already has in the chat, Claude gets one line that points to it instead. If a file changed, Claude gets only the changed part.
2. **Finds waste.** `/norepeat:waste` reads your past chats and shows what took the most tokens, including connectors and skills that sit in every chat and are never used.
3. **Makes Blender work shorter.** When you mention Blender, Claude is told to use [blendpeek](blendpeek/README.md), which is included: it builds scenes from short text instead of Python, and prints summaries of `.blend` files.

It does the same in Codex, with one exception: the Codex desktop app runs its commands in a way that doesn't let a plugin shorten their results. See [Codex](#codex).

## What it looks like

Claude reads a file, changes line 30, and runs `cat a.js`. Without the plugin, the whole file comes back. With it:

```text
[norepeat: 29 lines skipped, identical to lines 1-29 of Read of src/a.js]
export const value30 = compute(30, "changed");
[norepeat: 30 lines skipped, identical to lines 31-60 of Read of src/a.js]
```

## How much it saves

It depends on what you do, so run the report on your own chats. Measured here:

- **Repeats: little.** Over the chats of one heavy user (about 24,000 turns), it would have saved 0.3% of all input tokens. Claude Code already avoids reading an unchanged file twice, so what is left are files printed through the shell, changed files and repeated command output. In chats from the Codex desktop app (about 2,100 turns), 1.6% of all input was repeated output, and there the plugin can't remove it.
- **Connectors and skills: more, but you have to act.** In the same chats, 36% of all input was what each chat starts with: tools, connectors, skills, instructions and, after compacting, the summary. Every turn sends all of that again. Only 32 of 166 skills had ever been used. The report lists what you can switch off.
- **Blender: 24% to 37% fewer generated tokens.** Six scenes built by fresh agents took 24% fewer tokens than with Python. A seventh, a campsite built 8 times each way, took 37% fewer and cost 18% less; that one was also used to improve the format. The scenes were similar, with a little more detail in the Python ones.

Text that is read again is billed at a lower rate than new text, so a share of tokens is not the same share of the bill.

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
cargo build --release --manifest-path blendpeek/Cargo.toml
cp target/release/norepeat blendpeek/target/release/blendpeek bin/
```

Building scenes also needs [Blender](https://www.blender.org) itself. Reading `.blend` files doesn't.

## Use

Stopping repeats and the Blender hint need nothing from you. For the rest:

| | |
|---|---|
| `/norepeat:waste` | Claude runs the report and tells you what to change |
| `norepeat scan` | the report itself. `--top 20` lists more single results, `--top 0` none |
| `norepeat scan --codex` | the same report for Codex chats |
| `norepeat saved` | what has been saved since you installed the plugin |
| `NOREPEAT_OFF=1` | environment variable that switches the automatic part off |

Uninstall with `/plugin uninstall norepeat@norepeat`.

## Codex

Add the plugin from a terminal, then start a new chat:

```sh
codex plugin marketplace add zhoskicoder/norepeat
codex plugin add norepeat@norepeat
```

Codex doesn't run a plugin's hooks until you have looked at them. Approve the five norepeat hooks once: type `/hooks` in the terminal version, or open **Settings > Hooks** in the desktop app. Codex asks again after each update of the plugin. On macOS and Linux, build the two programs first, as described under [Install](#install).

What is different in Codex:

- **Repeats are stopped only where Codex runs a command itself.** That is the default in the terminal version. The desktop app runs its commands from inside a script tool. A hook's text reaches the model there, but the script still gets the original result, so there is nothing a plugin can shorten. norepeat leaves those calls alone, and the report shows how much repeated output there was.
- **What is covered.** Shell commands and connector (MCP) tools that return plain text. What Codex wrote with `apply_patch` counts as seen.
- **How a result is shortened.** Codex doesn't let a hook change a result, only put its own message in the result's place. norepeat uses that, so Codex's list of hooks shows it as having stopped the result. The work goes on as usual.
- **No exit code.** A shortened shell result doesn't show the command's exit code or timing. A result with nothing to leave out is untouched and shows both.
- **Blender.** The skill is `$blender`. Codex doesn't put the plugin's programs on the path, so the hint gives Codex the full path of `blendpeek`.
- **The report.** `norepeat scan --codex` reads Codex's chats in `~/.codex/sessions`, and the `$waste` skill has Codex run it and explain it. Helper agents have chats of their own there, and are counted.

To run `norepeat saved` yourself, use the copy in the plugin's `bin` folder under `~/.codex/plugins/cache/norepeat`. Remove the plugin with `codex plugin remove norepeat@norepeat`.

This was checked with Codex 0.178 on Windows: it installs the plugin, lists the skill and finds the five hooks, and the hook command runs through both PowerShell and cmd. The answers the program gives follow Codex's published format and source. The report was run on 27 chats from the desktop app, and its totals match a separate count. The automatic part has not been tried in a live Codex chat yet.

## How it stays safe

- **Only exact matches.** A run of lines is left out only if every line of it is the same, in the same order, as in something Claude was shown in full. A changed line is always shown.
- **It forgets when Claude does.** After compacting or `/clear`, everything is shown in full again. Helper agents have their own chat, so they have their own memory here too.
- **Asking again works.** If Claude repeats the same call, it gets the full output.
- **Small savings are skipped.** Nothing is replaced unless it saves at least 1,000 characters, because one extra call by a confused Claude would cost more.
- **Errors do nothing.** If anything goes wrong, the original output goes through unchanged. Nothing is ever blocked.
- **No text is stored.** For each chat, the plugin keeps hashes of lines and short labels such as `Read of src/a.js` or the first 80 characters of a command, in its own data folder. Files untouched for three days are deleted when a chat starts.

## How it works

Claude Code runs `norepeat hook` after each tool call (a `PostToolUse` hook) and passes the result as JSON. If the plugin finds a repeat, it returns the shorter text as `updatedToolOutput`. Older versions of Claude Code ignore that for some tools; this was tested with 2.1.332 on Windows. Covered are Read, Bash, PowerShell, Grep, WebFetch and connector (MCP) tools, and what Claude wrote with Write and Edit counts as seen.

Codex runs `norepeat hook --codex` the same way. It has no field for a changed result, so the shorter text is returned as the hook's message with `continue: false`, which Codex shows the model in place of the result. Calls made from Codex's script tool have ids that start with `exec-`, and for those the program does nothing.

## Limitations

- It can't shrink what is already in the chat, what a chat starts with, or Claude's own words.
- The plugin's own cost is two short skill descriptions in each chat, about 60 tokens, and about 10 milliseconds per tool call.
- The report reads Claude Code's and Codex's log files, whose formats aren't documented and may change.
- Sizes of connectors and skills in the report are estimates from their text. The shares of input come from the token counts in the logs.

## Similar tools

- [squeez](https://docs.rs/crate/squeez) and [rtk](https://github.com/rtk-ai/rtk) also shorten command output, squeez by similarity as well as exact matches. They shorten much more, and so can also leave out something that mattered.
- [read-once](https://dev.to/boucle2026/read-once-a-claude-code-hook-that-stops-redundant-file-reads-4bjk) and [claude-context-optimizer](https://dev.to/egorfedorov/update-my-claude-code-token-optimizer-now-blocks-redundant-reads-heres-the-data-from-107-27lj) stop repeated use of the Read tool.
- [claude-usage-analyzer](https://github.com/SingggggYee/claude-usage-analyzer) reports on usage.

## License

MIT
