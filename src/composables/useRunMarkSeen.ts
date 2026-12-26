import { onBeforeUnmount, watch, type Ref } from 'vue'
import { useRunsStore } from '@/stores/runs'
import { invoke } from '@/lib/tauri'

export function useRunMarkSeen(deps: {
  currentRunId: Readonly<Ref<string | null>>
  currentStatus: Readonly<Ref<string>>
}) {
  const { currentRunId, currentStatus } = deps
  const runsStore = useRunsStore()

  // A finished run on screen has been seen: the Host's read state clears its
  // unread dot on the Remote Control Inbox (every device). The backend only
  // counts it while the user is actually at the desktop. Checked when the run
  // finishes (after a beat, so its finish is stored first), when another run
  // opens, and when the window comes back to the front.
  const SEEN_DELAY_MS = 1500
  let seenTimer: ReturnType<typeof setTimeout> | null = null
  function markSeenSoon() {
    if (seenTimer) clearTimeout(seenTimer)
    seenTimer = setTimeout(() => {
      seenTimer = null
      const runId = currentRunId.value
      if (!runId || currentStatus.value === 'running' || document.visibilityState !== 'visible') return
      invoke('mark_run_seen', { runId })
        .then(() => {
          // Its History row stops reading as unread once it is off screen.
          const row = runsStore.runs.find((r) => r.id === runId)
          if (row) row.unread = false
        })
        .catch(() => { /* best effort */ })
    }, SEEN_DELAY_MS)
  }
  watch([currentRunId, currentStatus], markSeenSoon, { immediate: true })
  window.addEventListener('focus', markSeenSoon)
  onBeforeUnmount(() => {
    window.removeEventListener('focus', markSeenSoon)
    if (seenTimer) clearTimeout(seenTimer)
  })
}
