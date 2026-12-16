<script setup lang="ts">
// Settings → Discord: the bot (name, owner, what its last test found, invite link,
// test, remove), its token, how to create one, and auto-translation.
import { computed, onBeforeUnmount, ref, useId } from 'vue'
import { useI18n } from 'vue-i18n'
import { invoke } from '@/lib/tauri'
import { openUrl } from '@tauri-apps/plugin-opener'
import { ExternalLink, Loader2, MessageSquare, Trash2 } from 'lucide-vue-next'
import { Banner, Button, Card, Input } from '@/components/ui'
import AutoTranslateSetting from './AutoTranslateSetting.vue'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { useSlackText } from '@/components/slack/useSlackText'
import { createRequestGuard } from '@/lib/requestGuard'
import { errorCode } from '@/lib/slackTypes'

interface DiscordBotInfo {
  appId: string
  botName: string
  ownerName: string | null
  contentIntent: boolean
  inviteUrl: string
}

const { t } = useI18n()
const { confirm } = useConfirm()
const { toast } = useToast()

const { errorText } = useSlackText()
const tokenId = useId()

const tokenInput = ref('')
const botInfo = ref<DiscordBotInfo | null>(null)
/** null = not read yet. */
const hasToken = ref<boolean | null>(null)
/** The one action running: Save, Test and Remove lock each other out. */
const pending = ref<'save' | 'test' | 'delete' | null>(null)
const saveError = ref<string | null>(null)
const actionError = ref<string | null>(null)

const guard = createRequestGuard()
onBeforeUnmount(() => {
  guard.dispose()
  tokenInput.value = ''
})

function errorLine(e: unknown): string {
  const { code, detail } = errorCode(e)
  return errorText(code, detail, 'discord')
}

async function loadStatus() {
  const isCurrent = guard.begin()
  try {
    const status = await invoke<{ hasToken: boolean }>('get_discord_bot_status')
    if (isCurrent()) hasToken.value = status.hasToken
  } catch (e) {
    if (isCurrent()) actionError.value ??= errorLine(e)
  }
}

void loadStatus()

/** Empty the field as its value is read, so the token stays nowhere in this component. */
function takeToken(): string {
  const token = tokenInput.value.trim()
  tokenInput.value = ''
  return token
}

/** Run one action under the lock; its outcome is dropped once stale or unmounted. */
async function run<T>(
  kind: 'save' | 'test' | 'delete',
  request: () => Promise<T>,
  onDone: (result: T) => void,
  onError: (message: string) => void,
) {
  pending.value = kind
  saveError.value = null
  actionError.value = null
  const isCurrent = guard.begin()
  try {
    const result = await request()
    if (!isCurrent()) return
    pending.value = null
    onDone(result)
  } catch (e) {
    if (!isCurrent()) return
    pending.value = null
    onError(errorLine(e))
    // Whether a token is stored may have changed (or was never read).
    void loadStatus()
  }
}

async function save() {
  if (pending.value || !tokenInput.value.trim()) return
  await run(
    'save',
    () => invoke<DiscordBotInfo>('set_discord_bot_token', { token: takeToken() }),
    (info) => {
      botInfo.value = info
      hasToken.value = true
      toast.success(t('discord.settings.saved'))
    },
    (message) => (saveError.value = message),
  )
}

async function test() {
  if (pending.value) return
  await run(
    'test',
    () => invoke<DiscordBotInfo>('test_discord_bot'),
    (info) => {
      botInfo.value = info
    },
    (message) => {
      botInfo.value = null
      actionError.value = message
    },
  )
}

async function remove() {
  if (pending.value) return
  // Locked while the confirmation is open too.
  pending.value = 'delete'
  const ok = await confirm({
    title: t('discord.settings.deleteTitle'),
    message: t('discord.settings.deleteMessage'),
    confirmLabel: t('discord.settings.deleteConfirm'),
    variant: 'destructive',
  })
  // Left the screen with the confirmation still open: the answer no longer counts.
  if (!ok || guard.isDisposed()) {
    pending.value = null
    return
  }
  await run(
    'delete',
    () => invoke('delete_discord_bot_token'),
    () => {
      hasToken.value = false
      botInfo.value = null
      tokenInput.value = ''
      toast.success(t('discord.settings.deleted'))
    },
    (message) => (actionError.value = message),
  )
}

/** The line under the bot's name. */
const meta = computed(() => {
  const info = botInfo.value
  if (!info) return t('discord.settings.untested')
  return [t('discord.settings.meta'), info.ownerName && t('discord.settings.owner', { name: info.ownerName })]
    .filter(Boolean)
    .join(' · ')
})

function openInvite() {
  if (botInfo.value?.inviteUrl) {
    openUrl(botInfo.value.inviteUrl).catch(() => {})
  }
}
</script>

