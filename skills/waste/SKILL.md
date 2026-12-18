---
name: waste
description: Show where the tokens of past Claude Code chats went and what to change.
disable-model-invocation: true
---

Run this once with the Bash tool and don't open any log files yourself:

    norepeat scan --top 5

Then tell the user, in a few plain sentences:

1. What took the most. The percentages are shares of all input tokens, over every turn.
2. Connectors that cost tokens in every chat but were called rarely or never. Name each with its tokens and calls, and say they can be switched off in the settings or with `/mcp`.
3. If few skills were ever used: that unused skills and plugins also sit in every chat, and can be removed or switched off with `/plugin`.
4. If most input came from turns with more than 200K tokens: give the share that was beyond 200K, and say that a new chat for each new task, or `/compact`, removes it, because every turn sends the whole chat again.
5. What norepeat does by itself would have saved, from the two lines under that heading.

Rules:

- Say that reading the chat again is billed at a lower rate than new text, so percentages of tokens aren't percentages of the bill.
- Give only numbers from the output. Don't promise a saving.
- Don't switch off, remove or change anything unless the user asks.
