<script setup lang="ts">
// The "auto-translate <provider> threads" switch row (desktop and web Settings).
import { useI18n } from 'vue-i18n'
import { ToggleSwitch } from '@/components/ui'
import type { ThreadProvider } from '@/lib/providerOf'

defineProps<{ provider: ThreadProvider; checked: boolean; loading?: boolean }>()
const emit = defineEmits<{ toggle: [] }>()
const { t } = useI18n()
</script>

<template>
  <div class="flex items-center justify-between gap-4 rounded-lg border border-border/60 bg-muted/20 px-3.5 py-3">
    <div class="min-w-0">
      <p class="text-sm font-medium text-foreground">{{ t(`slack.autoTranslate.${provider}`) }}</p>
      <p class="mt-0.5 text-meta text-muted-foreground">{{ t(`slack.autoTranslate.${provider}Hint`) }}</p>
    </div>
    <ToggleSwitch
      size="md"
      :checked="checked"
      :loading="loading"
      :label="t(`slack.autoTranslate.${provider}`)"
      @toggle="emit('toggle')"
    />
  </div>
</template>