<template>
  <Card body-class="p-4 space-y-4">
    <template #header>
      <MessageSquare class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('discord.settings.title') }}</span>
    </template>

    <p class="text-meta leading-relaxed text-muted-foreground">{{ t('discord.settings.subtitle') }}</p>

    <!-- The bot -->
    <div v-if="hasToken" class="space-y-2 rounded-md border border-border p-3">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <div class="min-w-0 flex-1 basis-40">
          <p class="truncate text-sm font-medium text-foreground">{{ botInfo?.botName || t('discord.settings.botName') }}</p>
          <p class="truncate text-meta text-muted-foreground" :title="meta">{{ meta }}</p>
        </div>
        <div class="flex shrink-0 items-center gap-1">
          <Button v-if="botInfo?.inviteUrl" variant="outline" size="xs" :title="t('discord.settings.inviteBotHint')" @click="openInvite">
            <ExternalLink class="h-3 w-3" :stroke-width="1.75" />
            {{ t('discord.settings.inviteBot') }}
          </Button>
          <Button variant="outline" size="xs" :disabled="!!pending" @click="test">
            <Loader2 v-if="pending === 'test'" class="h-3 w-3 animate-spin" />
            {{ t('discord.settings.test') }}
          </Button>
          <Button
            variant="destructive-ghost"
            size="icon-sm"
            :disabled="!!pending"
            :title="t('discord.settings.delete')"
            :aria-label="t('discord.settings.delete')"
            @click="remove"
          >
            <Loader2 v-if="pending === 'delete'" class="h-3.5 w-3.5 animate-spin" />
            <Trash2 v-else class="h-3.5 w-3.5" :stroke-width="1.75" />
          </Button>
        </div>
      </div>
      <!-- Hidden while testing again, so a new result shows as one. -->
      <template v-if="botInfo && pending !== 'test'">
        <Banner v-if="botInfo.contentIntent" tone="success" live>
          <p class="font-medium text-success">{{ t('discord.settings.testOk') }}</p>
          <p class="mt-1 text-muted-foreground">{{ t('discord.settings.intentOn') }}</p>
        </Banner>
        <Banner v-else tone="warning" live>
          <p class="font-medium text-warning">{{ t('discord.settings.intentOff') }}</p>
          <p class="mt-1 text-muted-foreground">{{ t('discord.settings.intentOffHow') }}</p>
        </Banner>
      </template>
      <p v-if="actionError" class="text-meta text-destructive" role="alert">{{ actionError }}</p>
    </div>
    <p v-else-if="actionError" class="text-meta text-destructive" role="alert">{{ actionError }}</p>
    <div v-else-if="hasToken === null" class="h-14 animate-pulse rounded-md border border-border bg-card" />
    <p
      v-else
      class="rounded-md border border-dashed border-border/70 px-3 py-4 text-center text-meta text-muted-foreground"
    >
      {{ t('discord.settings.empty') }}
    </p>

    <!-- Its token -->
    <div class="space-y-2 border-t border-border/60 pt-3">
      <label :for="tokenId" class="block text-meta font-medium uppercase tracking-wider text-muted-foreground">
        {{ t(hasToken ? 'discord.settings.replaceToken' : 'discord.settings.addBot') }}
      </label>
      <div class="flex gap-2">
        <Input
          :id="tokenId"
          v-model="tokenInput"
          type="password"
          autocomplete="off"
          class="flex-1 font-mono"
          :placeholder="t('discord.settings.tokenPlaceholder')"
          :invalid="!!saveError"
          :aria-describedby="saveError ? `${tokenId}-error` : undefined"
          @keydown.enter.prevent="save"
        />
        <Button :disabled="!tokenInput.trim() || !!pending" @click="save">
          <Loader2 v-if="pending === 'save'" class="h-3.5 w-3.5 animate-spin" />
          {{ t('discord.settings.save') }}
        </Button>
      </div>
      <p v-if="saveError" :id="`${tokenId}-error`" class="text-meta text-destructive" role="alert">{{ saveError }}</p>
    </div>

    <details class="rounded-md border border-border bg-muted/40 px-3 py-2 text-xs text-muted-foreground">
      <summary class="cursor-pointer font-medium text-foreground">{{ t('discord.settings.guideTitle') }}</summary>
      <ol class="mt-2 list-inside list-decimal space-y-1.5">
        <li>{{ t('discord.settings.guide1') }}</li>
        <li>{{ t('discord.settings.guide2') }}</li>
        <li>{{ t('discord.settings.guide3') }}</li>
        <li>{{ t('discord.settings.guide4') }}</li>
      </ol>
    </details>

    <AutoTranslateSetting provider="discord" />
  </Card>
</template>
