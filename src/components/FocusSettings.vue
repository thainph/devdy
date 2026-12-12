<script setup lang="ts">
// Settings → "Working hours & reminders" on the desktop: the shared
// FocusSettingsCard over the focus store (Tauri). The web Settings renders the
// same card over the Host's focus_settings_* actions.
import { onMounted, ref } from 'vue'
import { useToast } from '@/composables/useToast'
import { useFocusStore } from '@/stores/focus'
import type { FocusSettings } from '@/lib/focus'
import FocusSettingsCard from '@/components/settings/FocusSettingsCard.vue'

const { toast } = useToast()
const store = useFocusStore()
const loaded = ref(false)

onMounted(async () => {
  await store.loadSettings()
  loaded.value = true
})

async function save(next: FocusSettings): Promise<boolean> {
  try {
    await store.saveSettings(next)
    return true
  } catch (e) {
    toast.error(String(e))
    return false
  }
}
</script>

<template>
  <FocusSettingsCard :settings="loaded ? store.settings : null" :save="save" />
</template>
