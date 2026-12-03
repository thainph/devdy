<script setup lang="ts">
/**
 * The one compact row that stands in for the status strip, the conductor's
 * workers strip, the attention banner and the changed-files chip while the
 * composer is focused (soft keyboard up), so the transcript keeps its room.
 * Each chip is a 44px-tall tap target; tapping one re-expands (or opens) what
 * it stands for. Chips are rendered only for what has something to say.
 *
 * `pointerdown.prevent` keeps the prompt focused until the click handler runs:
 * otherwise the blur would unfold the row (and move the chip) mid-tap.
 */
import { useI18n } from 'vue-i18n'
import { AlertTriangle, FileDiff, Loader } from 'lucide-vue-next'
import type { FoldedChip } from '@/lib/controllerComposer'
import { STATUS_CHIP, STATUS_CHIP_NEUTRAL } from './statusChip'

defineProps<{ chips: FoldedChip[] }>()
const emit = defineEmits<{ select: [kind: FoldedChip['kind']] }>()
const { t } = useI18n()

const chip = STATUS_CHIP
</script>

<template>
  <div
    class="shrink-0 flex items-center gap-1.5 overflow-x-auto border-b border-border/60 bg-muted/20 px-2 py-1.5 [scrollbar-width:none]"
    role="toolbar"
    :aria-label="t('controllerSession.folded.label')"
    @pointerdown.prevent
  >
    <!-- The conductor workers chip goes first, when there is one. -->
    <slot name="leading" />
    <template v-for="c in chips" :key="c.kind">
      <button
        v-if="c.kind === 'attention'"
        type="button"
        :class="[chip, 'border-warning/40 bg-warning/10 text-warning']"
        @click="emit('select', c.kind)"
      >
        <AlertTriangle class="h-3 w-3" :stroke-width="2" />
        {{ t('controllerSession.folded.attention', c.count) }}
      </button>
      <button
        v-else-if="c.kind === 'status'"
        type="button"
        :class="[chip, c.tone === 'error' ? 'border-destructive/40 bg-destructive/10 text-destructive' : 'border-warning/40 bg-warning/10 text-warning']"
        @click="emit('select', c.kind)"
      >
        <Loader v-if="c.tone === 'reconnecting'" class="h-3 w-3 animate-spin" :stroke-width="2" />
        <AlertTriangle v-else class="h-3 w-3" :stroke-width="2" />
        {{ t(`controllerSession.folded.${c.tone}`) }}
      </button>
      <button
        v-else
        type="button"
        :class="[chip, STATUS_CHIP_NEUTRAL]"
        @click="emit('select', c.kind)"
      >
        <FileDiff class="h-3 w-3 text-info" :stroke-width="1.75" />
        {{ t('controllerSession.folded.files', c.count) }}
      </button>
    </template>
  </div>
</template>
