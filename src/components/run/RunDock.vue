<script setup lang="ts">
// Split view: a session's permission / question prompt, docked in place of the
// composer (at most ~60% of the column, so the chat above stays readable). Not
// split, it is answered in the app-wide card stack instead. Enter / Esc are the
// prompt's hotkeys and stop here, short of app shortcuts. Header buttons (pop
// out…) go in the `actions` slot. It slides up with one amber pulse when it
// appears (`motion-perm-card`); callers wrap it in <Transition name="motion-perm">
// to fade it out when answered.
import { ref } from 'vue'
import { useI18n } from 'vue-i18n'
import PermissionPrompt, { type PermissionRequest } from '@/components/PermissionPrompt.vue'

withDefaults(
  defineProps<{
    request: PermissionRequest
    allowedTools?: string[]
    renderText?: (md: string) => string
    /** "Always" may be offered (false: a broker prompt, or a Host that refuses it). */
    allowAlways?: boolean
  }>(),
  { allowedTools: () => [], renderText: undefined, allowAlways: true },
)

const emit = defineEmits<{
  decide: [decision: 'allow' | 'deny', remember: boolean]
  answer: [answers: Record<string, string>]
}>()

const { t } = useI18n()

const promptRef = ref<InstanceType<typeof PermissionPrompt> | null>(null)
defineExpose({ focus: () => promptRef.value?.focus() })
</script>

<template>
  <div
    class="run-dock motion-perm-card relative flex max-h-[60%] min-h-0 shrink-0 flex-col overflow-hidden border-t border-border shadow-[0_-6px_18px_rgba(0,0,0,0.08)]"
    role="region"
    :aria-label="t('run.dockedPromptLabel')"
    @keydown.enter.stop
    @keydown.esc.stop
  >
    <PermissionPrompt
      ref="promptRef"
      :key="request.request_id"
      class="min-h-0 flex-1"
      :request="request"
      :allowed-tools="allowedTools"
      :render-text="renderText"
      :allow-always="allowAlways"
      no-autofocus
      @decide="(d, r) => emit('decide', d, r)"
      @answer="(a) => emit('answer', a)"
    >
      <template v-if="$slots.actions" #header-actions>
        <slot name="actions" />
      </template>
    </PermissionPrompt>
  </div>
</template>
