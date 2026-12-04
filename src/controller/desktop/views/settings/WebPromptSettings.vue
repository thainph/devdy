<script setup lang="ts">
// Settings → Prompt Templates on the web: the desktop's card (views/SettingsView,
// `prompts`) — the reusable prompt library picked from the composer — over the
// Host's library. Rows collapse / expand and drag to reorder as there; an edit
// is written after the same pause (an add once a new row has content, then
// updates), a delete after the same confirm.
import { onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronDown, FileText, GripVertical, Pencil, Plus, Trash2 } from 'lucide-vue-next'
import { Button, Card, Input, Textarea } from '@/components/ui'
import { useConfirm } from '@/composables/useConfirm'
import { useDragSort } from '@/composables/useDragSort'
import { mergePromptRows, promptWrite, type PromptRow } from '@/lib/remoteDesktop/appSettings'
import { newPromptId, promptLabel } from '@/lib/savedPrompts'
import type { AppSettingsSource } from '../../sources/appSettings'

const props = defineProps<{ source: AppSettingsSource }>()

const { t } = useI18n()
const { confirm } = useConfirm()

/** Same pause as the desktop: a multi-line body is not saved between words. */
const SAVE_DEBOUNCE_MS = 1500

const rows = ref<PromptRow[]>(props.source.prompts.value.map((p) => ({ ...p })))
/** Rows edited here and not written yet (they keep their text over the Host's copy). */
const dirty = new Set<string>()
const timers = new Map<string, ReturnType<typeof setTimeout>>()

watch(
  () => props.source.prompts.value,
  (saved) => (rows.value = mergePromptRows(rows.value, saved, dirty)),
)

async function save(id: string): Promise<void> {
  timers.delete(id)
  const row = rows.value.find((r) => r.id === id)
  if (!row) return
  const op = promptWrite(row, props.source.prompts.value)
  const ok =
    op === 'add'
      ? await props.source.addPrompt(row)
      : op === 'update'
        ? await props.source.updatePrompt(row)
        : true
  if (ok) dirty.delete(id)
}

function edited(id: string): void {
  dirty.add(id)
  const prev = timers.get(id)
  if (prev) clearTimeout(prev)
  timers.set(id, setTimeout(() => void save(id), SAVE_DEBOUNCE_MS))
}

// Don't lose an edit made within the debounce window before leaving.
onBeforeUnmount(() => {
  for (const [id, timer] of timers) {
    clearTimeout(timer)
    void save(id)
  }
})

// Library items render as a collapsed list and expand only when clicked, so a
// long library stays scannable. Only one row is open at a time.
const expandedPromptId = ref<string | null>(null)
function togglePrompt(id: string): void {
  expandedPromptId.value = expandedPromptId.value === id ? null : id
}

// Drag a row's grip to reorder; the array order is the order the composer
// picker lists them in.
const listRef = ref<HTMLElement | null>(null)
const { dragFrom: promptDragFrom, start: startPromptDrag, itemStyle: promptRowStyle } = useDragSort({
  container: listRef,
  onDrop: (from, to) => {
    const list = [...rows.value]
    const [moved] = list.splice(from, 1)
    if (!moved) return
    list.splice(to, 0, moved)
    rows.value = list
    const savedIds = new Set(props.source.prompts.value.map((p) => p.id))
    void props.source.reorderPrompts(list.filter((r) => savedIds.has(r.id)).map((r) => r.id))
  },
})

function addSavedPrompt(): void {
  const id = newPromptId()
  rows.value = [...rows.value, { id, title: '', body: '' }]
  expandedPromptId.value = id // open the empty row so it can be filled in
}

async function removeSavedPrompt(id: string): Promise<void> {
  if (!(await confirm({
    title: t('settings.prompts.deleteTitle'),
    message: t('settings.prompts.deleteMessage'),
    confirmLabel: t('common.delete'),
  }))) return
  const timer = timers.get(id)
  if (timer) clearTimeout(timer)
  timers.delete(id)
  dirty.delete(id)
  const onHost = props.source.prompts.value.some((p) => p.id === id)
  if (onHost && !(await props.source.deletePrompt(id))) return
  rows.value = rows.value.filter((p) => p.id !== id)
  if (expandedPromptId.value === id) expandedPromptId.value = null
}
</script>

