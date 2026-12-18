// What a chat starts with, made smaller. Text in, text out.

/** The connector part of a tool's name: `mcp__files__read` gives `mcp__files__`. */
export const server = name => /^mcp__.+?__(?=[^_])/.exec(name)?.[0] ?? ""

/** How a connector's tools spell its name: `claude.ai Docs` gives `mcp__claude_ai_Docs__`. */
export const prefix = title => `mcp__${title.trim().replace(/[^a-zA-Z0-9_-]/g, "_")}__`

/** The same without repeated underscores, which some names lose on the way and some don't. */
const plain = of => of.replace(/_+/g, "_")

const LIST = /^The following deferred tools are (now )?available via ToolSearch/
const READY = /^The following tools just became available and are ready to use/
const FOLDED =
  'mcp__x__{a, b} stands for mcp__x__a and mcp__x__b. ToolSearch needs whole names: "select:mcp__x__a,mcp__x__b".'
const MANY = 24
/** Marks a name that Claude Code itself listed. */
const LISTED = "listed "

/** `a_x, a_y, a_z, b` as `a_* (3), b`. */
function families(names) {
  const by = new Map()
  for (const name of names) {
    const first = name.split("_")[0]
    by.set(first, [...(by.get(first) ?? []), name])
  }
  return [...by].flatMap(([first, all]) => (all.length < 3 ? all : [`${first}_* (${all.length})`])).join(", ")
}

/** The word of a connector's name that ToolSearch finds it by. It looks for single words. */
const word = of =>
  of
    .slice(5, -2)
    .split("_")
    .reduce((a, b) => (b.length > a.length ? b : a))

/** Names of one connector on one line; of one that is not used and has many tools, only their families. */
function fold(names, isIdle) {
  const out = []
  const by = new Map()
  for (const name of names) {
    const of = /^mcp__\S+$/.test(name) ? server(name) : ""
    if (!of) out.push(name)
    else if (by.has(of)) by.get(of).push(name.slice(of.length))
    else {
      by.set(of, [name.slice(of.length)])
      out.push(of)
    }
  }
  let folded = false
  const lines = out.map(line => {
    const all = by.get(line)
    if (!all) return line
    if (all.length > MANY && isIdle(line))
      return `${line}* is ${all.length} tools, to find with ToolSearch by "+${word(line)} keyword": ${families(all)}`
    folded ||= all.length > 2
    return all.length > 2 ? `${line}{${all.join(", ")}}` : all.map(name => line + name).join("\n")
  })
  return { lines, folded }
}

/** The name in a line of a list. Some names come with a line about when to use the tool. */
const bare = line => line.split(":")[0]

/**
 * The note about tools that load when they are needed. `moved` are tools that wait now and are
 * not named yet. `said` holds what this conversation was told before: names and paragraphs in it
 * are left out, and what is told now goes in. `gone` gets the names of tools that went away.
 */
export function tools(text, { moved = [], said = new Set(), isIdle = () => false, gone = () => {} } = {}) {
  const waiting = new Set(moved)
  const parts = text.split("\n\n").map(part => [part, ...part.split("\n")])
  const away = parts.filter(([, first]) => !LIST.test(first) && !READY.test(first)).flatMap(p => p.slice(2))
  for (const name of away) {
    said.delete(name)
    said.delete(LISTED + name)
    waiting.delete(name)
    gone(name)
  }
  // Claude Code names a tool once. If it does so again, the conversation is not the one it was
  // before: it was cleared, rewound or compacted, and nothing that was told is still there.
  const listed = parts.filter(([, first]) => LIST.test(first)).flatMap(p => p.slice(2)).filter(Boolean)
  if (listed.some(line => said.has(LISTED + bare(line)))) said.clear()
  listed.forEach(line => said.add(LISTED + bare(line)))

  const out = []
  let head = ""
  for (const [part, first, ...names] of parts) {
    if (LIST.test(first)) head = first
    else if (READY.test(first)) {
      const still = names.filter(name => !waiting.has(name))
      if (still.length) out.push([first, ...still].join("\n"))
      for (const name of still) {
        said.delete(name)
        said.delete(LISTED + name)
      }
    } else {
      if (part && !said.has(part)) out.push(part)
      said.add(part)
    }
  }
  const named = new Set(listed.map(bare))
  const fresh = [...[...waiting].filter(name => !named.has(name)), ...listed].filter(line => !said.has(bare(line)))
  const now = new Set(fresh.map(bare))
  // A tool that is back can go away again, and then the same note is news.
  for (const note of said) if (note.split("\n").slice(1).some(name => now.has(name))) said.delete(note)
  now.forEach(name => said.add(name))
  if (fresh.length) {
    const { lines, folded } = fold(fresh, isIdle)
    const note = folded && !said.has(FOLDED) ? [FOLDED] : []
    note.forEach(line => said.add(line))
    head ||= "The following deferred tools are now available via ToolSearch. Load them with it before calling them:"
    out.unshift([head, ...lines].join("\n"), ...note)
  }
  return out.join("\n\n") || null
}

