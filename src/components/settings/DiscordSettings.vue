<script setup lang="ts">
// Discord bot token settings: set, test, delete the bot token; display bot name,
// owner, and content intent status; bot invite link; setup guide.
import { ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { invoke } from '@/lib/tauri'
import { openUrl } from '@tauri-apps/plugin-opener'
import { CheckCircle2, ExternalLink, Loader2, Trash2 } from 'lucide-vue-next'
import { Banner, Button, Input } from '@/components/ui'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'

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

const tokenInput = ref('')
const botInfo = ref<DiscordBotInfo | null>(null)
const hasToken = ref(false)
const saving = ref(false)
const testing = ref(false)
const deleting = ref(false)
const saveError = ref<string | null>(null)
const testError = ref<string | null>(null)

async function loadStatus() {
  try {
    const status = await invoke<{ hasToken: boolean }>('get_discord_bot_status')
    hasToken.value = status.hasToken
  } catch {
    hasToken.value = false
  }
}

loadStatus()

async function save() {
  const token = tokenInput.value.trim()
  if (!token) return
  saving.value = true
  saveError.value = null
  testError.value = null
  try {
    botInfo.value = await invoke<DiscordBotInfo>('set_discord_bot_token', { token })
    hasToken.value = true
    tokenInput.value = '' // Never keep the token value in state
    toast.success(t('discord.settings.saved'))
  } catch (e) {
    saveError.value = String(e)
  } finally {
    saving.value = false
  }
}

async function test() {
  testing.value = true
  testError.value = null
  try {
    botInfo.value = await invoke<DiscordBotInfo>('test_discord_bot')
    toast.success(t('discord.settings.testOk'))
  } catch (e) {
    testError.value = String(e)
    botInfo.value = null
  } finally {
    testing.value = false
  }
}

async function remove() {
  const ok = await confirm({
    title: t('discord.settings.deleteTitle'),
    message: t('discord.settings.deleteMessage'),
    confirmLabel: t('discord.settings.deleteConfirm'),
    variant: 'destructive',
  })
  if (!ok) return
  deleting.value = true
  try {
    await invoke('delete_discord_bot_token')
    hasToken.value = false
    botInfo.value = null
    tokenInput.value = ''
    toast.success(t('discord.settings.deleted'))
  } catch (e) {
    toast.error(String(e))
  } finally {
    deleting.value = false
  }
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
      <label class="text-xs font-medium text-foreground">
        {{ t('discord.settings.tokenLabel') }}
        <span v-if="hasToken" class="ml-1.5 text-muted-foreground">({{ t('discord.settings.tokenSet') }})</span>
      </label>
      <div class="flex gap-2">
        <Input
          v-model="tokenInput"
          type="password"
          autocomplete="off"
          :placeholder="hasToken ? t('discord.settings.tokenPlaceholderSet') : t('discord.settings.tokenPlaceholder')"
          class="flex-1 font-mono"
        />
        <Button :disabled="!tokenInput.trim() || saving" @click="save">
          <Loader2 v-if="saving" class="h-3.5 w-3.5 animate-spin" />
          {{ t('discord.settings.save') }}
        </Button>
      </div>
      <p v-if="saveError" class="text-xs text-destructive">{{ saveError }}</p>
    </div>

    <!-- Token actions -->
    <div v-if="hasToken" class="flex flex-wrap gap-2">
      <Button variant="outline" size="sm" :disabled="testing" @click="test">
        <Loader2 v-if="testing" class="h-3.5 w-3.5 animate-spin" />
        {{ t('discord.settings.test') }}
      </Button>
      <Button variant="outline" size="sm" :disabled="deleting" class="text-destructive hover:text-destructive" @click="remove">
        <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
        {{ t('discord.settings.delete') }}
      </Button>
    </div>
    <p v-if="testError" class="text-xs text-destructive">{{ testError }}</p>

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
        <Button variant="outline" size="xs" :disabled="testing" @click="test">
          <Loader2 v-if="testing" class="h-3 w-3 animate-spin" />
          {{ t('discord.settings.test') }}
        </Button>
      </template>
    </Banner>
  </div>
</template>
