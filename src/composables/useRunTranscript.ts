/**
 * The transcript of the run a view shows (see `lib/runTranscript.ts`), wired
 * to the backend and the run's Tauri events.
 *
 * Only runs on screen get one, so only they listen to `run:events:<id>` /
 * `run:output:<id>` — Tauri sends those to a webview only while it listens.
 * Transcripts are shared per webview and run: two panes showing one run
 * attach once. One that no view holds any more is let go after a short grace
 * (a pane rebuilt by a layout change picks it up again, scroll and all).
 */
import { onActivated, onBeforeUnmount, onDeactivated, shallowRef, watch, type Ref, type ShallowRef } from 'vue'
import { listen } from '@tauri-apps/api/event'
import { RunTranscript, TranscriptRegistry, type TranscriptDeps } from '@/lib/runTranscript'
import { useRunsStore } from '@/stores/runs'
import { useLiveRunsStore } from '@/stores/liveRuns'

export { RunTranscript, TRANSCRIPT_PAGE_INITIAL, TRANSCRIPT_PAGE_STEP } from '@/lib/runTranscript'

export interface TranscriptOptions {
  /** Don't read this run's log from disk (see `TranscriptDeps.skipDisk`). */
  skipDisk?: (runId: string) => boolean
}

async function listenRun(runId: string, on: Parameters<TranscriptDeps['listen']>[1]): Promise<() => void> {
  const offs = await Promise.all([
    listen<unknown>(`run:events:${runId}`, (e) => on.events(e.payload)),
    listen<{ line: string; is_stderr: boolean; level?: string; seq?: number }>(`run:output:${runId}`, (e) =>
      on.output(e.payload),
    ),
    listen<{ log_end?: number | null }>(`run:done:${runId}`, (e) => on.done(e.payload)),
  ])
  return () => offs.forEach((f) => f())
}

let registry: TranscriptRegistry | null = null
// Per webview (module state): options of the latest view — they only read
// the shared stores, so any view's are as good as another's.
let options: TranscriptOptions = {}

function transcripts(): TranscriptRegistry {
  if (registry) return registry
  const runs = useRunsStore()
  const live = useLiveRunsStore()
  const deps: TranscriptDeps = {
    api: runs,
    listen: listenRun,
    skipDisk: (id) => options.skipDisk?.(id) ?? false,
    onSlashCommands: (id, cmds) => {
      const engine = runs.runs.find((r) => r.id === id)?.engine ?? runs.runMeta.get(id)?.engine
      live.cacheSlashCommands(engine, cmds)
    },
  }
  const reg = new TranscriptRegistry((id) => new RunTranscript(id, deps))
  // A line written to a run's log while it wasn't live: its transcript reads it.
  live.onLogAppended((id) => reg.get(id)?.logAppended())
  registry = reg
  return reg
}

/**
 * The transcript of the run `runId` names, while the calling view is on
 * screen: a view kept alive in a background tab (deactivated) holds none —
 * it isn't shown, so it doesn't follow the stream.
 */
export function useRunTranscript(
  runId: Ref<string | null>,
  opts: TranscriptOptions = {},
): ShallowRef<RunTranscript | null> {
  options = opts
  const live = useLiveRunsStore()
  const reg = transcripts()
  const token = Symbol('runTranscript')
  const current = shallowRef<RunTranscript | null>(null)
  let holding: string | null = null
  let active = true
  function sync() {
    const want = active ? runId.value : null
    if (want === holding) return
    if (holding) reg.release(holding)
    holding = want
    current.value = want ? reg.acquire(want) : null
    live.setShown(token, want)
  }
  // Sync: a caller that just set the run id reads the transcript right away.
  watch(runId, sync, { immediate: true, flush: 'sync' })
  onActivated(() => {
    active = true
    sync()
  })
  onDeactivated(() => {
    active = false
    sync()
  })
  onBeforeUnmount(() => {
    active = false
    sync()
  })
  return current
}
