# norepeat

A plugin for Claude Code and Codex that saves tokens by itself, and a report that shows where your tokens really go. Written in Rust. It runs on your computer and sends nothing anywhere.

It does four things:

1. **Stops repeats.** When a tool returns something Claude already has in the chat, Claude gets one line that points to it instead. If a file changed, Claude gets only the changed part.
2. **Makes large command output smaller.** A build or a test run prints hundreds of lines that then stay in the chat for every later turn. Claude gets the start, the end and the lines that look like errors or warnings. The whole output is kept in a file that Claude can read from if it needs more.
3. **Finds waste.** `/norepeat:waste` reads your past chats and shows what took the most tokens, including connectors and skills that sit in every chat and are never used. In Claude Code you also get a short note when a chat has grown by another 200K tokens, because every message sends the whole chat again.
4. **Makes Blender work shorter.** When you mention Blender, Claude is told to use [blendpeek](blendpeek/README.md), which is included: it builds scenes from short text instead of Python, and prints summaries of `.blend` files.

It does the same in Codex, with one exception: the Codex desktop app runs its commands in a way that doesn't let a plugin shorten their results. See [Codex](#codex).

## What it looks like

Claude reads a file, changes line 30, and runs `cat a.js`. Without the plugin, the whole file comes back. With it:

```text
[norepeat: 29 lines skipped, identical to lines 1-29 of Read of src/a.js]
export const value30 = compute(30, "changed");
[norepeat: 30 lines skipped, identical to lines 31-60 of Read of src/a.js]
```

Claude runs a build that prints 2,000 lines with one error in the middle. With the plugin it gets 54 of them:

```text
   Compiling crate-1 v0.1.0
   ... 24 more lines from the start
[norepeat: 674 lines left out]
   Compiling crate-699 v0.6.0
src/a.rs:10: error[E0308]: mismatched types
  expected u32
   Compiling crate-702 v0.7.0
[norepeat: 1272 lines left out]
   ... the last 25 lines
[norepeat: 54 of 2000 lines are shown: the start, the end, and lines that look like errors or
warnings. ... The whole output is in <the plugin's data folder>/full/3f9a....txt. To see more, use
Read with offset and limit, or Grep, on that file.]
```

## How much it saves

It depends on what you do, so run the report on your own chats. Measured here:

- **The automatic part: 1.1% of all input tokens.** That is over the chats of one heavy user (about 24,000 turns, 7.6 billion input tokens), counted by replaying the plugin over the logs. 0.8% comes from large command output: 409 results, which lost 59% of their text. 0.3% comes from repeats: 263 results. The share is small because results of shell commands were only 11% of all input there, and most of them are short, or are files and listings that are left whole.
- **Why repeats are few.** Claude Code already avoids reading an unchanged file twice, so what is left are files printed through the shell, changed files and repeated command output. In chats from the Codex desktop app (about 2,100 turns), 1.6% of all input was repeated output, and there the plugin can't remove it.
- **Long chats: the largest part, and yours to act on.** In the same Claude Code chats, 87% of all input came from turns with more than 200K tokens in the chat. The part of each turn beyond 200K was 42% of all input, and beyond 400K it was 14%. A new chat for a new task, or `/compact`, is what removes that. The plugin only tells you when a chat gets there. `claude --autocompact <tokens>` makes Claude Code compact at a size you choose.
- **Connectors and skills: more, but you have to act.** In the same chats, 36% of all input was what each chat starts with: tools, connectors, skills, instructions and, after compacting, the summary. Every turn sends all of that again. Only 33 of 166 skills had ever been used, and the other 133 took about 7,900 tokens of every turn, 2.5% of an average one. Connectors called fewer than 10 times took another 3.6%. The report lists what you can switch off.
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

Stopping repeats, smaller command output and the Blender hint need nothing from you. For the rest:

| | |
|---|---|
| `/norepeat:waste` | Claude runs the report and tells you what to change |
| `norepeat scan` | the report itself. `--top 20` lists more single results, `--top 0` none |
| `norepeat scan --codex` | the same report for Codex chats |
| `norepeat saved` | what has been saved since you installed the plugin |
| `NOREPEAT_OFF=1` | environment variable that switches the automatic part off |
| `NOREPEAT_SHRINK=off` | leaves large command output whole. It can also change the limits, for example `lines=200,chars=15000,head=60,tail=60,trouble=40`. `norepeat scan` uses the same limits, so you can try them on your past chats first |
| `NOREPEAT_QUIET=1` | no note about long chats |

Large output means more than 80 lines or 6,000 characters. 25 lines stay from each end, and up to 30 from the middle around lines with words such as `error`, `warning` or `failed`.

Uninstall with `/plugin uninstall norepeat@norepeat`.

## Codex

