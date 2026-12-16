<script setup lang="ts">
// Settings → Slack: the connected workspaces (add a token, test, remove), how
// to get a token, auto-translation, and the marked customers. Tokens go
// straight to the backend (Keychain) and are never read back.
import { onBeforeUnmount, ref, useId } from 'vue'
import { useI18n } from 'vue-i18n'
import { Loader2, Plus, Slack, Trash2 } from 'lucide-vue-next'
import { Button, Card, Input } from '@/components/ui'
import SlackCustomersSettings from '@/components/SlackCustomersSettings.vue'
import { useSlackText } from '@/components/slack/useSlackText'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { createRequestGuard } from '@/lib/requestGuard'
import { SLACK_SCOPES, upsertSlackAccount, type SlackAccount } from '@/lib/slackAccounts'
import { errorCode } from '@/lib/slackTypes'
import { invoke } from '@/lib/tauri'
import AutoTranslateSetting from './AutoTranslateSetting.vue'
import SlackAccountRow from './SlackAccountRow.vue'

const { t, te } = useI18n()
const { confirm } = useConfirm()
const { toast } = useToast()
const { errorText } = useSlackText()
const tokenId = useId()

const accounts = ref<SlackAccount[] | null>(null)
const loadError = ref<string | null>(null)
const tokenInput = ref('')
const addError = ref<string | null>(null)
/** Test / Remove failures, by account. */
const rowErrors = ref<Record<string, string>>({})
/** The account whose token was just found to work (added or tested). */
const testedId = ref<string | null>(null)
/** The one action running: they lock each other out. `id` is null while adding. */
const pending = ref<{ kind: 'add' | 'test' | 'delete'; id: string | null } | null>(null)

// Apart: a reload must not make the running action's answer stale.
const loadGuard = createRequestGuard()
const actionGuard = createRequestGuard()
onBeforeUnmount(() => {
  loadGuard.dispose()
  actionGuard.dispose()
  tokenInput.value = ''
})

const nameOf = (a: SlackAccount) => a.teamName || t('slack.settings.unnamed')

function errorLine(e: unknown): string {
  const { code, detail } = errorCode(e)
  const own = `slack.settings.errors.${code}`
  return code && te(own) ? t(own) : errorText(code, detail)
}

async function load() {
  const isCurrent = loadGuard.begin()
  try {
    const list = await invoke<SlackAccount[]>('list_slack_accounts')
    if (!isCurrent()) return
    accounts.value = list
    loadError.value = null
  } catch (e) {
    if (isCurrent()) loadError.value = errorLine(e)
  }
}
void load()

/** Run one action under the lock; its outcome is dropped once unmounted. */
async function run<T>(
  action: NonNullable<typeof pending.value>,
  request: () => Promise<T>,
  onDone: (result: T) => void,
  onError: (message: string, code: string | null) => void,
) {
  pending.value = action
  const isCurrent = actionGuard.begin()
  try {
    const result = await request()
    if (!isCurrent()) return
    pending.value = null
    onDone(result)
    // Accounts of the same workspace may have been merged.
    void load()
  } catch (e) {
    if (!isCurrent()) return
    pending.value = null
    onError(errorLine(e), errorCode(e).code)
    void load()
  }
}

/** Forget what the last action said about a row. */
function clearRow(id: string) {
  if (testedId.value === id) testedId.value = null
  const next = { ...rowErrors.value }
  delete next[id]
  rowErrors.value = next
}

async function add() {
  const token = tokenInput.value.trim()
  if (pending.value || !token) return
  addError.value = null
  await run(
    { kind: 'add', id: null },
    () => invoke<SlackAccount>('add_slack_account', { token }),
    (a) => {
      tokenInput.value = ''
      accounts.value = upsertSlackAccount(accounts.value ?? [], a)
      clearRow(a.id)
      testedId.value = a.id
      toast.success(t('slack.settings.added', { name: nameOf(a) }))
    },
    (message, code) => {
      addError.value = message
      // Slack never judged the token: keep it in the field for another try.
      if (code !== 'network' && code !== 'rate_limited') tokenInput.value = ''
    },
  )
}

async function test(id: string) {
  if (pending.value) return
  clearRow(id)
  await run(
    { kind: 'test', id },
    () => invoke<SlackAccount>('test_slack_account', { id }),
    (a) => {
      accounts.value = upsertSlackAccount(accounts.value ?? [], a, id)
      testedId.value = a.id
    },
    (message) => (rowErrors.value = { ...rowErrors.value, [id]: message }),
  )
}

