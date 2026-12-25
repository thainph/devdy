-- Per-server lazy-start override for stdio MCP servers (see commands/mcp_lazy.rs):
-- NULL = automatic (on for node/npx/python-style servers, off for native
-- binaries), 1 = always lazy, 0 = never.
ALTER TABLE mcp_servers ADD COLUMN lazy INTEGER;
