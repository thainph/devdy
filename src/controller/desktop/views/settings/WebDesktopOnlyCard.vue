<script setup lang="ts">
/** A Settings section the Host does not serve to this browser (an older Host,
 * or a feature it lacks): the desktop's card header with a note instead of
 * the controls. */
import { useI18n } from 'vue-i18n'
import { Lock, type LucideIcon } from 'lucide-vue-next'
import { Card } from '@/components/ui'

defineProps<{ icon: LucideIcon; titleKey: string }>()

const { t } = useI18n()
</script>

<template>
  <Card body-class="p-4" data-desktop-only-card>
    <template #header>
      <component :is="icon" class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t(titleKey) }}</span>
    </template>
    <p class="flex items-start gap-1.5 text-meta text-muted-foreground leading-relaxed">
      <Lock class="mt-0.5 h-3 w-3 shrink-0" :stroke-width="1.75" />
      <span>{{ t('remoteDesktop.settings.sectionOnDesktop') }}</span>
    </p>
  </Card>
</template>
