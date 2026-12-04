<script setup lang="ts">
// The command palette's dialog (presentational): the search field, the ranked
// and grouped results (lib/paletteSearch: accent-insensitive, so "lich" finds
// "Lịch") and the keyboard. The app builds the items for the mode and gets
// the query back (`v-model:query`) where its items depend on it. Shared by the
// desktop app (components/CommandPalette.vue) and the Remote Control web client.
import { computed, nextTick, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Search } from 'lucide-vue-next'
import { Modal } from '@/components/ui'
import { rankItems } from '@/lib/paletteSearch'
import type { PaletteGroupId, PaletteItem, PaletteMode, PaletteSessionState } from './palette'

const props = defineProps<{
  mode: PaletteMode | null
  items: PaletteItem[]
  /** Group order per mode. */
  groupOrder: Readonly<Record<PaletteMode, PaletteGroupId[]>>
  /** "Loading sessions…" next to the field. */
  loading?: boolean
}>()

const emit = defineEmits<{ 'update:mode': [value: PaletteMode | null] }>()
const query = defineModel<string>('query', { default: '' })

const { t } = useI18n()

const active = ref(0)
const inputRef = ref<HTMLInputElement | null>(null)
const listRef = ref<HTMLElement | null>(null)

function close() {
  emit('update:mode', null)
}

const results = computed(() =>
  props.mode
    ? rankItems(
        props.items.map((i) => ({ ...i, keywords: [...(i.keywords ?? []), ...(i.detail ? [i.detail] : [])] })),
        query.value,
        props.groupOrder[props.mode],
      )
    : [],
)

/** Index of the first result of each group, for the group headings. */
const groupStarts = computed(() => {
  const starts = new Set<number>()
  results.value.forEach((r, i) => {
    if (i === 0 || results.value[i - 1].group !== r.group) starts.add(i)
  })
  return starts
})

watch(
  () => props.mode,
  async (mode, prev) => {
    if (!mode) return
    if (mode !== prev) {
      query.value = ''
      active.value = 0
    }
    await nextTick()
    inputRef.value?.focus()
    inputRef.value?.select()
  },
)

watch(query, () => {
  active.value = 0
})

watch(results, (list) => {
  if (active.value >= list.length) active.value = Math.max(0, list.length - 1)
})

watch(active, async (i) => {
  await nextTick()
  listRef.value?.querySelector<HTMLElement>(`[data-index="${i}"]`)?.scrollIntoView({ block: 'nearest' })
})

function pick(item: PaletteItem | undefined) {
  if (!item) return
  close()
  void Promise.resolve(item.run()).catch(() => {})
}

function onKeydown(e: KeyboardEvent) {
  if (e.isComposing) return
  const n = results.value.length
  if (e.key === 'ArrowDown') {
    e.preventDefault()
    if (n) active.value = (active.value + 1) % n
  } else if (e.key === 'ArrowUp') {
    e.preventDefault()
    if (n) active.value = (active.value - 1 + n) % n
  } else if (e.key === 'Enter') {
    e.preventDefault()
    pick(results.value[active.value])
  } else if (e.key === 'Escape') {
    // Handled here rather than by Modal's window listener so the key doesn't
    // also reach the screen underneath.
    e.preventDefault()
    e.stopPropagation()
    close()
  }
}

const STATE_DOT: Record<PaletteSessionState, string> = {
  pending: 'bg-warning',
  running: 'bg-primary',
  idle: 'bg-muted-foreground/40',
}
</script>

<template>
  <Modal :open="mode !== null" size="lg" hide-header @close="close">
    <div class="flex flex-col">
      <div class="flex items-center gap-2 border-b border-border px-3 h-11">
        <Search class="h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="1.75" />
        <input
          ref="inputRef"
          v-model="query"
          type="text"
          class="flex-1 min-w-0 bg-transparent text-sm text-foreground outline-none placeholder:text-muted-foreground"
          :placeholder="
            mode === 'quick'
              ? t('palette.quickPlaceholder')
              : mode === 'project'
                ? t('palette.projectPlaceholder')
                : t('palette.placeholder')
          "
          :aria-label="t('palette.open')"
          role="combobox"
          aria-autocomplete="list"
          aria-controls="command-palette-list"
          :aria-expanded="true"
          :aria-activedescendant="results.length ? `command-palette-item-${active}` : undefined"
          spellcheck="false"
          autocomplete="off"
          @keydown="onKeydown"
        />
        <span v-if="loading" class="text-meta text-muted-foreground shrink-0">
          {{ t('palette.loadingSessions') }}
        </span>
      </div>

      <div
        id="command-palette-list"
        ref="listRef"
        role="listbox"
        class="h-[min(60vh,420px)] overflow-y-auto py-1"
      >
        <p v-if="results.length === 0" class="px-3 py-6 text-center text-xs text-muted-foreground">
          {{ t('palette.empty') }}
        </p>
        <template v-for="(item, index) in results" :key="item.key">
          <div
            v-if="groupStarts.has(index)"
            class="px-3 pt-2.5 pb-1 text-2xs font-medium uppercase tracking-wide text-muted-foreground"
          >
            {{ t(`palette.groups.${item.group}`) }}
          </div>
          <button
            :id="`command-palette-item-${index}`"
            type="button"
            role="option"
            :aria-selected="index === active"
            :data-index="index"
            class="flex w-full items-center gap-2.5 h-8 px-3 text-left cursor-pointer"
            :class="index === active ? 'bg-primary/15 text-foreground' : 'text-foreground/90'"
            @mousedown.prevent
            @mousemove="active = index"
            @click="pick(item)"
          >
            <span v-if="item.state" class="relative flex h-2 w-2 shrink-0">
              <span
                v-if="item.state === 'running'"
                class="absolute inline-flex h-full w-full rounded-full bg-primary opacity-60 animate-ping"
              />
              <span class="relative inline-flex h-2 w-2 rounded-full" :class="STATE_DOT[item.state]" />
            </span>
            <component
              :is="item.icon"
              v-if="item.icon"
              class="h-3.5 w-3.5 shrink-0 text-muted-foreground"
              :stroke-width="1.75"
            />
            <span class="truncate text-body">{{ item.label }}</span>
            <span v-if="item.detail" class="truncate text-meta text-muted-foreground min-w-0">{{ item.detail }}</span>
            <span v-if="item.shortcut" class="ml-auto shrink-0 pl-2 text-2xs text-muted-foreground">
              {{ item.shortcut }}
            </span>
          </button>
        </template>
      </div>

      <div class="flex items-center gap-3 border-t border-border px-3 py-1.5 text-2xs text-muted-foreground">
        <span>↑↓ {{ t('palette.hint.navigate') }}</span>
        <span>↵ {{ t('palette.hint.open') }}</span>
        <span>Esc {{ t('palette.hint.close') }}</span>
      </div>
    </div>
  </Modal>
</template>
