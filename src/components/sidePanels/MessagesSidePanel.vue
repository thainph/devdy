<script setup lang="ts">
/**
 * Messages side panel: every prompt the user sent in the displayed session,
 * as landmarks to jump to. The row the reader is parked on is highlighted;
 * ↑ / ↓ in the header step between prompts (also ⌘/Ctrl+⌥+↑/↓, handled by
 * RunView, which owns the scrolling).
 */
import { nextTick, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronDown, ChevronUp, MessageSquare } from 'lucide-vue-next'
import { Button } from '@/components/ui'
import { clockTime } from '@/lib/chatTime'
import SidePanelHeader from './SidePanelHeader.vue'

const props = defineProps<{
  turns: { label: string; ts?: number }[]
  /** Index into `turns` of the prompt in view, -1 when none. */
  activeSeq: number
  canPrev: boolean
  canNext: boolean
  session?: string | null
}>()
const emit = defineEmits<{ close: []; jump: [seq: number]; prev: []; next: [] }>()
const { t } = useI18n()

// Keep the highlighted row in sight as the reader moves through the chat.
const listEl = ref<HTMLElement | null>(null)
watch(
  () => props.activeSeq,
  async (seq) => {
    if (seq < 0) return
    await nextTick()
    listEl.value?.querySelector<HTMLElement>(`[data-seq="${seq}"]`)?.scrollIntoView({ block: 'nearest' })
  },
  { immediate: true },
)
</script>

<template>
  <SidePanelHeader
    :icon="MessageSquare"
    :title="t('sidePanels.messages.title')"
    :name="t('sidePanels.messages.name')"
    :count="turns.length"
    :session="session"
    @close="emit('close')"
  >
    <template #actions>
      <Button
        variant="ghost"
        size="icon-xs"
        class="shrink-0"
        :disabled="!canPrev"
        :title="t('sidePanels.messages.prev')"
        :aria-label="t('sidePanels.messages.prev')"
        @click="emit('prev')"
      >
        <ChevronUp class="h-3.5 w-3.5" :stroke-width="2" />
      </Button>
      <Button
        variant="ghost"
        size="icon-xs"
        class="shrink-0"
        :disabled="!canNext"
        :title="t('sidePanels.messages.next')"
        :aria-label="t('sidePanels.messages.next')"
        @click="emit('next')"
      >
        <ChevronDown class="h-3.5 w-3.5" :stroke-width="2" />
      </Button>
    </template>
  </SidePanelHeader>
  <div ref="listEl" class="min-h-0 flex-1 overflow-y-auto">
    <p v-if="!turns.length" class="px-3 py-6 text-center text-[11px] text-muted-foreground">
      {{ t('sidePanels.messages.empty') }}
    </p>
    <button
      v-for="(turn, i) in turns"
      :key="i"
      type="button"
      class="relative flex w-full cursor-pointer items-start gap-2 border-b border-border/30 px-2.5 py-1.5 text-left text-xs transition-colors focus:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring"
      :class="i === activeSeq ? 'bg-primary/10' : 'hover:bg-accent/40'"
      :data-seq="i"
      :aria-current="i === activeSeq ? 'true' : undefined"
      @click="emit('jump', i)"
    >
      <span v-if="i === activeSeq" class="absolute inset-y-0 left-0 w-0.5 bg-primary" aria-hidden="true" />
      <span
        class="mt-px flex h-4 min-w-[18px] shrink-0 items-center justify-center rounded px-1 font-mono text-[10px] tabular-nums"
        :class="i === activeSeq ? 'bg-primary/15 text-primary' : 'bg-muted text-muted-foreground'"
      >{{ i + 1 }}</span>
      <span
        class="min-w-0 flex-1 whitespace-normal break-words leading-snug line-clamp-2"
        :class="turn.label ? 'text-foreground/90' : 'italic text-muted-foreground'"
      >{{ turn.label || t('sidePanels.messages.noText') }}</span>
      <span v-if="turn.ts" class="mt-px shrink-0 font-mono text-[10px] text-muted-foreground">{{ clockTime(turn.ts) }}</span>
    </button>
  </div>
</template>
