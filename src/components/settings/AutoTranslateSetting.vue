<script setup lang="ts">
// AutoTranslateRow over the desktop's settings. Writes its key itself, like
// WindowTabsSettings (SettingsView's auto-save never touches it).
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { invoke } from '@/lib/tauri'
import { autoTranslateKey, autoTranslateOn } from '@/lib/slackAccounts'
import type { ThreadProvider } from '@/lib/providerOf'
import { useToast } from '@/composables/useToast'
import { useAppSettingsStore } from '@/stores/appSettings'
import AutoTranslateRow from './AutoTranslateRow.vue'

const props = defineProps<{ provider: ThreadProvider }>()

const { t } = useI18n()
const { toast } = useToast()
const appSettings = useAppSettingsStore()
// Read again on every visit: the web client may have flipped the switch. Locked
// meanwhile, so a late answer never undoes a toggle.
const loading = ref(true)
appSettings
  .refresh()
  .catch(() => {})
  .finally(() => (loading.value = false))

const on = computed(() => autoTranslateOn(appSettings.settings, props.provider))
const saving = ref(false)

async function toggle() {
  saving.value = true
  try {
    await invoke('update_setting', { key: autoTranslateKey(props.provider), value: String(!on.value) })
    await appSettings.refresh()
  } catch (e) {
    toast.error(t('slack.autoTranslate.saveFailed', { error: String(e) }))
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <AutoTranslateRow :provider="provider" :checked="on" :loading="loading || saving || !appSettings.loaded" @toggle="toggle" />
</template>
