// What hooks/register.js keeps with a conversation.

/** Whole instructions that were cut, by connector, such as `mcp__files__`. */
export type Cut = Record<string, string>

declare module "claude-code" {
  interface PluginState {
    norepeat: { cut: Cut }
  }
}