Add the plugin from a terminal, then start a new chat:

```sh
codex plugin marketplace add zhoskicoder/norepeat
codex plugin add norepeat@norepeat
```

Codex doesn't run a plugin's hooks until you have looked at them. Approve the five norepeat hooks once: type `/hooks` in the terminal version, or open **Settings > Hooks** in the desktop app. Codex asks again after each update of the plugin. On macOS and Linux, build the two programs first, as described under [Install](#install).

What is different in Codex:

- **Repeats are stopped, and large output is made smaller, only where Codex runs a command itself.** That is the default in the terminal version. The desktop app runs its commands from inside a script tool. A hook's text reaches the model there, but the script still gets the original result, so there is nothing a plugin can shorten. norepeat leaves those calls alone, and the report shows how much repeated output there was.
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
- **Nothing is cut without a copy.** Before large output is made smaller, all of it is written to a file, and the last line Claude gets names that file. If the file can't be written, nothing is cut. Every place where lines were left out is marked with their number.
- **What you asked to see stays whole.** Commands that print a file, a diff, a listing or search results (`cat`, `Get-Content`, `git diff`, `git log`, `ls`, `find`, `grep`, `rg` and others) are never made smaller, and neither is output Claude already cut to size itself, as in `cargo test | tail -50`. Only repeats are removed from those. Results of Read, Grep and connectors are never made smaller either.
- **Small savings are skipped.** Nothing is replaced unless it saves at least 1,000 characters, because one extra call by a confused Claude would cost more.
- **Errors do nothing.** If anything goes wrong, the original output goes through unchanged. Nothing is ever blocked.
- **What is stored.** For each chat, the plugin keeps hashes of lines and short labels such as `Read of src/a.js` or the first 80 characters of a command, in its own data folder. The whole text of command output that was made smaller is kept there too, in the `full` folder. Files untouched for three days are deleted when a chat starts. Nothing leaves your computer.

## How it works

Claude Code runs `norepeat hook` after each tool call (a `PostToolUse` hook) and passes the result as JSON. If the plugin finds a repeat, it returns the shorter text as `updatedToolOutput`. Older versions of Claude Code ignore that for some tools; this was tested with 2.1.332 on Windows. Covered are Read, Bash, PowerShell, Grep, WebFetch and connector (MCP) tools, and what Claude wrote with Write and Edit counts as seen. Output of Bash and PowerShell is made smaller first, and only what Claude was then shown counts as seen. Claude Code already cuts shell output above 30,000 characters by itself, and the plugin leaves that alone.

The note about a long chat comes from the `UserPromptSubmit` hook. It reads the size of the last turn from the end of the chat's log and returns a `systemMessage`, which Claude Code shows to you and not to Claude, so it costs no tokens.

Codex runs `norepeat hook --codex` the same way. It has no field for a changed result, so the shorter text is returned as the hook's message with `continue: false`, which Codex shows the model in place of the result. Calls made from Codex's script tool have ids that start with `exec-`, and for those the program does nothing.

## Limitations

- It can't shrink what is already in the chat, what a chat starts with, or Claude's own words. In the chats measured here those were most of the input.
- A line from the middle of large output that matters but has none of the trouble words is left out, and Claude has to read it from the file, which costs a turn. How often that happens has not been measured.
- Smaller command output and the note about long chats were tested with the program's own tests and by replaying past chats, not yet in a live chat.
- The plugin's own cost is two short skill descriptions in each chat, about 60 tokens, and about 10 milliseconds per tool call.
- The report reads Claude Code's and Codex's log files, whose formats aren't documented and may change.
- Sizes of connectors and skills in the report are estimates from their text. The shares of input come from the token counts in the logs.

## Similar tools

- [squeez](https://docs.rs/crate/squeez) and [rtk](https://github.com/rtk-ai/rtk) also shorten command output, squeez by similarity as well as exact matches, rtk by rewriting the command with a filter made for each program. They shorten much more, and so can also leave out something that mattered.
- [token-optimizer-mcp](https://github.com/ooples/token-optimizer-mcp) does more: hooks, a proxy and its own tools, with caching and diffs on repeated reads. It needs Node.js. Its numbers come from benchmark tasks and count tool output only; the numbers here count all input over one person's real chats, so the two can't be compared directly. The two have not been run side by side.
- [read-once](https://dev.to/boucle2026/read-once-a-claude-code-hook-that-stops-redundant-file-reads-4bjk) and [claude-context-optimizer](https://dev.to/egorfedorov/update-my-claude-code-token-optimizer-now-blocks-redundant-reads-heres-the-data-from-107-27lj) stop repeated use of the Read tool.
- [claude-usage-analyzer](https://github.com/SingggggYee/claude-usage-analyzer) reports on usage.

## License

MIT
