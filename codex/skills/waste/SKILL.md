---
name: waste
description: Show where the tokens of past Codex chats went and what to change. Use when the user asks where their tokens or usage went.
---

The `norepeat` program comes with this plugin. It is not on the path: run it from the shell by its full path, `bin/norepeat` (`bin\norepeat.exe` on Windows) in the plugin's folder, which is three levels above this file.

Run this once and don't open any log files yourself:

    norepeat scan --codex --top 5

Then tell the user, in a few plain sentences:

1. What took the most. The percentages are shares of all input tokens, over every turn.
2. If most input came from turns with more than 200K tokens: start a new chat for each new task, because every turn sends the whole chat again.
3. If images took a large share: every image Codex looks at is sent again on each later turn, so fewer or smaller ones cost less.
4. Connectors that cost tokens in every chat but were called rarely or never. Name each with its tokens and calls, and say they can be switched off in Codex's settings.
5. If few skills were ever used: that unused skills and plugins also sit in every chat and can be removed.
6. If there is a line about repeated output inside Codex's script tool: that is output Codex got twice and that this plugin can't remove there.

Rules:

- Say that reading the chat again is billed at a lower rate than new text, so percentages of tokens aren't percentages of the bill.
- Give only numbers from the output. Don't promise a saving.
- Don't switch off, remove or change anything unless the user asks.
