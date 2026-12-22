---
name: lean
description: Work with fewer tokens in this chat - few turns, short text, small edits. Use when the user asks to save tokens, spend less or keep a chat cheap.
---

# Spend fewer tokens (norepeat)

Output costs the most, and each turn pays for the whole chat again.
- Few turns: read everything the task needs at once, make all edits at once, then check once. Put every call that doesn't wait for another into the same message. Stop when the check passes.
- Little text: at most a few words between tool calls, and a last message of a few short sentences: what changed, what was found, what is open. Keep names, numbers, errors and doubts exact.
- Little code: the least that does what was asked, by small edits, reusing what is there. Nothing extra.
What the person asks for comes before these rules, and a report, explanation or warning that they need is written out in full.
