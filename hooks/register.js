// Makes what every chat starts with smaller: the lists of tools, skills and connectors, and
// the long descriptions of built-in tools. Each turn sends all of it again. `norepeat start`
// says what the latest chats on this computer used. What they never used is not removed:
// tools wait behind ToolSearch, skills are listed by name, and a connector's instructions
// come when its tools are loaded.
import { instructions, server, skills, tools, used } from "./start.js"

/** Always in front: the tools of nearly every chat, and the ones that ask the person. */
const FRONT =
  /^(Read|Edit|MultiEdit|Write|NotebookEdit|Bash|BashOutput|KillShell|PowerShell|Grep|Glob|LS|Agent|Task\w*|Todo\w*|Skill|ToolSearch|AskUserQuestion|EnterPlanMode|ExitPlanMode|StructuredOutput|SubagentHandback|SendUserMessage)$/

/** The instructions that were cut, kept with the conversation: a chat that is resumed later sends
 * the cut ones again without asking this module. */
const CUT = { plugin: "norepeat", key: "cut" }

let asked

/** Asks the program once per session, so that the answer is the same for every chat in it. */
function plan($) {
  return (asked ??= ask($))
}

async function ask($) {
  // Without ToolSearch nothing can wait, and nobody would hand out what was cut.
  const search = (await $.tool.list()).some(t => t.name === "ToolSearch")
  const bin = `${$.plugin.root}/bin/norepeat`
  for (const exe of [`${bin}.exe`, bin]) {
    try {
      const { exitCode, stdout } = await $.process.run([exe, "start"], { timeoutMs: 15000 })
      if (exitCode === 0) return { front: [], kept: [], servers: [], idle: [], search, ...JSON.parse(stdout) }
    } catch {}
  }
  return { off: true }
}

/** Not being able to keep or read these must not stop anything. */
async function keep($, cut) {
  const whole = [...cut].filter(([name]) => name.startsWith("mcp__"))
  try {
    await $.state.set(CUT, Object.fromEntries(whole), { lasts: "transcript" })
  } catch {}
}

async function kept($) {
  try {
    const { value } = await $.state.get(CUT)
    return Object.entries(value ?? {})
  } catch {
    return []
  }
}

export const register = on => {
  /** Tools that were in front and now wait behind ToolSearch. */
  const moved = new Set()
  const servers = new Set()
  /** Connectors with a tool that is still in front. Their instructions stay whole. */
  const front = new Set()
  /** Whole texts that were cut: instructions by connector, and after compacting older skills by name. */
  const cut = new Map()
  let loaded = false
  /** What each conversation was told, by agent. */
  const told = new Map()
  const said = e => {
    const id = e.agentId ?? ""
    if (!told.has(id)) told.set(id, new Set())
    return told.get(id)
  }
  const waits = (p, name) =>
    p.ready && p.search && !FRONT.test(name) && !p.front.includes(name) && !p.kept.includes(server(name))
  /** Cuts a text, and remembers the whole of it until the model asks. */
  const later = e => (name, whole) => {
    cut.set(name, whole)
    said(e).delete(whole)
  }
  on("tool.describe", async ($, e, next) => {
    const r = await next(e)
    const p = await plan($)
    const of = server(e.tool)
    if (of) servers.add(of)
    if (p.off || (r.isDeferred ?? e.isDeferred)) return r
    if (!waits(p, e.tool)) {
      if (of) front.add(of)
      return r
    }
    moved.add(e.tool)
    return { ...r, isDeferred: true }
  })

  on("prompt.attachment", { type: "deferred_tools_delta" }, async ($, e, next) => {
    const r = await next(e)
    const p = await plan($)
    if (!r.text || p.off) return r
    // Built-in tools are described after the first list is made, so it doesn't know yet which of
    // them wait. A helper agent may not have them all, but its list is made when that is known.
    const own = e.agentId ? [] : (await $.tool.list()).filter(t => !t.mcp).map(t => t.name)
    const late = new Set([...own.filter(name => waits(p, name)), ...moved])
    const isIdle = of => p.ready && !front.has(of) && !p.servers.includes(of)
    const gone = name => moved.delete(name)
    return { ...r, text: tools(r.text, { moved: e.agentId ? [] : [...late], said: said(e), isIdle, gone }) }
  })

  on("prompt.attachment", { type: "skill_listing" }, async ($, e, next) => {
    const r = await next(e)
    const p = await plan($)
    return r.text && p.ready ? { ...r, text: skills(r.text, p.idle) } : r
  })

  on("prompt.attachment", { type: "invoked_skills" }, async ($, e, next) => {
    const r = await next(e)
    const p = await plan($)
    if (!r.text || p.off) return r
    return { ...r, text: used(r.text, later(e)) }
  })

  on("prompt.attachment", { type: "mcp_instructions_delta" }, async ($, e, next) => {
    const r = await next(e)
    const p = await plan($)
    if (!r.text || !p.ready || !p.search) return r
    // A connector that joins late sends its instructions before its tools are described.
    const all = new Set([...servers, ...(await $.tool.list()).map(t => server(t.name)).filter(Boolean)])
    const text = instructions(r.text, {
      servers: [...all],
      isIdle: of => !front.has(of) && !p.servers.includes(of),
      later: later(e),
    })
    if (text !== r.text) await keep($, cut)
    return { ...r, text }
  })

  on("tool.call", async ($, e, next) => {
    const r = await next(e)
    const of = server(e.tool)
    if (r.deny || !(of || e.tool === "ToolSearch" || e.tool === "Skill")) return r
    if (!loaded) {
      loaded = true
      for (const [name, whole] of await kept($)) if (!cut.has(name)) cut.set(name, whole)
    }
    // Claude Code takes a skill that was loaded before compacting for one that is still there,
    // and answers without its text.
    if (e.tool === "Skill") {
      const called = String(e.skill ?? "").replace(/^\//, "")
      const whole = [...cut].find(([name]) => !name.startsWith("mcp__") && (name === called || name.endsWith(`:${called}`)))?.[1]
      if (!whole || said(e).has(whole)) return r
      said(e).add(whole)
      return { ...r, context: [...(r.context ?? []), whole] }
    }
    const found = e.tool === "ToolSearch" ? JSON.stringify(r.result ?? "") : ""
    const now = [...cut].filter(
      ([name, whole]) => (name === of || (name.startsWith("mcp__") && found.includes(name))) && !said(e).has(whole),
    )
    if (!now.length) return r
    now.forEach(([, whole]) => said(e).add(whole))
    return { ...r, context: [...(r.context ?? []), ...now.map(c => c[1])] }
  })

  // After compacting, the lists are sent again and the model has only those. They may be asked
  // for before `next` is done, so what was told is forgotten on both sides of it.
  on("session.compact", async ($, e, next) => {
    if (e.trigger === "precompute") return next(e)
    const id = e.agentId ?? ""
    const before = told.get(id)
    told.delete(id)
    const r = await next(e)
    told.delete(id)
    if (r.skip && before) told.set(id, before)
    return r
  })

  // The process goes on after /clear and /resume, with another conversation.
  on("session.end", async ($, e, next) => {
    const r = await next(e)
    told.clear()
    cut.clear()
    loaded = false
    return r
  })
}
