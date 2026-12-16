<script setup lang="ts">
// Discord bot token settings: set, test, delete the bot token; display bot name,
// owner, and content intent status; bot invite link; setup guide.
import { onBeforeUnmount, ref, useId } from 'vue'
import { useI18n } from 'vue-i18n'
import { invoke } from '@/lib/tauri'
import { openUrl } from '@tauri-apps/plugin-opener'
import { CheckCircle2, ExternalLink, Loader2, Trash2 } from 'lucide-vue-next'
import { Banner, Button, Input } from '@/components/ui'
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
const hasToken = ref(false)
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
      toast.success(t('discord.settings.testOk'))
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

function openInvite() {
  if (botInfo.value?.inviteUrl) {
    openUrl(botInfo.value.inviteUrl).catch(() => {})
  }
}
</script>

<template>
  <div class="space-y-6">
    <div>
      <h2 class="text-sm font-semibold text-foreground">{{ t('discord.settings.title') }}</h2>
      <p class="mt-0.5 text-xs text-muted-foreground">{{ t('discord.settings.subtitle') }}</p>
    </div>

    <!-- Setup guide -->
    <div class="rounded-md border border-border bg-muted/40 p-4 text-xs text-muted-foreground">
      <p class="mb-2 font-medium text-foreground">{{ t('discord.settings.guideTitle') }}</p>
      <ol class="list-decimal list-inside space-y-1.5">
        <li>{{ t('discord.settings.guide1') }}</li>
        <li>{{ t('discord.settings.guide2') }}</li>
        <li>{{ t('discord.settings.guide3') }}</li>
        <li>{{ t('discord.settings.guide4') }}</li>
      </ol>
    </div>

    <!-- Token input -->
    <div class="space-y-2">
      <label :for="tokenId" class="text-xs font-medium text-foreground">
        {{ t('discord.settings.tokenLabel') }}
        <span v-if="hasToken" class="ml-1.5 text-muted-foreground">({{ t('discord.settings.tokenSet') }})</span>
      </label>
      <div class="flex gap-2">
        <Input
          :id="tokenId"
          :invalid="!!saveError"
          :aria-describedby="saveError ? `${tokenId}-error` : undefined"
          v-model="tokenInput"
          type="password"
          autocomplete="off"
          :placeholder="hasToken ? t('discord.settings.tokenPlaceholderSet') : t('discord.settings.tokenPlaceholder')"
          class="flex-1 font-mono"
        />
        <Button :disabled="!tokenInput.trim() || !!pending" @click="save">
          <Loader2 v-if="pending === 'save'" class="h-3.5 w-3.5 animate-spin" />
          {{ t('discord.settings.save') }}
        </Button>
      </div>
      <p v-if="saveError" :id="`${tokenId}-error`" class="text-xs text-destructive">{{ saveError }}</p>
    </div>

    <!-- Token actions -->
    <div v-if="hasToken" class="flex flex-wrap gap-2">
      <Button variant="outline" size="sm" :disabled="!!pending" @click="test">
        <Loader2 v-if="pending === 'test'" class="h-3.5 w-3.5 animate-spin" />
        {{ t('discord.settings.test') }}
      </Button>
      <Button variant="outline" size="sm" :disabled="!!pending" class="text-destructive hover:text-destructive" @click="remove">
        <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
        {{ t('discord.settings.delete') }}
      </Button>
    </div>
    <p v-if="actionError" class="text-xs text-destructive">{{ actionError }}</p>

    <!-- Bot info -->
    <div v-if="botInfo" class="space-y-3 rounded-md border border-border p-4 text-xs">
      <div class="flex items-center gap-2">
        <CheckCircle2 class="h-4 w-4 shrink-0 text-success" :stroke-width="1.75" />
        <span class="font-semibold text-foreground">{{ botInfo.botName }}</span>
        <span v-if="botInfo.ownerName" class="text-muted-foreground">· {{ t('discord.settings.owner', { name: botInfo.ownerName }) }}</span>
      </div>

      <!-- Content intent status -->
      <div v-if="!botInfo.contentIntent">
        <Banner tone="warning" class="text-xs">
          <p>{{ t('discord.settings.intentOff') }}</p>
          <p class="mt-1 text-muted-foreground">{{ t('discord.settings.intentOffHow') }}</p>
        </Banner>
      </div>
      <div v-else class="flex items-center gap-1.5 text-muted-foreground">
        <CheckCircle2 class="h-3.5 w-3.5 text-success" :stroke-width="1.75" />
        {{ t('discord.settings.intentOn') }}
      </div>

      <!-- Invite link -->
      <div>
        <Button variant="outline" size="sm" @click="openInvite">
          <ExternalLink class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('discord.settings.inviteBot') }}
        </Button>
        <p class="mt-1.5 text-muted-foreground">{{ t('discord.settings.inviteBotHint') }}</p>
      </div>
    </div>

    <!-- Warning when token set but not tested yet -->
    <Banner v-if="hasToken && !botInfo" class="text-xs">
      {{ t('discord.settings.notTested') }}
      <template #actions>
        <Button variant="outline" size="xs" :disabled="!!pending" @click="test">
          <Loader2 v-if="pending === 'test'" class="h-3 w-3 animate-spin" />
          {{ t('discord.settings.test') }}
        </Button>
      </template>
    </Banner>

    <AutoTranslateSetting provider="discord" />
  </div>
</template>
