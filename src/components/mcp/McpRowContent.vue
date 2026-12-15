<script setup lang="ts">
// One row of the MCP sidebar (the `row` slot of ListDetailSidebar): a status
// glyph (shape + colour, never colour alone, with its spoken label), the
// name, a Claude-only / transport chip and the command or URL line. Shared by
// the desktop screen and the Remote Control web pane.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Circle, CircleCheck, CircleDashed, TriangleAlert } from 'lucide-vue-next'
import type { McpRow } from '@/lib/mcpRows'

const props = defineProps<{
  row: McpRow
  defaultIsCodex: boolean
}>()

const { t } = useI18n()

/** Row status: on, off, a catalog entry, or a built-in that needs setup. */
const status = computed<'warning' | 'catalog' | 'enabled' | 'disabled'>(() => {
  if (props.row.kind === 'connector') return props.row.access === 'off' ? 'disabled' : 'enabled'
  if (props.row.tone === 'warning') return 'warning'
  if (props.row.kind === 'catalog') return 'catalog'
  return props.row.enabled ? 'enabled' : 'disabled'
})
const STATUS_GLYPH = {
  warning: { icon: TriangleAlert, class: 'text-warning' },
  catalog: { icon: CircleDashed, class: 'text-muted-foreground/60' },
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
      class="min-w-0 flex-1 truncate font-mono text-sm font-medium leading-snug"
      :class="((row.kind === 'server' && !row.enabled) || (row.kind === 'builtin' && row.tone === 'neutral')) && 'text-muted-foreground'"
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
    <span
      v-if="row.kind === 'connector'"
      class="shrink-0 rounded px-1 text-2xs font-semibold"
      :class="[
        !row.hasConnected ? 'bg-muted text-muted-foreground' :
        row.access === 'off' ? 'bg-muted text-muted-foreground' :
        row.access === 'read' ? 'bg-primary/15 text-primary' :
        'bg-success/15 text-success',
      ]"
    >
      {{ !row.hasConnected ? t('mcp.connector.notConnected') : t(`mcp.connector.access.${row.access}`) }}
    </span>
  </span>
  <span class="mt-1 truncate pl-3 font-mono text-meta text-subtle-foreground" :title="row.line">
    {{ row.line || '—' }}
  </span>
</template>
