<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { computeDiff } from '@/lib/diff'

const { t } = useI18n()

const props = defineProps<{
  before: string
  after: string
  /** Unchanged-line padding kept around each change before folding. */
  context?: number
  /** A diff that appears live: its lines stagger in (chat-motion.css). Read once, at mount. */
  animate?: boolean
}>()

// Latched: the stagger plays once per mount, whatever the prop does after.
const stagger = !!props.animate

/** Only the first lines stagger; the rest come in with the last of them. */
const STAGGER_ROWS = 24

const result = computed(() => computeDiff(props.before, props.after, { context: props.context ?? 3 }))
</script>

<template>
  <div
    class="rounded-md border border-border overflow-hidden font-mono text-meta leading-relaxed max-h-[28rem] overflow-y-auto"
    :class="{ 'diff-animate': stagger }"
  >
    <div
      v-for="(row, i) in result.rows"
      :key="i"
      class="flex"
      :style="stagger && i < STAGGER_ROWS ? { '--i': i } : undefined"
      :class="{
        'bg-success/10': row.type === 'add',
        'bg-destructive/10': row.type === 'del',
        'bg-foreground/2': row.type === 'fold',
      }"
    >
      <!-- Fold marker for collapsed unchanged runs -->
      <template v-if="row.type === 'fold'">
        <span class="w-full px-3 py-0.5 text-center text-2xs text-subtle-foreground select-none">
          {{ t('misc.diff.unchangedLines', { count: row.count }) }}
        </span>
      </template>
      <template v-else>
        <!-- Old / new line-number gutters -->
        <span class="w-9 shrink-0 px-1 text-right tabular-nums text-subtle-foreground select-none">{{ row.oldNo ?? '' }}</span>
        <span class="w-9 shrink-0 px-1 text-right tabular-nums text-subtle-foreground select-none border-r border-border">{{ row.newNo ?? '' }}</span>
        <!-- +/- marker -->
        <span
          class="w-4 shrink-0 text-center select-none"
          :class="{
            'text-success': row.type === 'add',
            'text-destructive': row.type === 'del',
            'text-foreground/20': row.type === 'ctx',
          }"
        >{{ row.type === 'add' ? '+' : row.type === 'del' ? '−' : '' }}</span>
        <!-- Line text -->
        <span
          class="flex-1 px-2 whitespace-pre-wrap break-words"
          :class="row.type === 'ctx' ? 'text-subtle-foreground' : 'text-foreground'"
        >{{ row.text || ' ' }}</span>
      </template>
    </div>
  </div>
</template>
