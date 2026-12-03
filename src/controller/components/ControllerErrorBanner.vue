<script setup lang="ts">
/**
 * The full-width destructive banner pinned to the top of a controller list
 * screen: the last refused action, with an X that dismisses it.
 */
import { useI18n } from 'vue-i18n'
import { X } from 'lucide-vue-next'
import { Banner } from '@/components/ui'

defineProps<{
  /** The message, already translated. */
  message: string
}>()

const emit = defineEmits<{
  dismiss: []
}>()

const { t } = useI18n()
</script>

<template>
  <Banner
    tone="destructive"
    class="shrink-0 gap-2 rounded-none border-x-0 border-t-0 px-3 py-2 text-xs"
  >
    {{ message }}
    <template #actions>
      <button
        type="button"
        class="relative shrink-0 cursor-pointer text-destructive before:absolute before:-inset-[15px]"
        :title="t('controller.data.dismiss')"
        :aria-label="t('controller.data.dismiss')"
        @click="emit('dismiss')"
      >
        <X class="h-3.5 w-3.5" :stroke-width="2" />
      </button>
    </template>
  </Banner>
</template>
