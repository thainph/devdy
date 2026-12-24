<script setup lang="ts">
/**
 * "Interrupted sessions" for the Remote Control web client, both layouts: a
 * banner while the Host has sessions a crash / power loss cut off, opening the
 * desktop's recovery list (the shared, props-only InterruptedRunsPanel) in a
 * bottom sheet on the phone or a modal at ≥1024px. Hidden when the Host lacks
 * `run_recovery` (or run actions): the list is never asked for then. Never
 * resumes on its own. Failures show as short codes in words, never raw text.
 */
import { computed, onBeforeUnmount, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronRight, PowerOff } from 'lucide-vue-next'
import { Modal } from '@/components/ui'
import { useToast } from '@/composables/useToast'
import InterruptedRunsPanel from '@/components/recovery/InterruptedRunsPanel.vue'
import { resumeToastMessages } from '@/lib/interruptedRuns'
import ControllerSheet from './ControllerSheet.vue'
import { createRecoveryApi, RecoveryError } from '../recovery'
import { useControllerSession } from '../session'

const props = defineProps<{ layout: 'phone' | 'desktop' }>()

const { t, te } = useI18n()
const session = useControllerSession()
const api = createRecoveryApi(session)
onBeforeUnmount(() => api.dispose())
const { toast } = useToast()

const open = ref(false)
const busy = ref(false)
const count = computed(() => api.rows.value.length)
const visible = computed(() => api.available.value && count.value > 0)

/** A short code in words: recovery's own first, else the app's notices. */
function codeText(code: string): string {
  const key = `recovery.errors.${code}`
  return te(key) ? t(key) : session.friendlyNotice(code)
}

function notify(msg: string, tone: 'success' | 'error'): void {
  if (props.layout === 'desktop') toast[tone](msg)
  else session.runStore.state.notice = msg
}

function failure(e: unknown): void {
  notify(codeText(e instanceof RecoveryError ? e.reason : 'action_failed'), 'error')
}

async function resume(ids: string[]): Promise<void> {
  if (!ids.length || busy.value) return
  busy.value = true
  try {
    const msg = resumeToastMessages(await api.resume(ids))
    if (msg.notDone) {
      const partial = t('recovery.toast.partial', { n: msg.notDone })
      notify(msg.firstError ? `${partial}: ${codeText(msg.firstError)}` : partial, 'error')
    } else if (msg.resumed) {
      notify(t('recovery.toast.resumed', { n: msg.resumed }, msg.resumed), 'success')
    }
    open.value = msg.notDone > 0 && count.value > 0
  } catch (e) {
    failure(e)
  } finally {
    busy.value = false
  }
}

async function dismiss(ids: string[]): Promise<void> {
  if (!ids.length || busy.value) return
  busy.value = true
  try {
    const n = await api.dismiss(ids)
    notify(t('recovery.toast.dismissed', { n }, n), 'success')
    if (!count.value) open.value = false
  } catch (e) {
    failure(e)
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <button
    v-if="visible"
    type="button"
    class="web-interrupted-banner z-20 flex items-center gap-2 rounded-2xl border border-warning/30 bg-popover/95 px-3.5 text-left text-sm text-popover-foreground shadow-lg"
    :class="layout === 'phone' ? 'absolute inset-x-2 bottom-2 min-h-12' : 'fixed bottom-4 left-1/2 -translate-x-1/2 min-h-10 z-40'"
    @click="open = true"
  >
    <PowerOff class="h-4 w-4 shrink-0 text-warning" :stroke-width="1.75" />
    <span class="min-w-0 flex-1 truncate">{{ t('recovery.title', { n: count }, count) }}</span>
    <span class="shrink-0 text-meta font-medium text-primary">{{ t('recovery.review') }}</span>
    <ChevronRight class="h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="1.75" />
  </button>

  <ControllerSheet
    v-if="layout === 'phone' && open && visible"
    :title="t('recovery.title', { n: count }, count)"
    @close="open = false"
  >
    <InterruptedRunsPanel :rows="api.rows.value" :busy="busy" @resume="resume" @dismiss="dismiss" @later="open = false" />
  </ControllerSheet>

  <Modal v-if="layout === 'desktop'" :open="open && visible" size="lg" :dismiss-on-overlay="false" @close="open = false">
    <template #header>
      <PowerOff class="h-4 w-4 shrink-0 text-warning" :stroke-width="1.75" />
      <h3 class="text-sm font-semibold flex-1">{{ t('recovery.title', { n: count }, count) }}</h3>
    </template>
    <InterruptedRunsPanel
      class="max-h-[70vh]"
      :rows="api.rows.value"
      :busy="busy"
      @resume="resume"
      @dismiss="dismiss"
      @later="open = false"
    />
  </Modal>
</template>
