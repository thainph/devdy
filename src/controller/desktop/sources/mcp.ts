/**
 * The web MCP pane's data (host feature `mcp_admin`, see
 * src/lib/remoteDesktop/mcp.ts): the Host's `mcp_servers` list and the writes
 * the desktop's MCP screen makes. The Host answers every write with the fresh
 * list before its ack, so nothing is re-fetched by hand. Secret values typed
 * here go to the Host once and are never kept, logged or read back.
 */
import { computed, reactive } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  FEATURE_MCP_ADMIN,
  mcpBuiltinSetEnabledCmd,
  mcpListCmd,
  mcpServerCreateCmd,
  mcpServerDeleteCmd,
  mcpServerSetEnabledCmd,
  mcpServerTestCmd,
  mcpServerUpdateCmd,
  serverFromWire,
  type McpServersKind,
} from '@/lib/remoteDesktop/mcp'
import type { McpServerFull, McpServerPayload, McpTestPayload, McpTestResult } from '@/lib/mcpRows'
import { FEATURE_DATA, hostHas, type CmdPayload } from '../../protocol'
import type { ControllerSession } from '../../session'

export interface McpOutcome {
  ok: boolean
  /** The refusal, already a sentence; null when accepted. */
  error: string | null
  /** What a create made (the new server's id). */
  itemId: string | null
}

/** How long a connection test may take on the Host (its own limit is ~10s). */
const TEST_WAIT_MS = 30_000

let seq = 0
/** A stable id for one create, so a re-send after a lost ack adds the server once. */
function newClientMsgId(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `mcp-create-${Date.now()}-${seq++}`
}

export function createMcpSource(session: ControllerSession) {
  const { t, te } = useI18n()

  const state = reactive({
    /** null until the Host's list arrives. */
    info: null as McpServersKind | null,
    loading: false,
    loadFailed: false,
  })

  const available = computed(() => {
    const f = session.hostFeatures.value
    // This client always browses every run (`multi_run`), which the Host also requires.
    return hostHas(f, FEATURE_MCP_ADMIN) && hostHas(f, FEATURE_DATA)
  })

  function describe(reason: string | null): string {
    if (reason && te(`remoteDesktop.mcp.errors.${reason}`)) return t(`remoteDesktop.mcp.errors.${reason}`)
    if (reason && te(`remoteDesktop.projects.errors.${reason}`)) return t(`remoteDesktop.projects.errors.${reason}`)
    return session.errors.describe(reason)
  }

  /** Tests waiting for their `mcp_test_result`, by server id. */
  const tests = new Map<string, (r: McpTestResult) => void>()

  const offList = session.onFrame('mcp_servers', (p) => {
    state.info = p
    state.loading = false
    state.loadFailed = false
  })
  const offTest = session.onFrame('mcp_test_result', (p) => {
    const done = tests.get(p.item_id)
    if (!done) return
    tests.delete(p.item_id)
    done({
      ok: p.ok,
      message: p.message ?? t(p.ok ? 'remoteDesktop.mcp.testOk' : 'remoteDesktop.mcp.testFailed'),
    })
  })
  const offReset = session.onReset(() => {
    state.info = null
    for (const done of tests.values()) done({ ok: false, message: describe('connection_lost') })
    tests.clear()
  })

  function send(cmd: CmdPayload): Promise<McpOutcome> {
    return new Promise((resolve) => {
      const sent = session.send(cmd, (accepted, reason, _runId, itemId) =>
        resolve({ ok: accepted, error: accepted ? null : describe(reason ?? null), itemId: itemId ?? null }),
      )
      if (!sent) resolve({ ok: false, error: describe('not_connected'), itemId: null })
    })
  }

  /** A write the detail pane awaits: a refusal rejects with its sentence. */
  async function write(cmd: CmdPayload): Promise<McpOutcome> {
    const r = await send(cmd)
    if (!r.ok) throw new Error(r.error ?? describe(null))
    return r
  }

  function serverById(id: string): McpServerFull | null {
    const s = state.info?.servers.find((x) => x.id === id)
    return s ? serverFromWire(s) : null
  }

  return {
    state,
    available,
    dispose(): void {
      offList()
      offTest()
      offReset()
    },
    load(): void {
      if (!available.value) return
      state.loading = !state.info
      void send(mcpListCmd()).then((r) => {
        if (!r.ok) {
          state.loading = false
          state.loadFailed = true
        }
      })
    },
    /** Save a draft (http / sse); resolves with the new server's id. */
    async create(p: McpServerPayload): Promise<string> {
      const r = await write(mcpServerCreateCmd(p, newClientMsgId()))
      return r.itemId ?? ''
    },
    /** Save an edit of `id`; resolves with the server as the Host now lists it. */
    async update(p: McpServerPayload & { id: string }): Promise<McpServerFull> {
      const before = serverById(p.id)
      if (!before) throw new Error(describe('not_found'))
      await write(mcpServerUpdateCmd(before, p))
      return serverById(p.id) ?? before
    },
    /** Test a saved server on the Host (a draft is saved first). */
    test(p: McpTestPayload): Promise<McpTestResult> {
      const server = p.id ? serverById(p.id) : null
      if (!server) return Promise.resolve({ ok: false, message: describe('not_found') })
      return new Promise((resolve) => {
        const timer = setTimeout(() => {
          tests.delete(server.id)
          resolve({ ok: false, message: describe('host_ack_timeout') })
        }, TEST_WAIT_MS)
        const finish = (r: McpTestResult) => {
          clearTimeout(timer)
          resolve(r)
        }
        tests.get(server.id)?.({ ok: false, message: describe('busy') })
        tests.set(server.id, finish)
        void send(mcpServerTestCmd(server, p)).then((r) => {
          if (r.ok || tests.get(server.id) !== finish) return
          tests.delete(server.id)
          finish({ ok: false, message: r.error ?? describe(null) })
        })
      })
    },
    setEnabled: (id: string, enabled: boolean) => send(mcpServerSetEnabledCmd(id, enabled)),
    setBuiltinEnabled: (name: string, enabled: boolean) => send(mcpBuiltinSetEnabledCmd(name, enabled)),
    remove: (id: string) => send(mcpServerDeleteCmd(id)),
  }
}

export type McpSource = ReturnType<typeof createMcpSource>
