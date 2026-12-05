<script setup lang="ts">
// The desktop's MCP server pane: McpServerDetailView saving through the store
// (Tauri). The Remote Control web layout wraps the same view in its MCP pane.
import { ref } from 'vue'
import McpServerDetailView from './McpServerDetailView.vue'
import { useMcpServersStore, type McpServer, type McpTransport } from '@/stores/mcpServers'
import type { McpForm, McpServerFull, McpServerPayload, McpTestPayload } from '@/lib/mcpRows'

defineProps<{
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

function test(payload: McpTestPayload) {
  return store.testConnection({ ...payload, transport: payload.transport as McpTransport })
}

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
    @saved="(id) => emit('saved', id)"
    @toggle-enabled="emit('toggleEnabled')"
    @export="emit('export')"
    @duplicate="emit('duplicate')"
    @delete="emit('delete')"
  />
</template>
