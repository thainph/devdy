<script setup lang="ts">
/**
 * Settings → Engine Paths on the web. The desktop card holds only the claude /
 * codex binary paths and extra CLI arguments; they decide what the Host
 * executes, so the Host never sends or accepts them from a browser (CLAUDE.md,
 * Remote Control: desktop_only). Same card and labels, with the values left to
 * the desktop. The default engine and models live in AI & Models, as on the
 * desktop.
 */
import { useI18n } from 'vue-i18n'
import { Cpu, Lock } from 'lucide-vue-next'
import { Card } from '@/components/ui'

const { t } = useI18n()
const FIELDS = ['settings.engine.claudePath', 'settings.engine.codexPath', 'settings.engine.extraArgs']
</script>

<template>
  <Card body-class="p-4 space-y-4" data-settings-card="engine">
    <template #header>
      <Cpu class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.engine.title') }}</span>
    </template>
    <div v-for="key in FIELDS" :key="key" class="space-y-1.5">
      <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t(key) }}</label>
      <p class="flex items-center gap-1.5 text-meta text-muted-foreground">
        <Lock class="h-3 w-3 shrink-0" :stroke-width="1.75" />
        {{ t('remoteDesktop.settings.desktopOnlyValue') }}
      </p>
    </div>
  </Card>
</template>
