// Moving through the run's transcript: its loaded window paged older / newer
// (or re-read at a byte offset), following the end, the jump-between-prompts
// navigator over the WHOLE session (a scan of the log, not just the window),
// and the reading position remembered per session (useScrollMemory).
import { computed, nextTick, onUnmounted, ref, shallowRef, watch, type Ref, type ShallowRef } from 'vue'
import { useRunsStore } from '@/stores/runs'
import type { useFollowAfterSend } from '@/composables/useFollowAfterSend'
import type { useScrollJumpGuard } from '@/composables/useScrollJumpGuard'
import { useScrollMemory } from '@/composables/useScrollMemory'
import { useTurnNavigator, turnLabel } from '@/composables/useTurnNavigator'
import { tailMark } from '@/lib/sessionLanding'
import type { RunTranscript } from '@/lib/runTranscript'
import { createStreamState, applyStreamEvent, type StreamEntry } from '@/lib/streamEvents'
import { nextPromptTarget, prevPromptTarget, promptsBefore } from '@/lib/remoteDesktop/promptNav'
import { stableList } from '@/lib/entryCache'
import { mergeNavTurns, turnNavDirection } from '@/lib/runViewHelpers'

export function useRunTranscriptNav(deps: {
  convEl: Readonly<Ref<HTMLElement | null>>
  transcriptRef: ShallowRef<RunTranscript | null>
  currentRunId: Readonly<Ref<string | null>>
  tEntries: Readonly<Ref<StreamEntry[]>>
  tHasStream: Readonly<Ref<boolean>>
  tLegacyText: Readonly<Ref<string>>
  tLoading: Readonly<Ref<boolean>>
  tLoadingMore: Readonly<Ref<boolean>>
  tHasOlder: Readonly<Ref<boolean>>
  tHasNewer: Readonly<Ref<boolean>>
  follow: ReturnType<typeof useFollowAfterSend>
  jumpGuard: ReturnType<typeof useScrollJumpGuard>
  memRunId: Ref<string | null>
  memProjectId: Ref<string>
  /** A run awaiting a permission / question answer (front of its queue), or undefined. */
  pendingRequest: (runId: string) => unknown
  /** Hide the floating selection actions (their anchor scrolls away). */
  clearTranslateTrigger: () => void
}) {
  const {
    convEl,
    transcriptRef,
    currentRunId,
    tEntries,
    tHasStream,
    tLegacyText,
    tLoading,
    tLoadingMore,
    tHasOlder,
    tHasNewer,
    follow,
    jumpGuard,
    memRunId,
    memProjectId,
    pendingRequest,
    clearTranslateTrigger,
  } = deps
  const runsStore = useRunsStore()

  // Briefly after a jump, ignore scroll-driven auto-loading: the programmatic
  // scroll-to-top would otherwise instantly trigger a prepend and shove the landing
  // out of view.
  let historyAutoLoadBlockedUntil = 0

  // Load the window just older than what's on screen and prepend it, preserving
  // the viewport: older entries push everything down, so bump scrollTop by exactly
  // the height they added (measured across the next frame) and the content the
  // user was reading stays put. The bump applies to the scrollTop of THAT frame,
  // not the one read before the fetch: a position restored meanwhile (reopening
  // the session starts at the top, which kicks off this load) must not be undone.
  // Resolves once the bump has been applied.
  async function showEarlierHistory() {
    const tr = transcriptRef.value
    if (!tr || !tr.hasOlder.value || tr.loadingMore.value) return
    const beforeHeight = convEl.value?.scrollHeight ?? 0
    const before = tr.entries.value.length
    await tr.loadOlder()
    if (transcriptRef.value !== tr || tr.entries.value.length === before) return
    await nextTick()
    await new Promise<void>((resolve) => requestAnimationFrame(() => {
      const e = convEl.value
      if (e) e.scrollTop += e.scrollHeight - beforeHeight
      resolve()
    }))
  }

  // Append the next window of newer records below the loaded ones — the mirror of
  // `showEarlierHistory`, once the window sits mid-log (after a jump). New
  // content lands below the viewport, so no scroll compensation is required.
  async function showLaterHistory() {
    await transcriptRef.value?.loadNewer()
  }

  // Replace the loaded window with a fresh one starting at a byte offset (the start
  // of a prompt record, from the whole-session scan): one forward read instead of
  // paging back from the tail. `seq` is that prompt's index in the session.
  async function jumpToHistoryOffset(offset: number, seq = 0) {
    follow.onUserScrollUp() // navigating to a specific offset ends follow
    jumpGuard.allow()
    scrollMemory.noteTail() // the window opened there may not hold the end
    const tr = transcriptRef.value
    if (!tr) return
    await tr.jumpTo(offset, seq)
    // The programmatic scroll that follows sits at the very top → would trip the
    // scroll-up auto-loader; hold it off briefly.
    historyAutoLoadBlockedUntil = Date.now() + 500
  }

  // Scroll behaviour: the output follows (stays pinned to the bottom) only while
  // the user is in "follow mode" — enabled by opening a run at its latest output,
  // sending a message or clicking the jump-to-latest button, disabled the moment
  // the user scrolls up.  Switching to a different run resets follow to off.  A
  // run ending does NOT stop follow, so the last streamed output stays readable
  // without an extra click.
  // A run opened where the reader just left it starts with follow off.
  // See useFollowAfterSend (composable) + followScroll.ts (pure state machine).
  const SCROLL_PIN_THRESHOLD = 80 // px from the bottom counted as "at bottom"

  function isNearBottom(el: HTMLElement) {
    return el.scrollHeight - el.scrollTop - el.clientHeight <= SCROLL_PIN_THRESHOLD
  }

  function scrollOutputToBottom() {
    nextTick(() => {
      if (convEl.value) convEl.value.scrollTop = convEl.value.scrollHeight
    })
  }

  // The transcript scroller can be re-created while the same run stays on screen
  // (the pane re-rendered by a layout branch).
  // A new element starts at the top, so put it back where the reader was on the
  // old one. In memory only, for the run on screen: this is not a reading
  // position remembered across runs.
  let lastPosition: { runId: string; top: number; atBottom: boolean } | null = null
  function notePosition(el: HTMLElement | null) {
    const runId = currentRunId.value
    if (el && runId && el.scrollHeight > el.clientHeight) {
      lastPosition = { runId, top: el.scrollTop, atBottom: isNearBottom(el) }
    }
  }
  watch(
    convEl,
    (el, prev) => {
      const pos = lastPosition
      if (!el || el === prev || !pos || pos.runId !== currentRunId.value) return
      requestAnimationFrame(() => {
        // Already placed (opening a run scrolls to its end), or moved on.
        if (!el.isConnected || el.scrollTop > 0 || tLoading.value || currentRunId.value !== pos.runId) return
        el.scrollTop = pos.atBottom ? el.scrollHeight : pos.top
      })
    },
    { flush: 'post' },
  )

  // ── Jump between user prompts ───────────────────────────────────────────────
  // In a long run, scrolling back to "where did I ask for this?" is a long drag
  // past tool calls and assistant output. The user's own messages are the
  // landmarks worth landing on, so they get their own navigation.
  const turnScrollEl = convEl
  const turnEntries = tEntries
  const {
    turns: promptTurns,
    scrollToTurn,
    activeEntryIndex,
  } = useTurnNavigator(turnScrollEl, turnEntries)

  // The navigator must list EVERY prompt in the session, but the viewer only
  // holds a window (the tail of the log), so `promptTurns` — derived from
  // what's on screen — under-reports. `sessionTurns` is the whole-session list,
  // scanned from the log in Rust and parsed with the SAME parser (see
  // `loadSessionTurns`); empty until that resolves, when we fall back to the
  // loaded turns.
  type SessionTurn = { label: string; offset: number; ts?: number }
  const sessionTurns = shallowRef<SessionTurn[]>([])

  async function loadSessionTurns(runId: string) {
    try {
      const records = await runsStore.getRunUserRecords(runId)
      if (currentRunId.value !== runId) return
      // Feed the pruned user records through the SAME parser the main view uses,
      // one at a time, so compaction summaries / slash-command messages are
      // filtered identically — and tag each resulting prompt with the byte offset
      // of the record that produced it (for jump-to-offset). A real user prompt is
      // always the last entry pushed by its record, so identity-compare the tail.
      const state = createStreamState()
      const turns: SessionTurn[] = []
      let lastUser: StreamEntry | null = null
      for (const r of records) {
        try {
          applyStreamEvent(state, JSON.parse(r.json))
        } catch {
          continue
        }
        const last = state.entries[state.entries.length - 1]
        if (last && last.kind === 'user' && last !== lastUser) {
          lastUser = last
          turns.push({ label: turnLabel(last.text), offset: r.offset, ts: last.ts })
        }
      }
      sessionTurns.value = turns
    } catch {
      if (currentRunId.value === runId) sessionTurns.value = []
    }
  }

  // Rescan whenever the focused run changes (the persisted log; prompts sent
  // since come in with the transcript, see `navTurns`).
  watch(
    currentRunId,
    (id) => {
      sessionTurns.value = []
      if (id) void loadSessionTurns(id)
    },
    { immediate: true },
  )
  // A turn ended: its prompt is on disk now, so the scan can list it (and keep
  // listing it once the reader jumps to a window that doesn't hold it).
  watch(
    () => transcriptRef.value?.turnsEnded.value ?? 0,
    (n, prev) => {
      const id = currentRunId.value
      if (id && n > (prev ?? 0)) void loadSessionTurns(id)
    },
  )

  // Session-prompt index of the loaded window's first turn, as far as the scan
  // knows: the scanned prompts whose record starts before the window's top byte.
  // Exact however stale the scan is (prompts sent since it ran all sit below the
  // window's top). Null before the scan resolves or while the top is unknown.
  const scanTurnOffset = computed<number | null>(() => {
    const scan = sessionTurns.value
    const top = transcriptRef.value?.windowTop.value
    if (!scan.length || top == null) return null
    return promptsBefore(scan, top)
  })

  // The list that actually drives the navigator: the whole-session scan plus the
  // loaded prompts it doesn't have yet (sent since it ran — without them every
  // later row would point one prompt too far). Before the scan, the loaded turns.
  const loadedNavTurns = computed<{ label: string; offset?: number; ts?: number }[]>((prev) =>
    stableList(
      prev,
      promptTurns.value.map((t) => {
        const e = turnEntries.value[t.entryIndex]
        return { label: t.label, ts: e?.kind === 'user' ? e.ts : undefined }
      }),
      (a, b) => a.label === b.label && a.ts === b.ts && a.offset === b.offset,
    ),
  )
  const navTurns = computed<{ label: string; offset?: number; ts?: number }[]>(() =>
    mergeNavTurns<{ label: string; offset?: number; ts?: number }>(sessionTurns.value, loadedNavTurns.value, scanTurnOffset.value),
  )

  // Session-prompt index of the loaded window's first turn. Placed by byte offset
  // against the scan when possible. Otherwise: while more content remains BELOW
  // (a mid-file window, i.e. after a jump), that index is tracked explicitly in
  // `firstLoadedSeq`; else the window reaches the end, so the loaded turns are the
  // tail — a plain suffix of the full list.
  const loadedTurnOffset = computed(() => {
    if (scanTurnOffset.value !== null) return scanTurnOffset.value
    return tHasNewer.value
      ? (transcriptRef.value?.firstLoadedSeq.value ?? 0)
      : Math.max(0, navTurns.value.length - promptTurns.value.length)
  })

  // Where the reader was in each session, for coming back to it shortly after
  // (anchored on these same prompt landmarks; see `landRun`).
  const scrollMemory = useScrollMemory({
    runId: memRunId,
    projectId: memProjectId,
    scrollEl: turnScrollEl,
    turns: promptTurns,
    loadedTurnOffset,
    navTurns,
    activeEntryIndex,
    turnTs: (entryIndex) => {
      const e = turnEntries.value[entryIndex]
      return e?.kind === 'user' ? e.ts : undefined
    },
    reachesEnd: () => !tHasNewer.value,
    isNearBottom,
    isReady: () => !tLoading.value && (tEntries.value.length > 0 || !!tLegacyText.value),
    tail: () => {
      if (tHasNewer.value) return null
      return tHasStream.value ? tailMark(tEntries.value) : tLegacyText.value ? `legacy:${tLegacyText.value.length}` : null
    },
    isWaiting: () => !!(currentRunId.value && pendingRequest(currentRunId.value)),
    jumpTo: async (seq, offset) => {
      if (tHasStream.value) await jumpToHistoryOffset(offset, seq)
    },
    loadOlder: async () => {
      // An auto-load may already be in flight: let it land first.
      for (let i = 0; i < 100 && tLoadingMore.value; i++) await new Promise((r) => setTimeout(r, 30))
      if (!tHasOlder.value || tLoadingMore.value) return false
      const before = tEntries.value.length
      await showEarlierHistory()
      return tEntries.value.length > before
    },
  })

  // One landmark is nothing to navigate between, and the legacy (non-stream)
  // renderer has no turn markers to walk.
  const showTurnNav = computed(
    () =>
      navTurns.value.length > 1 &&
      !!turnScrollEl.value &&
      tHasStream.value,
  )

  // Which prompt (as an index into the full `navTurns`) the reader is parked on,
  // marked in the Messages panel. Resolved when the panel opens, after a jump and
  // once scrolling settles while the panel is open — never per scroll frame:
  // that would read every turn's layout on every scroll, which is exactly the
  // cost the output pane works to avoid.
  const activeTurnSeq = ref(-1)
  function loadedTurnIndexOf(entryIndex: number): number {
    return promptTurns.value.findIndex((t) => t.entryIndex === entryIndex)
  }
  // Full-list index of the turn currently at the top, or -1 when above the first
  // loaded one.
  function activeSessionSeq(): number {
    const li = loadedTurnIndexOf(activeEntryIndex())
    return li < 0 ? -1 : loadedTurnOffset.value + li
  }
  function refreshActiveTurn() {
    activeTurnSeq.value = activeSessionSeq()
  }

  function goToTurn(entryIndex: number, smooth = false) {
    scrollToTurn(entryIndex, smooth)
    const li = loadedTurnIndexOf(entryIndex)
    if (li >= 0) activeTurnSeq.value = loadedTurnOffset.value + li
  }

  // Jump to a prompt by its position in the WHOLE session. `smooth` glides to the
  // landing — used for an explicit pick from the list; prev/next step instantly so
  // rapid presses stay snappy.
  async function jumpToSessionTurn(seq: number, smooth = false) {
    if (seq < 0 || seq >= navTurns.value.length) return
    follow.onUserScrollUp() // navigating to a specific prompt ends follow
    jumpGuard.allow()

    // Already in the loaded window → just scroll, no reload.
    const localIfLoaded = seq - loadedTurnOffset.value
    if (localIfLoaded >= 0 && localIfLoaded < promptTurns.value.length) {
      goToTurn(promptTurns.value[localIfLoaded].entryIndex, smooth)
      return
    }

    // We know the prompt's byte offset → load a fresh window right there in one
    // read, then land on it (now the window's first turn).
    const offset = navTurns.value[seq]?.offset
    if (typeof offset === 'number') {
      await jumpToHistoryOffset(offset, seq)
      await nextTick()
      await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()))
      const turn = promptTurns.value[seq - loadedTurnOffset.value]
      if (turn) goToTurn(turn.entryIndex, smooth)
      return
    }

    // Fallback (offset not scanned yet): page backwards until the target is in,
    // then scroll.
    let guard = 0
    while (seq < loadedTurnOffset.value && tHasOlder.value && !tLoadingMore.value && guard < 500) {
      await showEarlierHistory()
      guard++
    }
    await nextTick()
    await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()))
    const turn = promptTurns.value[seq - loadedTurnOffset.value]
    if (turn) goToTurn(turn.entryIndex, smooth)
  }

  // -1 means the reader is above the first loaded turn — prev steps to the one
  // just before the loaded window, next to its first.
  function prevTurnTarget(cur: number): number {
    return prevPromptTarget(cur, loadedTurnOffset.value)
  }
  function nextTurnTarget(cur: number): number {
    return nextPromptTarget(cur, loadedTurnOffset.value)
  }

  function prevTurn() {
    const target = prevTurnTarget(activeSessionSeq())
    if (target >= 0) void jumpToSessionTurn(target)
  }

  function nextTurn() {
    const target = nextTurnTarget(activeSessionSeq())
    if (target < navTurns.value.length) void jumpToSessionTurn(target)
  }

  // ⌘/Ctrl+⌥+↑/↓. The bare arrows — and their plain ⌘ or ⌥ variants — all move the
  // caret inside the composer's textarea, so the shortcut takes the one
  // combination both macOS and the text field leave free.
  function onTurnNavKey(e: KeyboardEvent) {
    const dir = turnNavDirection(e)
    if (!dir || !showTurnNav.value) return
    e.preventDefault()
    if (dir === 'prev') prevTurn()
    else nextTurn()
  }

  // Auto-load the history window as the reader approaches either edge: older
  // records when near the top, newer ones when near the bottom. Held off briefly
  // right after a jump (the programmatic scroll would otherwise instantly prepend).
  const HISTORY_SCROLL_MARGIN = 400
  // Where the reader is. One layout read per frame: a trackpad fires several
  // scroll events per frame, and each read of `scrollHeight` forces a layout.
  let positionCheckFrame = 0
  function schedulePositionCheck() {
    if (positionCheckFrame) return
    positionCheckFrame = requestAnimationFrame(() => {
      positionCheckFrame = 0
      notePosition(convEl.value)
      scrollMemory.schedule()
    })
  }

  // Jump-to-latest. A window loaded mid-log (after a jump) doesn't reach the end,
  // so the newest part is read first (and the stream followed again if live).
  async function scrollToLatest() {
    const tr = transcriptRef.value
    jumpGuard.allow()
    if (tr && tr.hasNewer.value) {
      const runId = tr.runId
      await tr.openLatest({ why: 'latest' })
      if (currentRunId.value !== runId) return
      scrollOutputToBottom()
      follow.onLatestClick()
      return
    }
    // The end is already loaded: glide down to it.
    follow.onLatestClick(true)
  }

  function onConvScroll() {
    // A jump to the top on its own (being put back): not the reader's position,
    // and must not pull in older pages.
    if (jumpGuard.onScroll()) return
    // The floating translate button is anchored to a viewport rect that scrolling
    // invalidates — hide it (the popover, once open, dismisses on its own).
    clearTranslateTrigger()
    schedulePositionCheck()
    const el = convEl.value
    if (!el || tLoadingMore.value || Date.now() < historyAutoLoadBlockedUntil) return
    if (el.scrollTop < HISTORY_SCROLL_MARGIN && tHasOlder.value) {
      void showEarlierHistory()
    } else if (el.scrollHeight - el.scrollTop - el.clientHeight < HISTORY_SCROLL_MARGIN && tHasNewer.value) {
      void showLaterHistory()
    }
  }

  /** Show a run just opened at its latest output and follow it, or where the
   * reader just left it (see `lib/sessionLanding.ts`). */
  async function landRun(id: string, tr: object) {
    jumpGuard.allow()
    if (scrollMemory.canRestore(id)) {
      follow.onUserScrollUp()
      const back = await scrollMemory.restore(id)
      if (back || transcriptRef.value !== tr) return
      // Looking for the spot may have left a window opened mid-log.
      if (tHasNewer.value) await scrollToLatest()
    }
    if (transcriptRef.value !== tr) return
    scrollOutputToBottom()
    follow.onOpen()
  }

  onUnmounted(() => {
    if (positionCheckFrame) {
      cancelAnimationFrame(positionCheckFrame)
      positionCheckFrame = 0
    }
  })

  return {
    showEarlierHistory,
    showLaterHistory,
    jumpToHistoryOffset,
    scrollOutputToBottom,
    turnScrollEl,
    navTurns,
    scrollMemory,
    showTurnNav,
    activeTurnSeq,
    refreshActiveTurn,
    jumpToSessionTurn,
    prevTurnTarget,
    nextTurnTarget,
    prevTurn,
    nextTurn,
    onTurnNavKey,
    scrollToLatest,
    onConvScroll,
    landRun,
  }
}
