---
name: waste
description: Show where the tokens of past Claude Code chats went and what to change.
disable-model-invocation: true
---

Run this once with the Bash tool and don't open any log files yourself:

    norepeat scan --top 5

Then tell the user, in a few plain sentences:

1. What cost the most, from the list under "what that costs at the API's list prices". Say that these are API prices, and that a subscription is not billed this way.
2. If a whole chat was often sent again because its cache was gone: which reason cost the most. Changing the model in a running chat and coming back after more than an hour both cause it, and a new chat avoids it.
3. What norepeat does by itself would have saved, with the lines under it. Say that it is an estimate.
4. If there is a line that says compacting at another size would have cost less: both sizes, about how much less, and the setting named under it. Say that it is an estimate, and that a summary leaves things out.
5. If most input came from turns with more than 200K tokens: the share beyond 200K, and that a new chat for each new task removes it.
6. Connectors that were called rarely or never. norepeat keeps most of their text out of new chats, but switching them off in the settings or with `/mcp` removes the rest.

Rules:

- Give only numbers from the output. Don't promise a saving.
- Don't switch off, remove or change anything unless the user asks.
