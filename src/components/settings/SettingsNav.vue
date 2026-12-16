<script setup lang="ts">
// The Settings menu of the desktop and the web desktop layout: grouped sections,
// icons only in a narrow pane (a rule then stands for each group title). The
// screen around it is the `@container/screen`.
import { useI18n } from 'vue-i18n'
import { Lock } from 'lucide-vue-next'
import type { SettingsGroup, SettingsSectionId } from '@/lib/settingsSections'
import { SETTINGS_SECTION_ICONS } from './settingsSectionIcons'

defineProps<{
  groups: SettingsGroup[]
  active: SettingsSectionId
  /** How many accounts a section holds; 0 or absent = no number. */
  counts?: Partial<Record<SettingsSectionId, number>>
  /** Sections this client can only show a note for. */
  locked?: SettingsSectionId[]
}>()
const emit = defineEmits<{ pick: [id: SettingsSectionId] }>()

const { t } = useI18n()
</script>

<template>
  <nav
    class="w-12 shrink-0 overflow-auto border-r border-border/60 p-1.5 @[40rem]/screen:w-56 @[40rem]/screen:p-3"
    :aria-label="t('settings.title')"
  >
    <div
      v-for="(g, i) in groups"
      :key="g.id"
      role="group"
      :aria-label="t(g.labelKey)"
      :data-settings-group="g.id"
      :class="i > 0 && 'mt-1.5 border-t border-border/60 pt-2 @[40rem]/screen:mt-3 @[40rem]/screen:border-t-0 @[40rem]/screen:pt-0'"
    >
      <div
        class="hidden truncate px-2.5 pb-1 text-meta font-semibold text-muted-foreground @[40rem]/screen:block"
        aria-hidden="true"
      >
        {{ t(g.labelKey) }}
      </div>
      <button
        v-for="s in g.sections"
        :key="s.id"
        type="button"
        class="mb-0.5 flex w-full cursor-pointer items-center justify-center gap-2.5 rounded-md px-0 py-2 text-left text-xs transition-colors @[40rem]/screen:justify-start @[40rem]/screen:px-2.5"
        :class="active === s.id
          ? 'bg-accent font-medium text-foreground'
          : 'text-muted-foreground hover:bg-accent/50 hover:text-foreground'"
        :title="t(s.labelKey)"
        :aria-label="t(s.labelKey)"
        :aria-current="active === s.id ? 'page' : undefined"
        :data-settings-section="s.id"
        @click="emit('pick', s.id)"
      >
        <component :is="SETTINGS_SECTION_ICONS[s.id]" class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
        <span class="hidden truncate @[40rem]/screen:block">{{ t(s.labelKey) }}</span>
        <span v-if="counts?.[s.id]" class="ml-auto hidden text-2xs tabular-nums text-muted-foreground @[40rem]/screen:inline">{{ counts[s.id] }}</span>
        <Lock v-else-if="locked?.includes(s.id)" class="ml-auto hidden h-2.5 w-2.5 shrink-0 opacity-40 @[40rem]/screen:block" :stroke-width="1.75" />
      </button>
    </div>
  </nav>
</template>
