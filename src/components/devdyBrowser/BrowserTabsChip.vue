<script setup lang="ts">
// Usage row of the composer: "Browser · N tabs" while this session owns tabs in
// the shared Devdy Browser, with "Show" (`browser_show_run_tabs`) — an explicit
// user action, so it may focus the browser. Counts come from `browser_run_tabs`,
// re-read on every `browser:status` event and every few seconds while the run is
// active (tab opens/closes don't necessarily change the browser's state).
import { onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Globe } from 'lucide-vue-next'
import { invoke } from '@/lib/tauri'
import { isLive, runTabCount } from '@/lib/devdyBrowser'
import { useDevdyBrowserStore } from '@/stores/devdyBrowser'

const props = defineProps<{
  runId: string | null | undefined
  /** The run is running: keep the count fresh. */
  active: boolean
}>()

const POLL_MS = 5000

const { t } = useI18n()
const browser = useDevdyBrowserStore()
void browser.ensureListening()

const tabs = ref(0)
const showing = ref(false)
let req = 0
let timer: ReturnType<typeof setInterval> | null = null

async function refresh() {
  const id = props.runId
  const mine = ++req
  // No browser process (or no run): nothing to count, no need to ask.
  if (!id || (browser.status && !isLive(browser.status.state))) {
    tabs.value = 0
    return
  }
  try {
    const n = await invoke<number>('browser_run_tabs', { runId: id })
    if (mine === req) tabs.value = n
  } catch {
    // Older backend / not available: fall back to the last status snapshot.
    if (mine === req) tabs.value = runTabCount(browser.status, id)
  }
}

watch(() => props.runId, refresh, { immediate: true })
watch(() => browser.status, refresh)
watch(
  () => props.active,
  (on) => {
    if (timer) clearInterval(timer)
    timer = on ? setInterval(refresh, POLL_MS) : null
    if (!on) void refresh() // last count once the turn ends
  },
  { immediate: true },
)
onBeforeUnmount(() => {
  if (timer) clearInterval(timer)
  req++
})

async function show() {
  if (!props.runId) return
  showing.value = true
  try {
    await invoke('browser_show_run_tabs', { runId: props.runId })
  } catch {
    /* the tab may have just closed; the next refresh drops the chip */
  } finally {
    showing.value = false
    void refresh()
  }
}
</script>

<template>
  <span v-if="tabs > 0" class="inline-flex shrink-0 items-center gap-1 text-2xs text-muted-foreground">
    <span class="text-subtle-foreground">·</span>
    <Globe class="h-3 w-3" :stroke-width="1.75" />
    {{ t('devdyBrowser.run.chip', { n: tabs }, tabs) }}
    <button
      type="button"
      class="cursor-pointer font-medium text-primary hover:underline disabled:cursor-default disabled:opacity-50"
      :disabled="showing"
      :title="t('devdyBrowser.run.showTitle')"
      @click="show"
    >
      {{ t('devdyBrowser.run.show') }}
    </button>
  </span>
</template>
