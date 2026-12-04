<script setup lang="ts">
// The PR inbox's display settings as plain sections (values in, changes out),
// in RadarSettingsModal's style: group-by (a bordered radio list), density,
// the background check interval (pr_inbox poller — new-PR notifications),
// PRs reviewed with another account, bots (hide switch + the bot-accounts
// entry) and the review / re-review prompt editors as bordered "→" entries.
// The desktop binds it to its store (PrInboxDisplayPanel); the Remote Control
// web pane to its own view preferences and the Host's settings (the poll
// interval and the prompts are left out for a Host without them).
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import type { PrInboxDensity, PrPromptKind } from '@/stores/prInbox'
import { PR_GROUP_BY_OPTIONS, type PrGroupBy } from '@/lib/prInboxGrouping'
import { PR_POLL_MINUTES_OPTIONS } from '@/lib/prInboxFilters'
import { SegmentedControl, ToggleSwitch } from '@/components/ui'
import { Check, KeyRound, ChevronRight, RotateCcw, Sparkles } from 'lucide-vue-next'

const PROMPT_ITEMS: { kind: PrPromptKind; icon: typeof Sparkles }[] = [
  { kind: 'review', icon: Sparkles },
  { kind: 'rereview', icon: RotateCcw },
]

withDefaults(defineProps<{
  groupBy: PrGroupBy
  density: PrInboxDensity
  /** Background check interval; null = not known yet, undefined = row left out. */
  pollMinutes?: number | null
  /** null leaves the "reviewed with another account" section out. */
  hideReviewedElsewhere: boolean | null
  hideBots: boolean
  botLoginCount: number
  /** Show the prompt editor entries. */
  showPrompts?: boolean
}>(), { pollMinutes: undefined, showPrompts: true })

const emit = defineEmits<{
  'set-group-by': [value: PrGroupBy]
  'set-density': [value: PrInboxDensity]
  'set-poll': [minutes: number]
  'set-hide-reviewed-elsewhere': [value: boolean]
  'set-hide-bots': [value: boolean]
  'manage-bots': []
  'edit-prompt': [kind: PrPromptKind]
}>()

const { t } = useI18n()

const radiogroup = ref<HTMLElement | null>(null)

// Group-by radio group: roving tabindex (only the checked radio is tabbable);
// arrow keys move the selection and focus, wrapping around, like native radios.
function onRadioKey(e: KeyboardEvent, current: PrGroupBy) {
  const step = e.key === 'ArrowDown' || e.key === 'ArrowRight' ? 1
    : e.key === 'ArrowUp' || e.key === 'ArrowLeft' ? -1
      : 0
  const n = PR_GROUP_BY_OPTIONS.length
  let next: number
  if (step !== 0) next = (PR_GROUP_BY_OPTIONS.indexOf(current) + step + n) % n
  else if (e.key === 'Home') next = 0
  else if (e.key === 'End') next = n - 1
  else return
  e.preventDefault()
  emit('set-group-by', PR_GROUP_BY_OPTIONS[next])
  radiogroup.value?.querySelectorAll<HTMLElement>('[role="radio"]')[next]?.focus()
}

const DENSITIES: readonly PrInboxDensity[] = ['comfortable', 'compact']
const densityOptions = computed(() => DENSITIES.map(d => ({ value: d, label: t(`prInbox.density.${d}`) })))

const pollOptions = computed(() => PR_POLL_MINUTES_OPTIONS.map(n => ({
  value: n as number,
  label: n === 0 ? t('prInbox.poll.off') : t('prInbox.poll.minutes', { n }),
})))
</script>

