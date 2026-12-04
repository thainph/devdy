<script setup lang="ts">
// The look of "✨ Suggest" (FocusAiSuggestButton): the button, or the spinner
// with Cancel while the AI runs. Store-free, shared by the desktop's button and
// the Remote Control web "+ Todo" (controller/desktop/WebAiSuggestButton).
import { useI18n } from 'vue-i18n'
import { Loader2, Sparkles, X } from 'lucide-vue-next'
import { Button } from '@/components/ui'

defineProps<{
  /** Only offered once the draft has a source link. */
  hasSource: boolean
  running: boolean
  /** The last suggestion's "why", as the button's tooltip. */
  reason: string
}>()
const emit = defineEmits<{ suggest: []; cancel: [] }>()

const { t } = useI18n()
</script>

<template>
  <span v-if="hasSource" class="ml-auto flex items-center gap-1">
    <template v-if="running">
      <span class="flex items-center gap-1 text-meta text-muted-foreground">
        <Loader2 class="h-3.5 w-3.5 animate-spin" :stroke-width="2" />
        {{ t('focus.ai.suggesting') }}
      </span>
      <Button variant="ghost" size="xs" @click="emit('cancel')">
        <X class="h-3 w-3" :stroke-width="2" />
        {{ t('focus.ai.cancel') }}
      </Button>
    </template>
    <Button v-else variant="outline" size="xs" :title="reason || t('focus.ai.suggestHint')" @click="emit('suggest')">
      <Sparkles class="h-3 w-3" :stroke-width="1.75" />
      {{ t('focus.capture.suggest') }}
    </Button>
  </span>
</template>
