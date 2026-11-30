<script setup lang="ts">
/**
 * Shared top of a side panel: icon · title · count pill · `#meta` · spacer ·
 * `#actions` · close (›). `session`: a sub-line naming the session the panel
 * is showing (the open run — the session itself or one of its workers).
 */
import type { Component } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronRight } from 'lucide-vue-next'
import { Button } from '@/components/ui'

const props = defineProps<{
  icon: Component
  title: string
  /** Name used in the close button's label ("Close {name}"); defaults to the title. */
  name?: string
  count?: number | null
  session?: string | null
}>()
const emit = defineEmits<{ close: [] }>()
const { t } = useI18n()
const closeLabel = () => t('sidePanels.close', { name: props.name ?? props.title })
</script>

<template>
  <div class="flex h-8 shrink-0 items-center gap-1.5 border-b border-border/60 pl-2.5 pr-1.5">
    <component :is="icon" class="h-3.5 w-3.5 shrink-0 text-subtle-foreground" :stroke-width="1.75" />
    <span class="truncate text-xs font-medium text-foreground/90">{{ title }}</span>
    <slot name="count">
      <span
        v-if="count != null"
        class="shrink-0 rounded-full bg-muted px-1.5 text-[10px] leading-4 tabular-nums text-muted-foreground"
      >{{ count }}</span>
    </slot>
    <slot name="meta" />
    <span class="min-w-0 flex-1" />
    <slot name="actions" />
    <Button
      variant="ghost"
      size="icon-xs"
      class="shrink-0"
      :title="closeLabel()"
      :aria-label="closeLabel()"
      @click="emit('close')"
    >
      <ChevronRight class="h-3.5 w-3.5" :stroke-width="2" />
    </Button>
  </div>
  <div
    v-if="session"
    class="shrink-0 truncate border-b border-border/40 px-2.5 py-1 text-[11px] text-muted-foreground"
    :title="session"
  >
    {{ t('sidePanels.session') }}: <span class="font-medium text-foreground">{{ session }}</span>
  </div>
</template>
