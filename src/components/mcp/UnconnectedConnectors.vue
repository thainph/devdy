<script setup lang="ts">
// Nested folder under the "claude.ai connectors" folder (the sidebar's
// `group-footer` slot): connectors no account has signed in to on claude.ai.
// There is nothing to do with them here, so they are folded away — collapsed
// by default (remembered), opened while a search is active.
//
//   ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄
//   ▸ Not connected on claude.ai      22
//     Connect them at claude.ai/settings/connectors, then reload.
//     ◌ Asana
//     ◌ Atlassian …
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronDown, ChevronRight, CircleDashed } from 'lucide-vue-next'
import { rowClass, rowListClass } from '@/components/listDetail/rowStyles'
import { useListPane } from '@/composables/useListPane'
import type { McpRow } from '@/lib/mcpRows'

const props = defineProps<{
  rows: McpRow[]
  selectedId: string | null
  /** A search is active: show the matches without a click. */
  forceOpen: boolean
}>()

const emit = defineEmits<{ select: [id: string] }>()

const { t } = useI18n()
const listPane = useListPane()

const STORAGE_KEY = 'mcp.unconnected.open'
function readOpen(): boolean {
  try {
    return localStorage.getItem(STORAGE_KEY) === '1'
  } catch {
    return false
  }
}
const userOpen = ref(readOpen())
const open = computed(() => props.forceOpen || userOpen.value)

function toggle() {
  userOpen.value = !open.value
  try {
    localStorage.setItem(STORAGE_KEY, userOpen.value ? '1' : '0')
  } catch {
    /* storage unavailable */
  }
}

function pick(id: string) {
  emit('select', id)
  listPane?.closePeek()
}
</script>

<template>
  <div v-if="rows.length" class="mx-0.5 mb-2 mt-1 border-t border-dashed border-border/70" data-testid="mcp-unconnected">
    <button
      type="button"
      class="flex w-full cursor-pointer items-center gap-1 px-1.5 pb-1 pt-2 text-left text-meta font-medium text-muted-foreground hover:text-foreground"
      :aria-expanded="open"
      @click="toggle"
    >
      <component :is="open ? ChevronDown : ChevronRight" class="h-3 w-3 shrink-0" :stroke-width="2" />
      <span class="min-w-0 truncate">{{ t('mcp.list.unconnected.title') }}</span>
      <span class="ml-auto shrink-0 pl-1 tabular-nums">{{ rows.length }}</span>
    </button>
    <template v-if="open">
      <p class="px-2.5 pb-1 text-meta text-muted-foreground">{{ t('mcp.list.unconnected.hint') }}</p>
      <ul :class="rowListClass">
        <li v-for="row in rows" :key="row.id">
          <button
            type="button"
            class="cursor-pointer gap-1.5 pl-2.5 pr-2 text-left"
            :class="rowClass(row.id === selectedId)"
            :aria-current="row.id === selectedId ? 'true' : undefined"
            @click="pick(row.id)"
          >
            <CircleDashed class="mt-1 h-3 w-3 shrink-0 text-subtle-foreground" :stroke-width="2.25" aria-hidden="true" />
            <span class="sr-only">{{ t('mcp.connector.state.needs-auth') }}</span>
            <span class="min-w-0 flex-1 truncate text-sm font-medium leading-snug text-muted-foreground">{{ row.name }}</span>
          </button>
        </li>
      </ul>
    </template>
  </div>
</template>
