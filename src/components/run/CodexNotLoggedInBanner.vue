<script setup lang="ts">
// Banner shown above the run composer when the Codex account for the current
// run is not logged in (codex_not_logged_in error from sidecar-codex).
// The input stays editable; only the Send button is locked (enforced by RunView).
import { useI18n } from 'vue-i18n'
import { LogIn } from 'lucide-vue-next'
import { Banner, Button } from '@/components/ui'

const props = defineProps<{
  /** Label of the Codex account that needs login; falls back to a generic message. */
  accountLabel?: string | null
}>()

defineEmits<{
  /** User clicked "Sign in to Codex" — caller should open Settings › Codex. */
  login: []
  openSettings: []
}>()

const { t } = useI18n()
</script>

<template>
  <Banner tone="warning" class="mx-4 mb-2">
    <p class="font-semibold">
      {{ props.accountLabel
          ? t('settings.codex.notLoggedIn.title', { label: props.accountLabel })
          : t('settings.codex.notLoggedIn.title', { label: '?' }) }}
    </p>
    <p class="mt-0.5 text-xs text-muted-foreground">{{ t('settings.codex.notLoggedIn.desc') }}</p>
    <template #actions>
      <Button size="xs" @click="$emit('login')">
        <LogIn class="h-3 w-3" :stroke-width="1.75" />
        {{ t('settings.codex.notLoggedIn.loginBtn') }}
      </Button>
      <Button size="xs" variant="ghost" @click="$emit('openSettings')">
        {{ t('settings.codex.notLoggedIn.settingsBtn') }}
      </Button>
    </template>
  </Banner>
</template>
