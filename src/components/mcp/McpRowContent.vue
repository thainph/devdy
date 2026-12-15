<script setup lang="ts">
// One row of the MCP sidebar (the `row` slot of ListDetailSidebar): a status
// glyph (shape + colour, never colour alone, with its spoken label), the
// name, a Claude-only / transport chip and the command or URL line. Shared by
// the desktop screen and the Remote Control web pane.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Badge } from '@/components/ui'
import { Circle, CircleCheck, CircleDashed, TriangleAlert } from 'lucide-vue-next'
import type { McpRow } from '@/lib/mcpRows'

const props = defineProps<{
  row: McpRow
  defaultIsCodex: boolean
}>()

const { t } = useI18n()

// Connector rows: the level and the connection are two separate facts.
const connected = computed(() => props.row.connectorState === 'connected')
const on = computed(() => !!props.row.access && props.row.access !== 'off')

/** Row status: on, off, a catalog entry, or a built-in that needs setup. */
const status = computed<'warning' | 'catalog' | 'enabled' | 'disabled' | 'disconnected'>(() => {
  if (props.row.kind === 'connector') {
    if (!connected.value) return 'disconnected'
    return on.value ? 'enabled' : 'disabled'
  }
  if (props.row.tone === 'warning') return 'warning'
  if (props.row.kind === 'catalog') return 'catalog'
  return props.row.enabled ? 'enabled' : 'disabled'
})
const STATUS_GLYPH = {
  warning: { icon: TriangleAlert, class: 'text-warning' },
  catalog: { icon: CircleDashed, class: 'text-muted-foreground/60' },
  disconnected: { icon: CircleDashed, class: 'text-warning' },
  enabled: { icon: CircleCheck, class: 'text-success' },
  disabled: { icon: Circle, class: 'text-subtle-foreground' },
} as const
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
    <span
      class="min-w-0 flex-1 truncate text-sm font-medium leading-snug"
      :class="[row.kind !== 'connector' && 'font-mono', ((row.kind === 'server' && !row.enabled) || (row.kind === 'builtin' && row.tone === 'neutral')) && 'text-muted-foreground']"
    >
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
      v-if="row.kind === 'catalog'"
      class="shrink-0 rounded bg-muted px-1 text-2xs font-semibold uppercase tracking-wide text-muted-foreground"
    >
      {{ row.transport }}
    </span>
    <Badge v-if="row.kind === 'connector' && on" tone="primary" size="xs" class="shrink-0">
      {{ t(`mcp.connector.access.${row.access}`) }}
    </Badge>
    <Badge v-else-if="row.kind === 'connector' && !connected" :tone="row.connectorState === 'unknown' ? 'neutral' : 'warning'" size="xs" class="shrink-0">
      {{ t(`mcp.connector.state.${row.connectorState}`) }}
    </Badge>
  </span>
  <span v-if="row.kind !== 'connector'" class="mt-1 truncate pl-3 font-mono text-meta text-subtle-foreground" :title="row.line">
    {{ row.line || '—' }}
  </span>
  <!-- On, but no account can use it right now: say both. -->
  <span v-else-if="on && !connected" class="mt-1 truncate pl-[1.125rem] text-meta text-warning">
    {{ t(`mcp.connector.state.${row.connectorState}`) }}
  </span>
</template>
