<script setup lang="ts">
/**
 * One Slack message in the phone's thread view (P23), as Slack shows it:
 * avatar, name (+ BOT), time, then the mrkdwn body through the desktop's
 * sanitized renderer (bold, code, links, `@mentions` as names). A message by
 * the previous sender a moment later (`continued`) drops avatar and name. A
 * translation offers its original; files are cards that open on Slack.
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { FileText, Languages } from 'lucide-vue-next'
import { renderSlackMrkdwn, type MrkdwnContext } from '@/lib/slackMrkdwn'
import { formatClock, formatSize } from '@/lib/slackThreadUtils'
import { isDeletedMessage, isOpenableSlackUrl } from '@/lib/remoteSlackThread'
import type { ThreadProvider } from '@/lib/providerOf'
import type { SlackMessageInfo } from '../protocol'
import SlackAvatarImg from './SlackAvatarImg.vue'

const props = defineProps<{
  message: SlackMessageInfo
  continued: boolean
  /** The sender is the user ("(you)"). */
  mine: boolean
  ctx: MrkdwnContext
  /** Where the thread lives (wording of the file cards); absent = Slack. */
  provider?: ThreadProvider
}>()

const { t } = useI18n()

const showOriginal = ref(false)
const deleted = computed(() => isDeletedMessage(props.message))
const body = computed(() => {
  const m = props.message
  const text = showOriginal.value && m.text_original !== null ? m.text_original : m.text
  return renderSlackMrkdwn(text, props.ctx)
})
const name = computed(() =>
  props.mine ? t('controller.slack.youName', { name: props.message.author_name }) : props.message.author_name,
)
const toneKey = computed(() => props.message.user_id ?? props.message.author_name)

function openLink(url: string | null): void {
  if (isOpenableSlackUrl(url)) window.open(url, '_blank', 'noopener,noreferrer')
}

/** Links inside a message open in a new tab (never navigate the app away). */
function onBodyClick(e: MouseEvent): void {
  const a = (e.target as Element | null)?.closest('a')
  if (!a) return
  e.preventDefault()
  openLink(a.getAttribute('href'))
}
</script>

<template>
  <div class="flex gap-2.5 px-3.5" :class="continued ? 'pt-0.5 pb-1' : 'pt-2 pb-1'">
    <SlackAvatarImg v-if="!continued" :url="message.avatar_url" :name="message.author_name" :tone-key="toneKey" />
    <span v-else class="w-[34px] shrink-0" aria-hidden="true" />
    <div class="min-w-0 flex-1">
      <div v-if="!continued" class="flex min-w-0 items-baseline gap-1.5">
        <b class="min-w-0 truncate text-[14.5px] font-semibold">{{ name }}</b>
        <span
          v-if="message.is_bot"
          class="shrink-0 rounded bg-foreground/10 px-1 text-2xs font-bold leading-4 text-muted-foreground"
        >{{ t('controller.slack.bot') }}</span>
        <span
          v-if="message.subtype === 'via_bot'"
          class="shrink-0 rounded bg-foreground/10 px-1 text-2xs font-bold leading-4 text-muted-foreground"
        >{{ t('controller.slack.discord.viaBot') }}</span>
        <small class="shrink-0 text-[11.5px] tabular-nums text-muted-foreground">{{ formatClock(message.posted_at) }}</small>
      </div>
      <p v-if="deleted" class="text-sm italic text-muted-foreground">{{ t('controller.slack.deleted') }}</p>
      <!-- Sanitized by renderSlackMrkdwn (DOMPurify); a click only routes its links. -->
      <!-- eslint-disable-next-line vuejs-accessibility/click-events-have-key-events, vuejs-accessibility/no-static-element-interactions -->
      <div v-else class="slack-body !text-[14.5px] !leading-normal whitespace-pre-wrap break-words" @click="onBodyClick" v-html="body" />
      <span v-if="message.edited && !deleted" class="text-[11px] text-muted-foreground">{{ t('controller.slack.edited') }}</span>
      <button
        v-if="message.text_original !== null && !deleted"
        type="button"
        class="-my-2 flex min-h-11 cursor-pointer items-center gap-1 text-[11.5px] text-muted-foreground"
        @click="showOriginal = !showOriginal"
      >
        <Languages class="h-3 w-3" :stroke-width="2" />
        <span>{{ t('controller.slack.translated') }} ·</span>
        <u>{{ showOriginal ? t('controller.slack.showTranslation') : t('controller.slack.showOriginal') }}</u>
      </button>
      <button
        v-for="(f, i) in message.files"
        :key="`${f.name}-${i}`"
        type="button"
        class="mt-1.5 flex min-h-11 w-full max-w-xs cursor-pointer items-center gap-2 rounded-lg border border-border bg-card px-2.5 py-1.5 text-left text-[12.5px] disabled:cursor-default"
        :disabled="!isOpenableSlackUrl(f.permalink)"
        :aria-label="t(provider === 'discord' ? 'controller.slack.discord.openFile' : 'controller.slack.openFile', { name: f.name })"
        @click="openLink(f.permalink)"
      >
        <FileText class="h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="2" />
        <span class="min-w-0 flex-1 truncate">{{ f.name }}</span>
        <span v-if="f.size > 0" class="shrink-0 tabular-nums text-muted-foreground">{{ formatSize(f.size) }}</span>
      </button>
    </div>
  </div>
</template>
