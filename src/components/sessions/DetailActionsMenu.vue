<script setup lang="ts">
// The ⋯ menu that ends the header of the Slack / Notes / Todos windows' detail
// pane: Copy ID · host-specific items (default slot) · Delete. The host
// confirms deletes and shows the toasts. (New session lives in the Sessions
// menu — LinkedSessionsMenu.)
import { useI18n } from 'vue-i18n'
import { Check, Copy, MoreHorizontal, Trash2 } from 'lucide-vue-next'
import { Button, DropdownItem, DropdownMenu, DropdownSeparator } from '@/components/ui'

withDefaults(defineProps<{
  /** Copy ID just fired: its icon becomes a tick. */
  copiedId: boolean
  /** false when the host already shows Copy ID as its own button. */
  showCopyId?: boolean
  /** false where the host cannot delete (the web layout). */
  showDelete?: boolean
}>(), { showCopyId: true, showDelete: true })

const emit = defineEmits<{ copyId: []; delete: [] }>()

const { t } = useI18n()
</script>

<template>
  <DropdownMenu align="right" class="shrink-0">
    <template #trigger>
      <Button
        variant="outline"
        size="icon"
        :title="t('item.moreActions')"
        :aria-label="t('item.moreActions')"
      >
        <MoreHorizontal class="h-3.5 w-3.5" :stroke-width="1.75" />
      </Button>
    </template>
    <!-- Label stays put: the tick and the toast carry the feedback. -->
    <DropdownItem v-if="showCopyId" @click="emit('copyId')">
      <component :is="copiedId ? Check : Copy" class="h-3.5 w-3.5" :stroke-width="1.75" />
      {{ t('item.copyId') }}
    </DropdownItem>
    <slot />
    <template v-if="showDelete">
      <DropdownSeparator />
      <DropdownItem variant="destructive" @click="emit('delete')">
        <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
        {{ t('common.delete') }}
      </DropdownItem>
    </template>
  </DropdownMenu>
</template>
