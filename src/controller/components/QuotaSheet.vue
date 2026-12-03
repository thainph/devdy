<script setup lang="ts">
/**
 * P17b: the quota sheet — {@link QuotaPanel} in the shared bottom sheet. App
 * hosts the one instance over every screen; the header pill, the session's
 * status-line pill and context chip, and the first tab's card open it through
 * the quota context. Inside a session it also shows that session's context
 * window on top.
 */
import { computed, inject } from 'vue'
import { useI18n } from 'vue-i18n'
import { QUOTA_KEY } from '../quotaContext'
import ControllerSheet from './ControllerSheet.vue'
import QuotaPanel from './QuotaPanel.vue'

const quota = inject(QUOTA_KEY, null)
const { t } = useI18n()

const ctx = computed(() => quota?.sessionContext.value ?? null)
const TONE_BAR = { ok: 'bg-success', warn: 'bg-warning', over: 'bg-destructive' } as const
const TONE_TEXT = { ok: 'text-foreground', warn: 'text-warning', over: 'text-destructive' } as const
</script>

<template>
  <ControllerSheet
    v-if="quota && quota.sheetOpen.value"
    :title="t('controller.quota.title')"
    @close="quota.sheetOpen.value = false"
  >
    <div v-if="ctx" class="mx-4 mb-3 ctl-glass-fill rounded-xl border border-border bg-card/70 px-3 py-2.5">
      <div class="flex items-baseline gap-2 text-xs">
        <span class="flex-1 text-muted-foreground">{{ t('controller.quota.sessionContext') }}</span>
        <span class="font-mono tabular-nums" :class="TONE_TEXT[ctx.tone]">{{ ctx.used }} / {{ ctx.limit }} · {{ ctx.pct }}%</span>
      </div>
      <div class="mt-2 h-1.5 overflow-hidden rounded-full bg-foreground/10">
        <div class="h-full rounded-full" :class="TONE_BAR[ctx.tone]" :style="{ width: `${Math.min(100, ctx.pct)}%` }" />
      </div>
    </div>
    <QuotaPanel
      :accounts="quota.accounts.value"
      :now="quota.now.value"
      :refreshing="quota.refreshing.value"
      @refresh="quota.refresh()"
    />
  </ControllerSheet>
</template>