<template>
  <!-- Group by -->
  <section class="space-y-2">
    <h3 class="text-meta font-medium uppercase tracking-wide text-muted-foreground">{{ t('prInbox.groupByLabel') }}</h3>
    <div
      ref="radiogroup"
      role="radiogroup"
      :aria-label="t('prInbox.groupByLabel')"
      class="overflow-hidden rounded-md border border-border/70"
    >
      <button
        v-for="g in PR_GROUP_BY_OPTIONS"
        :key="g"
        type="button"
        role="radio"
        :aria-checked="groupBy === g"
        :tabindex="groupBy === g ? 0 : -1"
        class="flex w-full cursor-pointer items-center gap-2.5 border-b border-border/40 px-3 py-1.5 text-left text-body transition-colors last:border-b-0 hover:bg-accent/50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
        :class="groupBy === g ? 'font-medium text-foreground' : 'text-muted-foreground'"
        @click="emit('set-group-by', g)"
        @keydown="onRadioKey($event, g)"
      >
        <span class="min-w-0 flex-1 truncate">{{ t(`prInbox.groupBy.${g}`) }}</span>
        <Check v-if="groupBy === g" class="h-4 w-4 shrink-0 text-primary" :stroke-width="2" />
      </button>
    </div>
  </section>

  <!-- Density · background check -->
  <section class="space-y-3">
    <h3 class="text-meta font-medium uppercase tracking-wide text-muted-foreground">{{ t('prInbox.display.section') }}</h3>
    <div class="flex items-center gap-3">
      <div class="min-w-0 flex-1 text-body">{{ t('prInbox.density.label') }}</div>
      <SegmentedControl
        :model-value="density"
        :options="densityOptions"
        :stretch="false"
        :aria-label="t('prInbox.density.label')"
        @update:model-value="(v) => emit('set-density', v as PrInboxDensity)"
      />
    </div>
    <div v-if="pollMinutes !== undefined" class="space-y-1.5">
      <div>
        <div class="text-body">{{ t('prInbox.poll.label') }}</div>
        <div class="text-meta text-muted-foreground">{{ t('prInbox.poll.hint') }}</div>
      </div>
      <SegmentedControl
        :model-value="pollMinutes ?? -1"
        :options="pollOptions"
        :aria-label="t('prInbox.poll.label')"
        @update:model-value="(v) => emit('set-poll', v as number)"
      />
    </div>
  </section>

  <!-- PRs already reviewed with another of the user's accounts -->
  <section v-if="hideReviewedElsewhere !== null" class="space-y-3">
    <h3 class="text-meta font-medium uppercase tracking-wide text-muted-foreground">{{ t('prInbox.display.multiAccountSection') }}</h3>
    <div class="flex items-center gap-3">
      <div class="min-w-0 flex-1">
        <div class="text-body">{{ t('prInbox.hideReviewedElsewhere') }}</div>
        <div class="text-meta text-muted-foreground">{{ t('prInbox.display.hideReviewedElsewhereHint') }}</div>
      </div>
      <ToggleSwitch
        size="md"
        :checked="hideReviewedElsewhere"
        :label="t('prInbox.hideReviewedElsewhere')"
        @toggle="emit('set-hide-reviewed-elsewhere', !hideReviewedElsewhere)"
      />
    </div>
  </section>

  <!-- Bots -->
  <section class="space-y-3">
    <h3 class="text-meta font-medium uppercase tracking-wide text-muted-foreground">{{ t('prInbox.botsGroup') }}</h3>
    <div class="flex items-center gap-3">
      <div class="min-w-0 flex-1">
        <div class="text-body">{{ t('prInbox.hideBots') }}</div>
        <div class="text-meta text-muted-foreground">{{ t('prInbox.display.hideBotsHint') }}</div>
      </div>
      <ToggleSwitch
        size="md"
        :checked="hideBots"
        :label="t('prInbox.hideBots')"
        @toggle="emit('set-hide-bots', !hideBots)"
      />
    </div>
    <button
      type="button"
      class="flex w-full items-center gap-3 rounded-md border border-border/70 px-3 py-2.5 text-left transition-colors hover:bg-accent"
      @click="emit('manage-bots')"
    >
      <KeyRound class="h-4 w-4 shrink-0 text-primary" :stroke-width="1.75" />
      <span class="min-w-0 flex-1 truncate text-body">{{ t('prInbox.botAccounts.button') }}</span>
      <span v-if="botLoginCount > 0" class="shrink-0 text-meta tabular-nums text-muted-foreground">{{ botLoginCount }}</span>
      <ChevronRight class="h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="1.75" />
    </button>
  </section>

  <!-- Prompts a review starts with / "Re-review" sends to the same session -->
  <section v-if="showPrompts" class="space-y-2">
    <h3 class="text-meta font-medium uppercase tracking-wide text-muted-foreground">{{ t('prInbox.prompt.section') }}</h3>
    <button
      v-for="p in PROMPT_ITEMS"
      :key="p.kind"
      type="button"
      class="flex w-full items-center gap-3 rounded-md border border-border/70 px-3 py-2.5 text-left transition-colors hover:bg-accent"
      @click="emit('edit-prompt', p.kind)"
    >
      <component :is="p.icon" class="h-4 w-4 shrink-0 text-primary" :stroke-width="1.75" />
      <span class="min-w-0 flex-1 truncate text-body">{{ t(`prInbox.prompt.${p.kind}.button`) }}</span>
      <ChevronRight class="h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="1.75" />
    </button>
  </section>
</template>
