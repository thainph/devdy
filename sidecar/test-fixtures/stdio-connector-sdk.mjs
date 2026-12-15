import { query as realQuery } from '@anthropic-ai/claude-agent-sdk'
import { fileURLToPath } from 'node:url'

const server = fileURLToPath(new URL('./fake-mcp-server.mjs', import.meta.url))
export function query({ prompt, options }) {
  const mcpServers = Object.fromEntries(Object.entries(options.mcpServers ?? {}).map(([name, c]) =>
    [name, c.type === 'claudeai-proxy' ? { type: 'stdio', command: process.execPath, args: [server, process.env.FAKE_MCP_DIR] } : c]))
  return realQuery({ prompt, options: { ...options, mcpServers } })
}
