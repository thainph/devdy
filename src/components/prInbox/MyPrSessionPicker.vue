<script setup lang="ts">
// "Link another session…" for a My PRs row: the recent sessions of the
// project tracking the PR's repo, searchable; picking one links it.
// Props-only — no Tauri, no Pinia: the view loads the sessions.
import { computed, nextTick, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Input, Modal } from '@/components/ui'
import { relativeAge, runStatusDotClass } from '@/lib/runDisplay'
import { Check, Search } from 'lucide-vue-next'

export interface PickableSession {
  id: string
  title: string
  status: string
  /** Last activity (ISO). */
  at: string
}

const props = withDefaults(defineProps<{
  open: boolean
  title: string
  sessions: PickableSession[]
  loading?: boolean
  /** Shown when there is nothing to pick from. */
  emptyText: string
  /** The session linked now. */
  currentId?: string | null
}>(), { loading: false, currentId: null })

const emit = defineEmits<{ close: []; pick: [id: string] }>()

const { t } = useI18n()
const query = ref('')
const searchBox = ref<HTMLElement | null>(null)

const shown = computed(() => {
  const q = query.value.trim().toLowerCase()
  return q ? props.sessions.filter(s => s.title.toLowerCase().includes(q)) : props.sessions
})

watch(() => props.open, async (open) => {
  if (!open) return
  query.value = ''
  await nextTick()
  searchBox.value?.querySelector('input')?.focus()
})
</script>

<template>
  <Modal :open="open" :title="title" size="md" scroll-body @close="emit('close')">
    <div class="flex min-h-0 flex-col gap-2">
      <div ref="searchBox" class="relative">
        <Search class="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" :stroke-width="1.75" />
        <Input
          v-model="query"
          class="pl-8"
          :placeholder="t('prInbox.mine.picker.search')"
          :aria-label="t('prInbox.mine.picker.search')"
        />
      </div>
      <p v-if="loading" class="px-1 py-3 text-xs text-muted-foreground" role="status">
        {{ t('prInbox.mine.picker.loading') }}
      </p>
      <p v-else-if="shown.length === 0" class="px-1 py-3 text-xs text-muted-foreground" role="status">
        {{ query.trim() ? t('prInbox.mine.emptySearch') : emptyText }}
      </p>
      <ul v-else class="flex max-h-[50vh] flex-col overflow-auto">
        <li v-for="s in shown" :key="s.id">
          <button
            type="button"
            class="flex w-full items-center gap-2.5 rounded-md px-2 py-1.5 text-left text-sm transition-colors hover:bg-accent cursor-pointer"
            @click="emit('pick', s.id)"
          >
            <span class="h-2 w-2 shrink-0 rounded-full" :class="runStatusDotClass(s.status)" :title="s.status" />
            <span class="min-w-0 flex-1 truncate">{{ s.title }}</span>
            <span v-if="s.id === currentId" class="inline-flex shrink-0 items-center gap-1 text-2xs text-primary">
              <Check class="h-3 w-3" :stroke-width="2" />{{ t('prInbox.mine.picker.current') }}
            </span>
            <span class="w-10 shrink-0 text-right text-meta tabular-nums text-subtle-foreground">
              {{ relativeAge(s.at, t('prInbox.justNow')) }}
            </span>
          </button>
        </li>
      </ul>
    </div>
  </Modal>
</template>
