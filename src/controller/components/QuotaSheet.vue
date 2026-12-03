<script setup lang="ts">
/**
 * A plain bottom sheet for the quota panel, over the whole screen (it opens
 * from the header on any tab or a session). Deliberately minimal: a shared
 * Controller sheet is in the works, and {@link QuotaPanel} moves into it as is.
 */
import { onMounted, onUnmounted } from 'vue'
import { useI18n } from 'vue-i18n'
import { X } from 'lucide-vue-next'
import HeaderButton from './HeaderButton.vue'

defineProps<{ title: string }>()
const emit = defineEmits<{ close: [] }>()

const { t } = useI18n()

function onKey(e: KeyboardEvent): void {
  if (e.key === 'Escape') emit('close')
}
onMounted(() => window.addEventListener('keydown', onKey))
onUnmounted(() => window.removeEventListener('keydown', onKey))
</script>

<template>
  <Teleport to="body">
    <div class="fixed inset-0 z-50 flex flex-col justify-end text-foreground" role="dialog" aria-modal="true" :aria-label="title">
      <div class="ui-backdrop absolute inset-0 bg-black/50" @click="emit('close')" />
      <div
        class="ctl-sheet relative flex max-h-[85dvh] flex-col rounded-t-2xl border-t border-border bg-card pt-2.5 pb-[max(1rem,env(safe-area-inset-bottom))] shadow-2xl"
      >
        <div class="mx-auto mb-1 h-1.5 w-10 shrink-0 rounded-full bg-foreground/20" />
        <div class="flex items-center px-4 pb-1">
          <h2 class="flex-1 text-base font-semibold">{{ title }}</h2>
          <HeaderButton class="-mr-1.5 h-11 w-11" :label="t('controller.quota.close')" @click="emit('close')">
            <X class="h-4 w-4" :stroke-width="2" />
          </HeaderButton>
        </div>
        <slot />
      </div>
    </div>
  </Teleport>
</template>
