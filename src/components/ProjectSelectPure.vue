<script setup lang="ts">
// A store-free project picker for use in shared components (Slack thread header,
// item header) that must work in both the Tauri desktop and the browser-based
// Remote Control layout. The caller provides the options; `ProjectSelect` is the
// full version that reads the projects store directly (desktop-only).
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { FolderOpen } from 'lucide-vue-next'
import { AppSelect } from '@/components/ui'
import type { ProjectOption } from '@/lib/projectOptions'

const props = withDefaults(
  defineProps<{
    /** Project id, or null for none. */
    modelValue: string | null
    variant?: 'default' | 'outline'
    size?: 'xs' | 'sm'
    /** Pre-computed project list; callers must pass this. */
    options?: ProjectOption[]
  }>(),
  { variant: 'outline', size: 'sm' },
)

const emit = defineEmits<{ 'update:modelValue': [value: string | null] }>()

const { t } = useI18n()

const NO_PROJECT = ''

const computedOptions = computed(() => [
  { value: NO_PROJECT, label: t('item.noProject') },
  ...(props.options ?? []),
])
</script>

<template>
  <AppSelect
    :model-value="props.modelValue ?? NO_PROJECT"
    :variant="variant"
    :size="size"
    :options="computedOptions"
    :placeholder="t('item.noProject')"
    @update:model-value="emit('update:modelValue', $event || null)"
  >
    <template #leading>
      <FolderOpen
        class="shrink-0 text-muted-foreground"
        :class="size === 'xs' ? 'h-3 w-3' : 'h-3.5 w-3.5'"
        :stroke-width="1.75"
      />
    </template>
  </AppSelect>
</template>
