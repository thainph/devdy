<script setup lang="ts">
// Startup prompt (main window, once per launch): sessions the previous app
// session left mid-turn (crash, power loss, force quit) are `interrupted`.
// The list and its actions are InterruptedRunsPanel (props only, shared with
// the Remote Control web client); this feeds it from the store and carries
// out its actions. Never resumes on its own; closing it ("Decide later")
// leaves them interrupted (History keeps the badge and a Resume action).
import { onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { PowerOff } from 'lucide-vue-next'
import { Modal } from '@/components/ui'
import { useToast } from '@/composables/useToast'
import { claimInterruptedPrompt, useInterruptedRunsStore } from '@/stores/interruptedRuns'
import { resumeToastMessages } from '@/lib/interruptedRuns'
import InterruptedRunsPanel from './InterruptedRunsPanel.vue'

const { t } = useI18n()
const { toast } = useToast()
const store = useInterruptedRunsStore()

const open = ref(false)
const busy = ref(false)

onMounted(async () => {
  if (!claimInterruptedPrompt()) return
  try {
    const list = await store.load()
    if (list.length) open.value = true
  } catch {
    // Outside the Tauri shell (browser dev), or the DB isn't ready: no prompt.
  }
})

async function resume(ids: string[]) {
  if (!ids.length || busy.value) return
  busy.value = true
  try {
    const report = await store.resume(ids)
    const msg = resumeToastMessages(report)
    if (msg.resumed) toast.success(t('recovery.toast.resumed', { n: msg.resumed }, msg.resumed))
    if (msg.notDone) {
      const partial = t('recovery.toast.partial', { n: msg.notDone })
      toast.error(msg.firstError ? `${partial}: ${msg.firstError}` : partial)
    }
    // Resumed or not, the user has decided for this batch.
    open.value = msg.notDone > 0 && store.rows.length > 0
  } catch (e) {
    toast.error(String(e))
  } finally {
    busy.value = false
  }
}

async function dismiss(ids: string[]) {
  if (!ids.length || busy.value) return
  busy.value = true
  try {
    const dismissed = await store.dismiss(ids)
    toast.success(t('recovery.toast.dismissed', { n: dismissed.length }, dismissed.length))
    if (!store.rows.length) open.value = false
  } catch (e) {
    toast.error(String(e))
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <Modal :open="open" size="lg" :dismiss-on-overlay="false" @close="open = false">
    <template #header>
      <PowerOff class="h-4 w-4 shrink-0 text-warning" :stroke-width="1.75" />
      <h3 class="text-sm font-semibold flex-1">
        {{ t('recovery.title', { n: store.rows.length }, store.rows.length) }}
      </h3>
    </template>
    <InterruptedRunsPanel
      class="max-h-[70vh]"
      :rows="store.rows"
      :busy="busy"
      @resume="resume"
      @dismiss="dismiss"
      @later="open = false"
    />
  </Modal>
</template>
