<script setup lang="ts">
/**
 * The right side of an editor's {@link ControllerHeader} (P8): Save, always
 * reachable above the soft keyboard, and — when the item can be deleted — a
 * "⋯" menu holding Delete (which the editor confirms in a sheet).
 */
import { useI18n } from 'vue-i18n'
import { MoreHorizontal, Trash2 } from 'lucide-vue-next'
import { Button, DropdownItem, DropdownMenu } from '@/components/ui'
import HeaderButton from './HeaderButton.vue'

defineProps<{
  /** Hide Save (e.g. a note in View mode). */
  noSave?: boolean
  saving: boolean
  disabled?: boolean
  /** Label of the menu's Delete row; omit for no "⋯" menu. */
  deleteLabel?: string
}>()

const emit = defineEmits<{ save: []; delete: [] }>()

const { t } = useI18n()
</script>

<template>
  <Button v-if="!noSave" size="sm" class="h-9 px-3.5" :disabled="disabled || saving" @click="emit('save')">
    {{ saving ? t('controller.data.saving') : t('controller.data.save') }}
  </Button>
  <DropdownMenu v-if="deleteLabel" align="right" class="-mr-1.5">
    <template #trigger>
      <HeaderButton :label="t('controller.data.moreActions')" :disabled="saving">
        <MoreHorizontal class="h-5 w-5" :stroke-width="2" />
      </HeaderButton>
    </template>
    <DropdownItem variant="destructive" class="min-h-11" @click="emit('delete')">
      <Trash2 :stroke-width="2" />
      {{ deleteLabel }}
    </DropdownItem>
  </DropdownMenu>
</template>