<template>
  <Card body-class="p-4 space-y-6" data-settings-card="prompts">
    <template #header>
      <FileText class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.prompts.title') }}</span>
    </template>

    <!-- Reusable prompt library, picked from the composer dropdown in a run -->
    <section class="space-y-3">
      <div class="flex items-center justify-between gap-2">
        <div class="space-y-0.5">
          <h3 class="text-xs font-semibold text-foreground">{{ t('settings.prompts.library') }}</h3>
          <p class="text-meta text-muted-foreground">{{ t('settings.prompts.libraryHint') }}</p>
        </div>
        <Button variant="outline" size="sm" class="shrink-0" @click="addSavedPrompt">
          <Plus class="h-3.5 w-3.5" :stroke-width="2" />
          {{ t('settings.prompts.addPrompt') }}
        </Button>
      </div>

      <p v-if="!rows.length" class="rounded-md border border-dashed border-border/70 px-3 py-4 text-center text-xs text-muted-foreground">
        {{ t('settings.prompts.libraryEmpty') }}
      </p>

      <div ref="listRef" class="space-y-1.5">
        <div
          v-for="(p, i) in rows"
          :key="p.id"
          :data-drag-index="i"
          :data-prompt-row="p.id"
          class="relative overflow-hidden rounded-md border border-border/70"
          :class="promptDragFrom === i ? 'bg-background shadow-xl ring-1 ring-primary/40' : 'bg-muted/20'"
          :style="promptRowStyle(i)"
        >
          <!-- Collapsed row: grip + toggle on the left, edit + delete actions on the right -->
          <div class="flex items-center gap-1 pr-1.5 transition-colors hover:bg-muted/40">
            <button
              type="button"
              class="ml-1 flex h-6 w-5 shrink-0 items-center justify-center rounded text-subtle-foreground hover:text-foreground hover:bg-accent cursor-grab active:cursor-grabbing touch-none"
              :title="t('settings.prompts.dragToReorder')"
              :aria-label="t('settings.prompts.dragToReorder')"
              @pointerdown="startPromptDrag(i, $event)"
            >
              <GripVertical class="h-3.5 w-3.5" :stroke-width="2" />
            </button>
            <button
              type="button"
              class="flex min-w-0 flex-1 items-center gap-2 py-2 pl-1 pr-3 text-left"
              :aria-expanded="expandedPromptId === p.id"
              @click="togglePrompt(p.id)"
            >
              <ChevronDown
                class="h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform"
                :class="{ '-rotate-90': expandedPromptId !== p.id }"
                :stroke-width="2"
              />
              <span
                class="min-w-0 flex-1 truncate text-xs"
                :class="promptLabel(p) ? 'text-foreground' : 'italic text-muted-foreground'"
              >
                {{ promptLabel(p) || t('settings.prompts.untitled', { n: i + 1 }) }}
              </span>
            </button>
            <Button
              variant="ghost"
              size="icon-sm"
              :title="t('common.edit')"
              :aria-label="t('common.edit')"
              @click="togglePrompt(p.id)"
            >
              <Pencil class="h-3.5 w-3.5" :stroke-width="1.75" />
            </Button>
            <Button
              variant="destructive-ghost"
              size="icon-sm"
              :title="t('common.delete')"
              :aria-label="t('common.delete')"
              @click="removeSavedPrompt(p.id)"
            >
              <Trash2 class="h-3.5 w-3.5" :stroke-width="2" />
            </Button>
          </div>

          <!-- Expanded editor: title and body share the same full width -->
          <div v-if="expandedPromptId === p.id" class="space-y-1.5 border-t border-border/60 p-3">
            <Input
              v-model="p.title"
              class="w-full"
              :placeholder="t('settings.prompts.titlePlaceholder', { n: i + 1 })"
              @update:model-value="edited(p.id)"
            />
            <Textarea
              v-model="p.body"
              rows="3"
              class="w-full font-mono"
              :placeholder="t('settings.prompts.bodyPlaceholder')"
              @update:model-value="edited(p.id)"
            />
          </div>
        </div>
      </div>
    </section>
  </Card>
</template>
