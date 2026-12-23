<script setup lang="ts">
// Above the composer, once per machine: the first time a session runs in a
// project with an enabled Playwright MCP server while Devdy Browser is neither
// enabled nor dismissed (`browser_consent_needed`), offer it. Non-blocking —
// the run goes on with its own browser either way. Enable sets
// `browser_enabled`, Not now `browser_consent_dismissed` (both machine-local);
// Settings → Browser stays the other way in.
import { computed, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Globe } from 'lucide-vue-next'
import { Banner, Button } from '@/components/ui'
import { invoke } from '@/lib/tauri'
import { isOn, type BrowserSettingKey } from '@/lib/devdyBrowser'
import { useAppSettingsStore } from '@/stores/appSettings'
import { useDevdyBrowserStore } from '@/stores/devdyBrowser'

const props = defineProps<{
  projectId: string | null | undefined
  /** A run is (now) running in this view: the moment to ask. */
  active: boolean
}>()

const { t } = useI18n()
const appSettings = useAppSettingsStore()
const browser = useDevdyBrowserStore()

const needed = ref(false)
const saving = ref<BrowserSettingKey | null>(null)
const error = ref<string | null>(null)
/** Projects already asked about by this view. */
const checked = new Set<string>()

// Answered anywhere (another run view, Settings) → hide here too.
const answered = computed(() => {
  const s = appSettings.settings
  return !!s && (isOn(s.browser_enabled) || isOn(s.browser_consent_dismissed))
})
const shown = computed(() => needed.value && !answered.value)

async function check() {
  const id = props.projectId
  if (!props.active || !id || checked.has(id)) return
  checked.add(id)
  try {
    needed.value = await invoke<boolean>('browser_consent_needed', { projectId: id })
  } catch {
    needed.value = false // older backend: nothing to ask
  }
}

onMounted(() => {
  appSettings.ensureLoaded().catch(() => {})
})
watch(() => [props.projectId, props.active] as const, check, { immediate: true })

async function answer(key: 'browser_enabled' | 'browser_consent_dismissed') {
  saving.value = key
  error.value = null
  try {
    await browser.setSetting(key, 'true')
    needed.value = false
  } catch (e) {
    error.value = String(e)
  } finally {
    saving.value = null
  }
}
</script>

<template>
  <Banner v-if="shown" tone="info" :icon="Globe" live class="mb-2">
    <div class="flex flex-wrap items-center gap-x-3 gap-y-2">
      <div class="min-w-0 flex-[1_1_18rem]">
        <p>{{ t('devdyBrowser.run.consent') }}</p>
        <p v-if="error" class="text-destructive">{{ error }}</p>
      </div>
      <div class="flex flex-wrap gap-1.5">
        <Button size="xs" :disabled="!!saving" @click="answer('browser_enabled')">
          {{ t('devdyBrowser.run.enable') }}
        </Button>
        <Button variant="outline" size="xs" :disabled="!!saving" @click="answer('browser_consent_dismissed')">
          {{ t('devdyBrowser.run.notNow') }}
        </Button>
      </div>
    </div>
  </Banner>
</template>
