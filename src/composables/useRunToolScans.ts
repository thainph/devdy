// Whole-run tool scans of the run on screen, for the side panels: the tool
// records behind "files changed", and the Bash / BashOutput records (with their
// output) behind the Bash commands panel. Refreshed when a turn ends; tool
// calls that came in live since are added from the transcript.
import { computed, shallowRef, watch, type Ref, type ShallowRef } from 'vue'
import { useRunsStore } from '@/stores/runs'
import { parseStreamLogWindow, type StreamEntry } from '@/lib/streamEvents'
import type { RunTranscript } from '@/lib/runTranscript'
import { changedFiles } from '@/lib/toolFiles'
import { bashHistory } from '@/lib/bashHistory'
import { memoOnTools } from '@/lib/entryCache'

export function useRunToolScans(deps: {
  currentRunId: Readonly<Ref<string | null>>
  currentStatus: Readonly<Ref<string>>
  transcriptRef: ShallowRef<RunTranscript | null>
}) {
  const { currentRunId, currentStatus, transcriptRef } = deps
  const runsStore = useRunsStore()

  // Tool entries covering the WHOLE run (not just the loaded window), used only
  // to build the "files changed" list. shallowRef + a pruned payload keeps this
  // small: the backend strips file bodies and tool output before sending. Tool
  // calls that came in live since are added from the transcript.
  const toolScanEntries = shallowRef<StreamEntry[]>([])

  /**
   * Populate `toolScanEntries` for the run on screen.
   *
   * Fire-and-forget on purpose: the run view paints from its own page load, and
   * the "files changed" button simply appears once this resolves. Failing is
   * non-fatal — the button stays hidden rather than blocking the view.
   */
  async function loadToolScan(runId: string) {
    try {
      const records = await runsStore.getRunToolRecords(runId)
      if (currentRunId.value !== runId) return
      toolScanEntries.value = parseStreamLogWindow(records).entries
    } catch {
      if (currentRunId.value === runId) toolScanEntries.value = []
    }
  }

  // Bash / BashOutput entries covering the whole run, WITH their output (capped
  // by the backend) and result timestamps — the Bash commands panel's source.
  // Same fire-and-forget contract as `loadToolScan`.
  const bashScanEntries = shallowRef<StreamEntry[]>([])
  const historyBashOffsets = new Map<string, number>()
  async function loadBashScan(runId: string) {
    try {
      const records = await runsStore.getRunBashRecords(runId)
      if (currentRunId.value !== runId) return
      historyBashOffsets.clear()
      for (const record of records) {
        const parsed = parseStreamLogWindow([record.json])
        for (const entry of parsed.entries) if (entry.kind === 'tool') historyBashOffsets.set(entry.id, record.offset)
      }
      bashScanEntries.value = parseStreamLogWindow(records.map((r) => r.json)).entries
    } catch {
      if (currentRunId.value === runId) bashScanEntries.value = []
    }
  }

  // Whole-run scans per run, refreshed when a turn ends (what came in live is
  // then on disk). A never-started run has nothing to scan.
  watch(
    [currentRunId, () => transcriptRef.value?.turnsEnded.value ?? 0],
    ([id], prev) => {
      if (!prev || id !== prev[0]) {
        toolScanEntries.value = []
        bashScanEntries.value = []
        historyBashOffsets.clear()
      }
      if (!id || runsStore.runs.find((r) => r.id === id)?.status === 'fetched') return
      void loadToolScan(id)
      void loadBashScan(id)
    },
    { immediate: true },
  )

  /** Whole-run tool entries: the scan, with the calls that came in live since. */
  function withLiveTools(scan: StreamEntry[]): StreamEntry[] {
    const live = transcriptRef.value?.liveTools() ?? []
    if (!live.length) return scan
    const ids = new Set(live.map((e) => (e.kind === 'tool' ? e.id : '')))
    return [...scan.filter((e) => e.kind !== 'tool' || !ids.has(e.id)), ...live]
  }

  // Entries the "files changed" list is derived from. It must reflect the WHOLE
  // run, not the window currently on screen — otherwise a long conversation
  // silently under-reports what it changed: the backend scans the log and
  // returns the (pruned) tool records, and calls that came in live are added.
  const mentionedFileEntries = computed(() => withLiveTools(toolScanEntries.value))
  // Both derivations only read tool entries: re-run them when one changed, not
  // on every streamed text delta, and hand the side panels the same array
  // (identity) while nothing did.
  const changedFilesOf = memoOnTools(changedFiles)
  const sessionChangedFiles = computed(() => changedFilesOf(mentionedFileEntries.value))
  // The Bash panel's commands: the run's own scan, which keeps the output
  // `get_run_tool_records` strips, plus the calls that came in live.
  const bashHistoryOf = memoOnTools((entries: readonly StreamEntry[], live: boolean) => bashHistory(entries, { live }))
  const sessionBashCommands = computed(() =>
    bashHistoryOf(withLiveTools(bashScanEntries.value), currentStatus.value === 'running'),
  )

  return { toolScanEntries, bashScanEntries, historyBashOffsets, withLiveTools, sessionChangedFiles, sessionBashCommands }
}
