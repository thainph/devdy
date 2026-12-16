<script setup lang="ts">
// Status banners above the messages, driven by the thread row and the
// `slack-threads://progress` events:
//   • a job is queued / running → progress bar + phase ("Downloading files 3/8");
//   • error → red banner with the i18n text of the code, the English detail in
//     small print, and Retry (not for dm_unsupported / legacy_no_url);
//   • warnings of the last job → amber banner, one line per code;
//   • legacy snapshot not re-fetched yet → neutral banner.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Archive, Loader2, MessageSquare, RotateCw, Slack } from 'lucide-vue-next'
import { Banner, Button } from '@/components/ui'
import { isBusy } from '@/lib/slackTypes'
import { providerOf } from '@/lib/providerOf'
import type { SlackThreadProgress, SlackThreadSummary } from '@/stores/slackThreads'
import { useSlackText } from './useSlackText'

const props = withDefaults(
  defineProps<{
    thread: SlackThreadSummary
    progress: SlackThreadProgress | null
    /** A Slack token error offers "Open Slack settings" (desktop only). */
    canOpenSlackSettings?: boolean
    /** A Discord token error offers "Open Discord settings" (desktop only). */
    canOpenDiscordSettings?: boolean
  }>(),
  { canOpenSlackSettings: false, canOpenDiscordSettings: false },
)

const emit = defineEmits<{ retry: []; openSlackSettings: []; openDiscordSettings: [] }>()

const { t } = useI18n()
const { errorText, warningText, progressLabel } = useSlackText()

const NO_RETRY = new Set(['dm_unsupported', 'legacy_no_url'])
const TOKEN_CODES = new Set(['no_token', 'no_token_for_workspace', 'invalid_auth', 'missing_scope'])

const provider = computed(() => providerOf(props.thread))
const busy = computed(() => isBusy(props.thread.fetchStatus))

/** 0–100 for a determinate bar, null for an indeterminate one. */
const percent = computed(() => {
  const p = props.progress
  if (!p || p.status !== props.thread.fetchStatus || !p.total) return null
  return Math.min(100, Math.round((p.done / p.total) * 100))
})

const errorCodeShown = computed(() => props.thread.fetchErrorCode)
const tokenError = computed(() => !!errorCodeShown.value && TOKEN_CODES.has(errorCodeShown.value))
const errorMessage = computed(() => errorText(props.thread.fetchErrorCode, props.thread.fetchError, provider.value))
/** The English detail, unless the i18n text already embeds it. */
const errorDetail = computed(() => {
  const d = props.thread.fetchError
  return d && !errorMessage.value.includes(d) ? d : null
})
</script>

<template>
  <div class="shrink-0 space-y-px">
    <div v-if="busy" class="border-b border-border/60 bg-primary/5 px-5 py-2">
      <div class="flex items-center gap-2 text-xs text-foreground">
        <Loader2 class="h-3.5 w-3.5 shrink-0 animate-spin text-primary" :stroke-width="2" />
        <span class="truncate">{{ progressLabel(thread, progress) }}</span>
      </div>
      <div class="mt-1.5 h-1 overflow-hidden rounded-full bg-muted">
        <div
          v-if="percent !== null"
          class="h-full rounded-full bg-primary transition-[width] duration-300"
          :style="{ width: `${percent}%` }"
        />
        <div v-else class="h-full w-1/3 animate-pulse rounded-full bg-primary/60" />
      </div>
    </div>

    <Banner
      v-else-if="thread.fetchStatus === 'error'"
      tone="destructive"
      class="rounded-none border-x-0 border-t-0 px-5 py-2 text-xs"
    >
      <p>{{ errorMessage }}</p>
      <p v-if="errorDetail" class="mt-0.5 break-words font-mono text-2xs text-muted-foreground">
        {{ errorDetail }}
      </p>
      <template #actions>
        <Button
          v-if="canOpenSlackSettings && tokenError && provider === 'slack'"
          variant="outline"
          size="xs"
          @click="emit('openSlackSettings')"
        >
          <Slack class="h-3 w-3" :stroke-width="1.75" />
          {{ t('slackThread.banner.openSlackSettings') }}
        </Button>
        <Button
          v-if="canOpenDiscordSettings && tokenError && provider === 'discord'"
          variant="outline"
          size="xs"
          @click="emit('openDiscordSettings')"
        >
          <MessageSquare class="h-3 w-3" :stroke-width="1.75" />
          {{ t('slackThread.banner.openDiscordSettings') }}
        </Button>
        <Button
          v-if="!errorCodeShown || !NO_RETRY.has(errorCodeShown)"
          variant="outline"
          size="xs"
          @click="emit('retry')"
        >
          <RotateCw class="h-3 w-3" :stroke-width="1.75" />
          {{ t('slackThread.banner.retry') }}
        </Button>
      </template>
    </Banner>

    <Banner
      v-if="!busy && thread.fetchStatus === 'ready' && thread.warnings.length"
      tone="warning"
      class="rounded-none border-x-0 border-t-0 px-5 py-2 text-xs"
    >
      <ul class="space-y-0.5">
        <li v-for="w in thread.warnings" :key="w">{{ warningText(w, provider) }}</li>
      </ul>
    </Banner>

    <div
      v-if="thread.legacy"
      class="flex items-center gap-2 border-b border-border/60 bg-muted/40 px-5 py-2 text-xs text-muted-foreground"
    >
      <Archive class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
      <span>{{ t('slackThread.legacy.banner') }}</span>
    </div>
  </div>
</template>
