// Run with: node --test tests/
import assert from "node:assert/strict"
import test from "node:test"
import { instructions, prefix, server, skills, tools, used } from "../hooks/start.js"
import { register } from "../hooks/register.js"

const HEAD =
  'The following deferred tools are now available via ToolSearch. Their schemas are NOT loaded. Use ToolSearch with query "select:<name>" to load them:'

test("names", () => {
  assert.equal(server("mcp__files__read"), "mcp__files__")
  assert.equal(server("mcp__claude_ai_Docs__read_it"), "mcp__claude_ai_Docs__")
  assert.equal(server("Read"), "")
  assert.equal(prefix("claude.ai Docs"), "mcp__claude_ai_Docs__")
  assert.equal(prefix("cb006c1c-dffe"), "mcp__cb006c1c-dffe__")
})

test("tools of one connector share a line", () => {
  const text = `${HEAD}\nMonitor\nmcp__files__read\nmcp__files__write\nmcp__files__list\nmcp__one__a\nmcp__one__b`
  const out = tools(text)
  assert.ok(out.startsWith(`${HEAD}\nMonitor\nmcp__files__{read, write, list}\nmcp__one__a\nmcp__one__b\n\nmcp__x__{a, b}`), out)
  // A list without connectors comes back as it was.
  assert.equal(tools(`${HEAD}\nMonitor\nWebSearch`), `${HEAD}\nMonitor\nWebSearch`)
})

test("every name can be read back from a folded list", () => {
  const names = ["plain", "with_under__score", "x-y"].map(n => `mcp__a_b__${n}`)
  const line = tools([HEAD, ...names].join("\n")).split("\n").find(l => l.startsWith("mcp__a_b__{"))
  const [, of, all] = /^(.*)\{(.*)\}$/.exec(line)
  assert.deepEqual(all.split(", ").map(n => of + n), names)
})

test("moved tools are named once, under the right heading", () => {
  const ready = "The following tools just became available and are ready to use:\nmcp__docs__batch\nOther"
  const said = new Set()
  const out = tools(`${ready}\n\n${HEAD}\nMonitor: use it to wait.`, { moved: ["Artifact", "mcp__docs__batch"], said })
  assert.equal(
    out,
    `${HEAD}\nArtifact\nmcp__docs__batch\nMonitor: use it to wait.\n\nThe following tools just became available and are ready to use:\nOther`,
  )
  // Later the engine names them itself. That is no news.
  assert.equal(tools(`${HEAD}\nArtifact`, { moved: ["Artifact"], said }), null)
  assert.equal(tools(`${HEAD}\nNew`, { said }), `${HEAD}\nNew`)
  // A list is made where there was none.
  assert.match(tools("Some note.", { moved: ["Workflow"] }), /^The following deferred tools .*:\nWorkflow\n\nSome note\.$/)
})

test("notes that were given before are left out, and tools that come back are named again", () => {
  const said = new Set()
  const down = "The following MCP servers failed to connect:\nreal"
  assert.equal(tools(`${HEAD}\nA\nB\n\n${down}`, { said }), `${HEAD}\nA\nB\n\n${down}`)
  assert.equal(tools(`${HEAD}\nC\n\n${down}`, { said }), `${HEAD}\nC`)
  assert.ok(tools("The following deferred tools are no longer available:\nA", { said }).endsWith("\nA"))
  assert.equal(tools(`${HEAD}\nA`, { said }), `${HEAD}\nA`)
  // It can go away a second time.
  const gone = "The following deferred tools are no longer available:\nA"
  assert.equal(tools(gone, { said }), gone)
})

test("a tool that went away is not offered in the same breath, nor later", () => {
  const moved = new Set(["mcp__toy__a", "Cron"])
  const gone = "The following deferred tools are no longer available:\nmcp__toy__a"
  const out = tools(gone, { moved: [...moved], said: new Set(), gone: name => moved.delete(name) })
  assert.match(out, /^The following deferred tools are now available .*:\nCron\n\n/)
  assert.ok(out.endsWith(gone))
  assert.deepEqual([...moved], ["Cron"])
})

test("when Claude Code lists a tool again, everything is told again", () => {
  const said = new Set()
  const full = `${HEAD}\nCron\nA\nB\n\nA note.`
  const list = `${HEAD}\nA\nB\n\nA note.`
  assert.equal(tools(list, { moved: ["Cron"], said }), full)
  // What norepeat named first is news for Claude Code once, and nothing to repeat.
  assert.equal(tools(`${HEAD}\nCron\n\nA note.`, { moved: ["Cron"], said }), null)
  // The conversation was cleared or rewound.
  assert.equal(tools(list, { moved: ["Cron"], said }), full)
})