/** Skills that are never used keep their name and lose their description. */
export function skills(text, idle) {
  const drop = new Set(idle)
  const out = []
  const names = []
  let last = -1
  let dropping = false
  for (const line of text.split("\n")) {
    const name = /^- ([\w.-]+(?::[\w.-]+)*)(?: \([^)]*\))?(?:: |:?$)/.exec(line)?.[1]
    if (name) {
      dropping = drop.has(name)
      if (dropping) names.push(name)
    } else if (!line) dropping = false
    if (dropping) continue
    out.push(line)
    if (name || (line && last === out.length - 1)) last = out.length
  }
  if (names.length < 3) return text
  const note = `- More skills, named only because the latest chats here did not use them. The Skill tool runs them the same way: ${names.join(", ")}`
  out.splice(last < 0 ? out.length : last, 0, note)
  return out.join("\n")
}

/**
 * The connectors' own instructions. One whose connector is not used keeps its beginning;
 * `later` receives the whole text, for when the model first uses it.
 */
export function instructions(text, { servers, isIdle, later }, keep = 160) {
  const names = new Map(servers.map(of => [plain(of), of]))
  // A heading that names no connector may be part of the instructions before it, or a connector
  // whose tools are not known yet. So that part is never cut.
  return text
    .split(/^(?=## )/m)
    .map(text => {
      const title = /^## (.+)\n/.exec(text)?.[1]
      const of = title && names.get(plain(prefix(title)))
      if (!of || text.length < keep * 3 || !isIdle(of)) return text
      later(of, `Instructions of a connector, which were cut at the start of this chat:\n${text.trim()}`)
      const start = text.indexOf("\n") + 1
      // The app puts the connector's name in front of its instructions. That stays.
      const name = /^This connector is named .*\n+/.exec(text.slice(start))?.[0].length ?? 0
      const head = text.slice(0, start + name + keep).replace(/\s+\S*$/, "")
      return `${head} ... [norepeat: cut here, the rest comes when one of its tools is loaded]\n\n`
    })
    .join("")
}

/**
 * After compacting, every skill used so far is sent again in full, the latest first. The two
 * latest stay whole; of the older ones, the beginning is enough to know what they were.
 * `later` gets the name and whole text of each one that was cut.
 */
export function used(text, later, whole = 2, keep = 900) {
  const parts = text.split(/^(?=### Skill: )/m)
  const intro = parts[0].startsWith("### Skill: ") ? "" : parts.shift()
  const out = parts.map((part, i) => {
    if (i < whole || part.length < keep * 2) return part
    const head = part.slice(0, keep).replace(/\s+\S*$/, "")
    const name = /^### Skill: (.*)/.exec(part)[1].trim()
    later(name, part.trim())
    return `${head} ...\n\n[norepeat: cut here, ${part.length - head.length} characters more. If the work needs this skill again, call the Skill tool with "${name}" and the whole text comes with the answer.]\n\n`
  })
  return intro + out.join("")
}
