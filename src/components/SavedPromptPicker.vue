<script setup lang="ts">
// "Insert saved prompt" picker for the chat composer — same look and keyboard
// contract as CapturePicker: a search box (title + body), ↑ ↓ move, Enter
// inserts. Rows show only the prompt's label; the active prompt's body is
// previewed (up to 3 lines) below the list, command-palette style.
//
// The host inserts the emitted body at the caret (own line, focus, never sends).
import { computed, nextTick, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { BookMarked, Search } from 'lucide-vue-next'
import { Button, DropdownMenu } from '@/components/ui'
import { promptLabel, type SavedPrompt } from '@/lib/savedPrompts'

const props = defineProps<{
  prompts: SavedPrompt[]
  disabled?: boolean
}>()

const emit = defineEmits<{
  insert: [prompt: SavedPrompt]
}>()

const { t } = useI18n()

const open = ref(false)
const query = ref('')
const active = ref(0)
const searchEl = ref<HTMLInputElement | null>(null)
const rowEls = ref<HTMLButtonElement[]>([])

const filtered = computed(() => {
  const q = query.value.trim().toLowerCase()
  if (!q) return props.prompts
  return props.prompts.filter((p) => `${p.title}\n${p.body}`.toLowerCase().includes(q))
})

const activePrompt = computed(() => filtered.value[active.value] ?? null)

function onOpenChange(value: boolean) {
  open.value = value
  if (!value) return
  query.value = ''
  active.value = 0
  nextTick(() => searchEl.value?.focus())
}

// Rows are clicked programmatically on Enter so the DropdownMenu's own
// click-to-close runs exactly as for a mouse pick.
function onSearchKeydown(e: KeyboardEvent) {
  if (e.isComposing || e.keyCode === 229) return
  const n = filtered.value.length
  if (e.key === 'ArrowDown' && n) {
    e.preventDefault()
    active.value = (active.value + 1) % n
  } else if (e.key === 'ArrowUp' && n) {
    e.preventDefault()
    active.value = (active.value - 1 + n) % n
  } else if (e.key === 'Enter' && n) {
    e.preventDefault()
    rowEls.value[active.value]?.click()
  }
}

watch(query, () => {
  active.value = 0
})
watch(active, (i) => {
  rowEls.value[i]?.scrollIntoView({ block: 'nearest' })
})
</script>

<template>
  <DropdownMenu align="left" class="shrink-0" @update:open="onOpenChange">
    <template #trigger>
      <Button
        variant="ghost"
        size="icon"
        class="shrink-0"
        :disabled="disabled"
        :title="t('run.savedPrompts')"
        :aria-label="t('run.savedPrompts')"
      >
        <BookMarked class="h-3.5 w-3.5" :stroke-width="1.75" />
      </Button>
    </template>

    <div class="w-96 max-w-[calc(100vw-1rem)]">
      <!-- Clicks stop here so they don't close the menu. -->
      <div class="relative mb-1" @click.stop>
        <Search
          class="pointer-events-none absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground"
          :stroke-width="1.75"
        />
        <input
          ref="searchEl"
          v-model="query"
          type="text"
          class="h-8 w-full rounded border border-border bg-background pl-7 pr-2 text-xs text-foreground outline-none focus:ring-1 focus:ring-ring"
          :placeholder="t('run.savedPromptsSearch')"
          @keydown="onSearchKeydown"
        >
      </div>

      <!-- Title-only rows and a viewport-relative height so a long library
           stays scannable; the active prompt's body is previewed below. -->
      <div class="max-h-[min(24rem,calc(100vh-14rem))] overflow-y-auto">
        <p
          v-if="filtered.length === 0"
          class="px-2.5 py-4 text-center text-meta text-muted-foreground"
          @click.stop
        >
          {{ t('item.noResults') }}
        </p>
        <button
          v-for="(p, i) in filtered"
          v-else
          :key="p.id"
          :ref="(el) => { if (el) rowEls[i] = el as HTMLButtonElement }"
          type="button"
          class="block w-full cursor-pointer truncate rounded px-2 py-1 text-left text-body text-popover-foreground transition-colors"
          :class="active === i ? 'bg-accent' : 'hover:bg-accent'"
          @mouseenter="active = i"
          @click="emit('insert', p)"
        >
          {{ promptLabel(p) }}
        </button>
      </div>
      <!-- Fixed 3-line height so the panel doesn't jump as the selection moves. -->
      <p
        v-if="activePrompt"
        class="mt-1 line-clamp-3 min-h-[calc(3lh+0.25rem)] whitespace-pre-line break-words border-t border-border px-2 pt-1 text-meta text-muted-foreground"
        @click.stop
      >
        {{ activePrompt.body.trim() }}
      </p>
    </div>
  </DropdownMenu>
</template>
