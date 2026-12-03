<script setup lang="ts">
/**
 * P4: the session header's title block — the title on its own line using the
 * full width, then a status chip (Running / Awaiting approval / Done / Error)
 * and "project · model". No Stop here: it lives in the composer's ⋯ menu and
 * on the permission sheet.
 */
import { useI18n } from 'vue-i18n'
import type { SessionStatusKind } from '@/lib/controllerSessionStatus'

defineProps<{
  title: string
  status: SessionStatusKind | null
  subtitle: string
}>()
const { t } = useI18n()

const TONE: Record<SessionStatusKind, string> = {
  running: 'bg-success/15 text-success',
  waiting: 'bg-warning/15 text-warning',
  done: 'bg-muted text-muted-foreground',
  error: 'bg-destructive/15 text-destructive',
}
const DOT: Record<SessionStatusKind, string> = {
  running: 'bg-success motion-safe:animate-pulse',
  waiting: 'bg-warning',
  done: 'bg-muted-foreground/70',
  error: 'bg-destructive',
}
</script>

<template>
  <div class="flex min-w-0 flex-1 flex-col justify-center gap-px">
    <h1 class="min-w-0 truncate text-[15px] font-semibold leading-tight">{{ title }}</h1>
    <div v-if="status || subtitle" class="flex min-w-0 items-center gap-1.5">
      <span
        v-if="status"
        class="inline-flex h-5 shrink-0 items-center gap-1 rounded-full px-[7px] text-[11px] font-semibold leading-none"
        :class="TONE[status]"
      >
        <span class="h-1.5 w-1.5 rounded-full" :class="DOT[status]" aria-hidden="true" />
        {{ t(`controllerSession.header.${status}`) }}
      </span>
      <span v-if="subtitle" class="min-w-0 truncate text-[11.5px] text-muted-foreground">{{ subtitle }}</span>
    </div>
  </div>
</template>
