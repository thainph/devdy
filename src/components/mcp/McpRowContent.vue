<script setup lang="ts">
// One row of the MCP sidebar (the `row` slot of ListDetailSidebar): a status
// glyph (shape + colour, never colour alone, with its spoken label), the
// name, a Claude-only badge and a transport / built-in chip, then the command
// or URL line. Connectors show their access level as plain text instead.
// Shared by the desktop screen and the Remote Control web pane.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Badge } from '@/components/ui'
import { Circle, CircleCheck, CircleDashed, TriangleAlert } from 'lucide-vue-next'
import { displayLine, type McpRow } from '@/lib/mcpRows'

const props = defineProps<{
  row: McpRow
  defaultIsCodex: boolean
}>()

const { t } = useI18n()

const isConnector = computed(() => props.row.kind === 'connector')
// Connector rows: the level and the connection are two separate facts.
const connected = computed(() => props.row.connectorState === 'connected')
const failed = computed(() => props.row.connectorState === 'failed')
const on = computed(() => !!props.row.access && props.row.access !== 'off')

/** Row status: on, off, failed / needs setup, or a connector not connected. */
const status = computed<'warning' | 'enabled' | 'disabled' | 'disconnected'>(() => {
  if (isConnector.value) {
    if (failed.value) return 'warning'
    if (!connected.value) return 'disconnected'
    return on.value ? 'enabled' : 'disabled'
  }
  if (props.row.tone === 'warning') return 'warning'
  return props.row.enabled ? 'enabled' : 'disabled'
})
const STATUS_GLYPH = {
  warning: { icon: TriangleAlert, class: 'text-warning' },
  disconnected: { icon: CircleDashed, class: 'text-warning' },
  enabled: { icon: CircleCheck, class: 'text-success' },
  disabled: { icon: Circle, class: 'text-subtle-foreground' },
} as const

const dim = computed(() =>
  (props.row.kind === 'server' && !props.row.enabled)
  || (props.row.kind === 'builtin' && props.row.tone === 'neutral')
  || (isConnector.value && connected.value && !on.value),
)
const chip = computed(() => {
  if (props.row.kind === 'builtin') return t('mcp.list.groups.builtin')
  if (props.row.kind === 'server') return props.row.transport
  return null
})
const line = computed(() => displayLine(props.row))
</script>

<template>
  <span class="flex min-w-0 items-center gap-1.5">
    <component
      :is="STATUS_GLYPH[status].icon"
      class="h-3 w-3 shrink-0"
      :class="STATUS_GLYPH[status].class"
      :stroke-width="2.25"
      aria-hidden="true"
    />
    <span class="sr-only">{{ t(`mcp.list.status.${status}`) }}</span>
    <span class="min-w-0 flex-1 truncate text-sm font-medium leading-snug" :class="dim && 'text-muted-foreground'">
      {{ row.name }}
    </span>
    <span
      v-if="row.transport === 'sse' && defaultIsCodex"
      class="shrink-0 rounded bg-warning/15 px-1 text-2xs font-semibold text-warning"
      :title="t('mcp.list.claudeOnlyTitle')"
    >
      {{ t('mcp.list.claudeOnly') }}
    </span>
    <span
      v-if="chip"
      class="shrink-0 rounded bg-muted px-1 text-2xs font-semibold uppercase tracking-wide text-muted-foreground"
    >
      {{ chip }}
    </span>
    <template v-if="isConnector">
      <span
        v-if="connected || failed"
        class="shrink-0 text-meta"
        :class="on ? 'text-muted-foreground' : 'text-subtle-foreground'"
      >
        {{ t(`mcp.connector.access.${row.access}`) }}
      </span>
      <Badge v-else :tone="row.connectorState === 'unknown' ? 'neutral' : 'warning'" size="xs" class="shrink-0">
        {{ t(`mcp.connector.state.${row.connectorState}`) }}
      </Badge>
    </template>
  </span>
  <span v-if="!isConnector" class="mt-1 truncate pl-[1.125rem] font-mono text-meta text-subtle-foreground" :title="row.line">
    {{ line || '—' }}
  </span>
  <span v-else-if="failed" class="mt-1 truncate pl-[1.125rem] text-meta text-warning">
    {{ t('mcp.connector.state.failed') }}
  </span>
</template>