async function remove(a: SlackAccount) {
  if (pending.value) return
  // Locked while the confirmation is open too.
  pending.value = { kind: 'delete', id: a.id }
  const ok = await confirm({
    title: t('slack.settings.deleteTitle'),
    message: t('slack.settings.deleteMessage', { name: nameOf(a) }),
    confirmLabel: t('slack.settings.deleteConfirm'),
    variant: 'destructive',
  })
  // Left the screen with the confirmation still open: the answer no longer counts.
  if (!ok || actionGuard.isDisposed()) {
    pending.value = null
    return
  }
  clearRow(a.id)
  await run(
    { kind: 'delete', id: a.id },
    () => invoke('delete_slack_account', { id: a.id }),
    () => {
      accounts.value = (accounts.value ?? []).filter((x) => x.id !== a.id)
      toast.success(t('slack.settings.deleted', { name: nameOf(a) }))
    },
    (message) => (rowErrors.value = { ...rowErrors.value, [a.id]: message }),
  )
}

const isPending = (kind: 'test' | 'delete', id: string) => pending.value?.kind === kind && pending.value.id === id
</script>

<template>
  <div class="space-y-4">
    <Card body-class="p-4 space-y-4">
      <template #header>
        <Slack class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
        <span class="text-xs font-semibold">{{ t('slack.settings.title') }}</span>
      </template>

      <p class="text-meta text-muted-foreground">{{ t('slack.settings.subtitle') }}</p>

      <div class="space-y-2">
        <div v-if="loadError" class="flex items-center gap-2">
          <p class="text-meta text-destructive" role="alert">{{ loadError }}</p>
          <Button variant="outline" size="xs" :disabled="!!pending" @click="load">{{ t('slack.settings.reload') }}</Button>
        </div>
        <div v-else-if="!accounts" class="h-14 animate-pulse rounded-md border border-border bg-card" />
        <p
          v-else-if="!accounts.length"
          class="rounded-md border border-dashed border-border/70 px-3 py-4 text-center text-meta text-muted-foreground"
        >
          {{ t('slack.settings.empty') }}
        </p>
        <ul v-if="accounts?.length" class="space-y-2">
          <SlackAccountRow v-for="a in accounts" :key="a.id" :account="a" :error="rowErrors[a.id]" :tested="testedId === a.id">
            <Button variant="outline" size="xs" :disabled="!!pending" @click="test(a.id)">
              <Loader2 v-if="isPending('test', a.id)" class="h-3 w-3 animate-spin" />
              {{ t('slack.settings.test') }}
            </Button>
            <Button
              variant="destructive-ghost"
              size="icon-sm"
              :disabled="!!pending"
              :title="t('slack.settings.delete')"
              :aria-label="t('slack.settings.deleteNamed', { name: nameOf(a) })"
              @click="remove(a)"
            >
              <Loader2 v-if="isPending('delete', a.id)" class="h-3.5 w-3.5 animate-spin" />
              <Trash2 v-else class="h-3.5 w-3.5" :stroke-width="1.75" />
            </Button>
          </SlackAccountRow>
        </ul>
      </div>

      <div class="space-y-2 border-t border-border/60 pt-3">
        <label :for="tokenId" class="block text-meta font-medium uppercase tracking-wider text-muted-foreground">{{ t('slack.settings.tokenLabel') }}</label>
        <div class="flex gap-2">
          <Input
            :id="tokenId"
            v-model="tokenInput"
            type="password"
            autocomplete="off"
            class="flex-1 font-mono"
            :placeholder="t('slack.settings.tokenPlaceholder')"
            :invalid="!!addError"
            :disabled="pending?.kind === 'add'"
            :aria-describedby="`${tokenId}-note`"
            @keydown.enter.prevent="add"
          />
          <Button :disabled="!tokenInput.trim() || !!pending" @click="add">
            <Loader2 v-if="pending?.kind === 'add'" class="h-3.5 w-3.5 animate-spin" />
            <Plus v-else class="h-3.5 w-3.5" :stroke-width="2" />
            {{ t('slack.settings.add') }}
          </Button>
        </div>
        <p :id="`${tokenId}-note`" class="text-meta" :class="addError ? 'text-destructive' : 'text-muted-foreground'">
          {{ addError ?? t('slack.settings.tokenHint') }}
        </p>
      </div>

      <details class="rounded-md border border-border bg-muted/40 px-3 py-2 text-xs text-muted-foreground">
        <summary class="cursor-pointer font-medium text-foreground">{{ t('slack.settings.guideTitle') }}</summary>
        <ol class="mt-2 list-inside list-decimal space-y-1.5">
          <li>{{ t('slack.settings.guide1') }}</li>
          <li>
            {{ t('slack.settings.guide2') }}
            <code class="select-all break-words font-mono text-foreground">{{ SLACK_SCOPES }}</code>
          </li>
          <li>{{ t('slack.settings.guide3') }}</li>
        </ol>
      </details>

      <AutoTranslateSetting provider="slack" />
    </Card>

    <SlackCustomersSettings />
  </div>
</template>
