<script setup lang="ts">
// Manage extra GitHub logins the PR inbox treats as bots (on top of GitHub's
// own bot flag) — for service accounts that are plain "User"s on GitHub.
// Plain list in, add / remove out: the desktop keeps the list in its store
// (PrInboxBotAccountsModal), the Remote Control web pane in its own
// preferences. Logins are trimmed and compared case-insensitively there.
import { ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { Modal, Button, Input } from '@/components/ui'
import { Plus, X } from 'lucide-vue-next'

defineProps<{ open: boolean; logins: readonly string[] }>()
const emit = defineEmits<{ close: []; add: [login: string]; remove: [login: string] }>()

const { t } = useI18n()
const draft = ref('')

function add() {
  // Accept a pasted `@login` too.
  const login = draft.value.trim().replace(/^@/, '')
  if (!login) return
  emit('add', login)
  draft.value = ''
}
</script>

<template>
  <Modal :open="open" :title="t('prInbox.botAccounts.title')" size="sm" @close="emit('close')">
    <div class="flex flex-col gap-3 px-4 py-4">
      <p class="text-xs text-muted-foreground">{{ t('prInbox.botAccounts.hint') }}</p>
      <form class="flex items-center gap-2" @submit.prevent="add">
        <Input v-model="draft" :placeholder="t('prInbox.botAccounts.placeholder')" class="flex-1" />
        <Button type="submit" :disabled="!draft.trim()">
          <Plus class="h-3.5 w-3.5" :stroke-width="2" />
          {{ t('prInbox.botAccounts.add') }}
        </Button>
      </form>
      <p v-if="logins.length === 0" class="text-xs text-subtle-foreground">
        {{ t('prInbox.botAccounts.empty') }}
      </p>
      <ul v-else class="flex flex-col divide-y divide-border/60 rounded-md border border-border/60">
        <li v-for="login in logins" :key="login" class="flex items-center justify-between gap-2 px-3 py-1.5">
          <span class="font-mono text-xs truncate">{{ login }}</span>
          <Button
            variant="destructive-ghost"
            size="icon-sm"
            :title="t('prInbox.botAccounts.remove')"
            :aria-label="t('prInbox.botAccounts.remove')"
            @click="emit('remove', login)"
          >
            <X class="h-3.5 w-3.5" :stroke-width="2" />
          </Button>
        </li>
      </ul>
    </div>
    <template #footer>
      <Button variant="outline" @click="emit('close')">{{ t('common.close') }}</Button>
    </template>
  </Modal>
</template>
