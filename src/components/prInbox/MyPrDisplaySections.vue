<script setup lang="ts">
// Display settings of the "My PRs" tabs for the inbox settings modal
// (InboxOptionsButton): group-by (one choice for the three tabs, a bordered
// radio list as in the review tab's settings), then the switches.
// Props-only: values in, changes out.
import { ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { ToggleSwitch } from '@/components/ui'
import { Check } from 'lucide-vue-next'
import { MY_PR_GROUP_BYS, type MyPrGroupBy } from '@/lib/myPrs'

defineProps<{
  groupBy: MyPrGroupBy
  density: 'comfortable' | 'compact'
  showDrafts: boolean
  showBots: boolean
}>()

const emit = defineEmits<{
  'set-group-by': [value: MyPrGroupBy]
  'set-density': [value: 'comfortable' | 'compact']
  'set-show-drafts': [value: boolean]
  'set-show-bots': [value: boolean]
}>()

const { t } = useI18n()

const radiogroup = ref<HTMLElement | null>(null)

// Roving tabindex: arrow keys move the selection and focus, wrapping around.
function onRadioKey(e: KeyboardEvent, current: MyPrGroupBy) {
  const step = e.key === 'ArrowDown' || e.key === 'ArrowRight' ? 1
    : e.key === 'ArrowUp' || e.key === 'ArrowLeft' ? -1
      : 0
  const n = MY_PR_GROUP_BYS.length
  let next: number
  if (step !== 0) next = (MY_PR_GROUP_BYS.indexOf(current) + step + n) % n
  else if (e.key === 'Home') next = 0
  else if (e.key === 'End') next = n - 1
  else return
  e.preventDefault()
  emit('set-group-by', MY_PR_GROUP_BYS[next])
  radiogroup.value?.querySelectorAll<HTMLElement>('[role="radio"]')[next]?.focus()
}
</script>

<template>
  <section class="space-y-2">
    <h3 class="text-meta font-medium uppercase tracking-wide text-muted-foreground">{{ t('prInbox.groupByLabel') }}</h3>
    <div
      ref="radiogroup"
      role="radiogroup"
      :aria-label="t('prInbox.groupByLabel')"
      class="overflow-hidden rounded-md border border-border/70"
    >
      <button
        v-for="g in MY_PR_GROUP_BYS"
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
        <span class="min-w-0 flex-1 truncate">{{ t(`prInbox.mine.groupBy.${g}`) }}</span>
        <Check v-if="groupBy === g" class="h-4 w-4 shrink-0 text-primary" :stroke-width="2" />
      </button>
    </div>
  </section>

  <section class="space-y-3">
    <h3 class="text-meta font-medium uppercase tracking-wide text-muted-foreground">{{ t('prInbox.display.section') }}</h3>
    <div class="flex items-center gap-3">
      <div class="min-w-0 flex-1 text-body">{{ t('prInbox.mine.compactRows') }}</div>
      <ToggleSwitch
        size="md"
        :checked="density === 'compact'"
        :label="t('prInbox.mine.compactRows')"
        @toggle="emit('set-density', density === 'compact' ? 'comfortable' : 'compact')"
      />
    </div>
    <div class="flex items-center gap-3">
      <div class="min-w-0 flex-1 text-body">{{ t('prInbox.mine.showDrafts') }}</div>
      <ToggleSwitch size="md" :checked="showDrafts" :label="t('prInbox.mine.showDrafts')" @toggle="emit('set-show-drafts', !showDrafts)" />
    </div>
    <div class="flex items-center gap-3">
      <div class="min-w-0 flex-1 text-body">{{ t('prInbox.mine.showBotComments') }}</div>
      <ToggleSwitch size="md" :checked="showBots" :label="t('prInbox.mine.showBotComments')" @toggle="emit('set-show-bots', !showBots)" />
    </div>
  </section>
</template>
