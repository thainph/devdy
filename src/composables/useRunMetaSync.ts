// The composer's engine / model / permission-mode selection is the single
// source of truth shared with a remote controller: local edits are pushed to
// the backend store, controller-originated edits (`run:meta:<id>`) are applied
// back onto the selectors.
import { nextTick, onUnmounted, watch, type Ref } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { invoke } from '@/lib/tauri'
import { useRunsStore } from '@/stores/runs'

export function useRunMetaSync(deps: {
  currentRunId: Readonly<Ref<string | null>>
  permissionMode: Ref<string>
}) {
  const { currentRunId, permissionMode } = deps
  const runsStore = useRunsStore()

  // ── Remote meta sync ────────────────────────────────────────────────────────
  // The composer's engine / model / permission-mode selection is the single source
  // of truth shared with a remote controller. Local edits are pushed to the backend
  // store (which fans them out to the controller); controller-originated edits are
  // applied back onto these selectors. `applyingRemoteMeta` guards the echo so an
  // applied value doesn't bounce straight back out.
  let applyingRemoteMeta = false
  let metaUnlisten: UnlistenFn | null = null
  function pushRunMeta(): void {
    if (applyingRemoteMeta) return
    const id = currentRunId.value
    if (!id) return
    void invoke('set_run_meta', {
      runId: id,
      permissionMode: permissionMode.value,
    })
  }
  watch([permissionMode], () => pushRunMeta())
  watch(
    currentRunId,
    async (id, _prev, onCleanup) => {
      if (metaUnlisten) {
        metaUnlisten()
        metaUnlisten = null
      }
      if (!id) return
      // A quick switch (or unmount) while `listen` is pending makes this call
      // stale: its listener would apply run A's selection to run B. Drop it.
      let stale = false
      onCleanup(() => { stale = true })
      const unlisten = await listen<{
        engine?: string | null
        model?: string | null
        model_pin?: string | null
        permission_mode?: string | null
        default_engine?: string | null
        default_model?: string | null
      }>(`run:meta:${id}`, (e) => {
        const m = e.payload
        applyingRemoteMeta = true
        // Engine change: set_run_engine sends back the confirmed engine.
        if (typeof m.engine === 'string' && m.engine) {
          const run = runsStore.runs.find(r => r.id === id)
          if (run) run.engine = m.engine
        }
        // Model-pin change: backend sends { engine, model, model_pin }.
        // Only update model_pin — run.model is set by system.init in the transcript,
        // not by the meta event (which only reflects the *next* turn's intent).
        if (typeof m.model_pin === 'string') {
          const pin = m.model_pin || null
          const run = runsStore.runs.find(r => r.id === id)
          if (run) run.model_pin = pin
          const cached = runsStore.runMeta.get(id)
          if (cached) cached.model_pin = pin
        }
        // Permission-mode change: backend sends { permission_mode } only.
        if (typeof m.permission_mode === 'string') permissionMode.value = m.permission_mode
        void nextTick(() => {
          applyingRemoteMeta = false
        })
      })
      if (stale) {
        unlisten()
        return
      }
      metaUnlisten = unlisten
      // Seed the store with the current selection so a controller pairing right now
      // lands on the correct permission mode instead of a blank/default.
      pushRunMeta()
    },
    { immediate: true },
  )

  onUnmounted(() => {
    metaUnlisten?.()
    metaUnlisten = null
  })
}