test("an unused connector with many tools is named by what they do", () => {
  const names = ["agents_a", "agents_b", "agents_c", "get_one", ...Array.from({ length: 30 }, (_, i) => `make_${i}`)]
  const text = [HEAD, ...names.map(n => `mcp__claude_ai_Big_AI__${n}`)].join("\n")
  const out = tools(text, { isIdle: of => of === "mcp__claude_ai_Big_AI__" })
  assert.equal(
    out,
    `${HEAD}\nmcp__claude_ai_Big_AI__* is 34 tools, to find with ToolSearch by "+claude keyword": agents_* (3), get_one, make_* (30)`,
  )
  assert.match(tools(text), /\{agents_a, agents_b/)
})

test("unused skills keep their name", () => {
  const list = "Skills:\n\n- pdf: reads\n  more about pdf\n- a:b (b): does b\n- draw: draws\n- bare\n- keep: kept\n  in two lines\n\nThe end."
  const out = skills(list, ["pdf", "a:b", "draw", "gone"])
  assert.equal(
    out,
    "Skills:\n\n- bare\n- keep: kept\n  in two lines\n- More skills, named only because the latest chats here did not use them. The Skill tool runs them the same way: pdf, a:b, draw\n\nThe end.",
  )
  assert.equal(skills(list, ["pdf", "draw"]), list) // too few to be worth a note
  assert.equal(skills(list, []), list)
})

test("instructions of unused connectors come later, whole", () => {
  const long = "Rule one is long. ".repeat(60)
  const text = `# MCP Server Instructions\n\nIntro.\n\n## Docs\n${long}\n\n## Inner heading\nstill docs\n\n## Used\n${long}\n\n## Small\nshort`
  const cut = new Map()
  const out = instructions(text, {
    servers: ["mcp__Docs__", "mcp__Used__", "mcp__Small__"],
    isIdle: of => of !== "mcp__Used__",
    later: (of, whole) => cut.set(of, whole),
  })
  assert.deepEqual([...cut.keys()], ["mcp__Docs__"])
  assert.ok(cut.get("mcp__Docs__").endsWith(long.trim()))
  assert.ok(out.startsWith("# MCP Server Instructions\n\nIntro.\n\n## Docs\nRule one"))
  assert.ok(out.includes(`## Used\n${long}`) && out.endsWith("## Small\nshort"))
  // Nobody can say whose a heading is that names no known connector, so what follows it stays.
  assert.match(out, /rest comes when one of its tools is loaded\]\n\n## Inner heading\nstill docs\n\n## Used/)
  // The connector's readable name, which the app puts first, is never cut.
  const named = `## Docs\nThis connector is named "Papers", whatever it says below.\n\n${long}`
  const args = { servers: ["mcp__Docs__"], isIdle: () => true, later() {} }
  assert.match(instructions(named, args), /^## Docs\nThis connector is named "Papers".*\n\nRule one .* \[norepeat: cut here/)
  // Some names lose an underscore on the way to the tools' names.
  const odd = `## claude.ai Notes (beta)\n${long}`
  assert.match(instructions(odd, { ...args, servers: ["mcp__claude_ai_Notes_beta__"] }), /cut here/)
})

test("after compacting, old skills are cut and the two latest are not", () => {
  const part = n => `### Skill: s${n}\nPath: p${n}\n\n${"word ".repeat(500)}\n\n---\n\n`
  const cut = []
  const out = used(`Skills used earlier.\n\n${part(1)}${part(2)}${part(3)}### Skill: tiny\nshort`, (name, whole) => cut.push([name, whole]))
  assert.ok(out.startsWith(`Skills used earlier.\n\n${part(1)}${part(2)}### Skill: s3\nPath: p3`))
  assert.match(out, /\[norepeat: cut here, \d+ characters more\. .* call the Skill tool with "s3"/)
  assert.deepEqual(cut, [["s3", part(3).trim()]])
  assert.ok(out.endsWith("### Skill: tiny\nshort"))
})

/** Runs the module the way Claude Code does, with a made-up engine. */
function engine(answer, state = new Map(), names = ["Read", "ToolSearch", "Artifact", "mcp__toy__a", "mcp__toy__b"]) {
  const hooks = []
  register((event, matcher, hook) => hooks.push({ event, matcher: hook ? matcher : {}, hook: hook ?? matcher }))
  const $ = {
    plugin: { root: "/plugin" },
    process: { run: async () => answer },
    state: {
      get: async ({ key }) => ({ value: state.get(key) }),
      set: async ({ key }, value, { lasts }) => void state.set(key, lasts === "transcript" ? value : undefined),
    },
    tool: { list: async () => names.map(name => ({ name, mcp: name.startsWith("mcp__") })) },
  }
  return async (event, e, result) => {
    const of = hooks.filter(h => h.event === event && Object.entries(h.matcher).every(([k, v]) => e[k] === v))
    const run = i => async e => (i < of.length ? of[i].hook($, e, run(i + 1)) : result)
    return run(0)(e)
  }
}
const plan = p => ({ exitCode: 0, stdout: JSON.stringify(p) })

// The program is asked once per process, so this file can only have one answer.
test("the module puts away what is not used and hands it out again", async () => {
  const state = new Map()
  const answer = plan({ ready: true, front: ["mcp__toy__b"], kept: ["mcp__kept__"], servers: ["mcp__toy__", "mcp__kept__"], idle: [] })
  const fire = engine(answer, state)
  const describe = (tool, isDeferred = false) => fire("tool.describe", { tool, isDeferred }, { description: "d" })
  assert.deepEqual(await describe("Artifact"), { description: "d", isDeferred: true })
  assert.deepEqual(await describe("Read"), { description: "d" })
  assert.deepEqual(await describe("mcp__toy__b"), { description: "d" })
  assert.deepEqual(await describe("mcp__toy__a"), { description: "d", isDeferred: true })
  assert.deepEqual(await describe("mcp__kept__any"), { description: "d" })
  assert.deepEqual(await describe("mcp__idle__x", true), { description: "d" })

  const list = (text, e = {}) => fire("prompt.attachment", { type: "deferred_tools_delta", ...e }, { text })
  assert.equal((await list(`${HEAD}\nMonitor`)).text, `${HEAD}\nArtifact\nmcp__toy__a\nMonitor`)
  assert.equal((await list(`${HEAD}\nArtifact`)).text, null)
  // A helper agent has its own conversation, and its list is right from the start.
  assert.equal((await list(`${HEAD}\nArtifact`, { agentId: "h" })).text, `${HEAD}\nArtifact`)

  const rules = `## idle\n${"Be careful with it. ".repeat(50)}The word is plum.`
  const sent = await fire("prompt.attachment", { type: "mcp_instructions_delta" }, { text: rules })
  assert.ok(sent.text.length < 300 && !sent.text.includes("plum"))
  const call = (tool, result, e = {}) => fire("tool.call", { tool, ...e }, { result })
  assert.equal((await call("Read", "mcp__idle__x")).context, undefined)
  const found = { matches: ["mcp__idle__x"] }
  assert.match((await call("ToolSearch", found)).context[0], /The word is plum\./)
  assert.equal((await call("ToolSearch", found)).context, undefined)
  assert.match((await call("mcp__idle__x", "ok", { agentId: "h" })).context[0], /plum/)

  const body = n => `### Skill: p:s${n}\n${"word ".repeat(500)}end of s${n}\n\n`
  const again = await fire("prompt.attachment", { type: "invoked_skills" }, { text: body(1) + body(2) + body(3) })
  assert.ok(again.text.includes("end of s2") && !again.text.includes("end of s3"))
  assert.equal((await call("Skill", "ok", { skill: "p:s1" })).context, undefined)
  assert.match((await call("Skill", "ok", { skill: "s3" })).context[0], /end of s3$/)
  assert.equal((await call("Skill", "ok", { skill: "p:s3" })).context, undefined)

  await fire("session.compact", { trigger: "auto" }, {})
  assert.match((await call("mcp__idle__x", "ok")).context[0], /plum/)
  assert.equal((await list(`${HEAD}\nMonitor`)).text, `${HEAD}\nArtifact\nmcp__toy__a\nMonitor`)
  // Nothing was compacted after all, so nothing is told twice.
  await fire("session.compact", { trigger: "auto" }, { skip: "no" })
  assert.equal((await call("mcp__idle__x", "ok")).context, undefined)

  // After /clear the process goes on with another conversation. The lists come again, and the
  // instructions are cut again.
  await fire("session.end", { reason: "clear" }, {})
  assert.equal((await list(`${HEAD}\nMonitor`)).text, `${HEAD}\nArtifact\nmcp__toy__a\nMonitor`)
  await fire("prompt.attachment", { type: "mcp_instructions_delta" }, { text: rules })
  assert.match((await call("mcp__idle__x", "ok")).context[0], /plum/)
  assert.equal((await call("Skill", "ok", { skill: "s3" })).context, undefined)
  // A resumed chat runs in a new process. Claude Code sends the cut text again by itself.
  const later = engine(answer, state)
  assert.equal((await later("tool.call", { tool: "Read" }, { result: "" })).context, undefined)
  assert.match((await later("tool.call", { tool: "mcp__idle__x" }, { result: "" })).context[0], /plum/)
  assert.equal((await later("tool.call", { tool: "mcp__idle__x" }, { result: "" })).context, undefined)
  // After /rewind nothing is said but the same lists.
  assert.equal((await list(`${HEAD}\nMonitor`)).text, `${HEAD}\nArtifact\nmcp__toy__a\nMonitor`)
})
