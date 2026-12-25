<script setup lang="ts">
// The desktop's MCP server pane: McpServerDetailView saving through the store
// (Tauri). The Remote Control web layout wraps the same view in its MCP pane.
import { ref, watch } from 'vue'
import { invoke } from '@/lib/tauri'
import type { BrowserMcpServerStatus } from '@/lib/devdyBrowser'
import McpServerDetailView from './McpServerDetailView.vue'
import { useMcpServersStore, type McpServer, type McpTransport } from '@/stores/mcpServers'
import type { McpForm, McpServerFull, McpServerPayload, McpTestPayload } from '@/lib/mcpRows'

const props = defineProps<{
  /** null = a new draft. */
  server: McpServer | null
  /** A draft's prefill (Duplicate). */
  seed?: McpForm | null
  defaultIsCodex: boolean
  /** The enabled switch is being applied. */
  toggling: boolean
}>()

const emit = defineEmits<{
  /** Saved; a created server reports its new id. */
  saved: [id: string]
  toggleEnabled: []
  export: []
  duplicate: []
  delete: []
}>()

const store = useMcpServersStore()
const view = ref<InstanceType<typeof McpServerDetailView> | null>(null)

async function create(payload: McpServerPayload): Promise<string> {
  return (await store.createServer(payload)).id
}

function update(payload: McpServerPayload & { id: string }): Promise<McpServerFull> {
  return store.updateServer(payload)
}

function setLazy(id: string, lazy: boolean | null): Promise<McpServerFull> {
  return store.setLazy(id, lazy)
}

function test(payload: McpTestPayload) {
  return store.testConnection({ ...payload, transport: payload.transport as McpTransport })
}

// "via Devdy Browser" / "skipped: <reason>" for the selected saved server (a static
// evaluation of the rewrite rules; drafts have nothing to show until saved).
const browserStatus = ref<BrowserMcpServerStatus | null>(null)
let browserReq = 0
watch(
  () => [props.server?.id, props.server?.command, props.server?.args.join('\u0000'), props.server?.env_keys.join(','), props.server?.enabled] as const,
  async ([id]) => {
    const req = ++browserReq
    browserStatus.value = null
    if (!id) return
    try {
      const rows = await invoke<BrowserMcpServerStatus[]>('browser_mcp_status', {})
      if (req === browserReq) browserStatus.value = rows.find((r) => r.serverId === id) ?? null
    } catch {
      /* older backend / not available: show nothing */
    }
  },
  { immediate: true },
)

defineExpose({
  get dirty() {
    return view.value?.dirty ?? false
  },
})
</script>

<template>
  <McpServerDetailView
    ref="view"
    :server="server"
    :seed="seed"
    :default-is-codex="defaultIsCodex"
    :toggling="toggling"
    :create="create"
    :update="update"
    :test="test"
    :set-lazy="setLazy"
    :browser="browserStatus"
    @saved="(id) => emit('saved', id)"
    @toggle-enabled="emit('toggleEnabled')"
    @export="emit('export')"
    @duplicate="emit('duplicate')"
    @delete="emit('delete')"
  />
</template>
