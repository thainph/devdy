<script setup lang="ts">
// Display settings of the "My PRs" tab for the inbox settings modal
// (InboxOptionsButton). Props-only: values in, changes out.
import { useI18n } from 'vue-i18n'
import { ToggleSwitch } from '@/components/ui'

defineProps<{
  density: 'comfortable' | 'compact'
  showDrafts: boolean
  showBots: boolean
}>()

const emit = defineEmits<{
  'set-density': [value: 'comfortable' | 'compact']
  'set-show-drafts': [value: boolean]
  'set-show-bots': [value: boolean]
}>()

const { t } = useI18n()
</script>

<template>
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
