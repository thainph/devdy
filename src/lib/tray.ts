// macOS menu-bar (system tray) dropdown.
//
// The tray icon is created in Rust (see src-tauri/src/commands/tray.rs); its menu
// is described here and pushed down via `set_tray_menu`, mirroring how the app
// menu bar works (appMenu.ts). That keeps labels on the app language and lets each
// session show its own run title. Layout, top to bottom (a section or row with
// nothing to show is left out):
//
//   ⚠ Waiting for you (N)   sessions blocked on a permission / question — a click
//                           opens the run and brings up its prompt
//   ● Running (N)           the other live sessions; a conductor with running
//                           workers is a submenu ("No running sessions" when idle)
//   ──
//   next calendar event today, Todos (always; "Todos: N overdue · N today" when
//   any), PR review (N), Mentions (N)
//   ──
//   New session ▸ (recent projects), New Todo…, New Note…, Quick search…
//   ──
//   Open Devdy, Other windows ▸ (pop-outs), Background processes (N)
//   ──
//   Pause notifications ▸ / Resume notifications, Settings…, Quit (added by Rust)
//
// Two parts with different owners, sent separately and cached by Rust: the menu
// body (`items`), which only the main window builds — it alone sees every live run
// and keeps the boards loaded — and the open-window list (`windows`), which ANY
// window resends as windows come and go. Rust puts the list where the body has its
// "Other windows" placeholder, and in the app menu's Window submenu. So a pop-out's
// refresh never touches the body.
//
// Re-sent whenever the window set changes: on startup, when a pop-out opens or
// closes, and when a run is renamed (which updates the pop-out's OS title). The
// main window also re-sends whenever the body's contents change (App.vue watches
// `buildTrayItems`, which reads reactive state).
import { menuText } from '@/lib/menuText'
import { ref } from 'vue'
import {
  getAllWebviewWindows,
  getCurrentWebviewWindow,
  type WebviewWindow,
} from '@tauri-apps/api/webviewWindow'
import { invoke } from '@/lib/tauri'
import { i18n } from '@/i18n'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { useRunsStore } from '@/stores/runs'
import { useProjectsStore } from '@/stores/projects'
import { useBackgroundProcessesStore } from '@/stores/backgroundProcesses'
import { TRAY_PROCS_ID, trayCount } from '@/lib/backgroundProcesses'
import { useFocusStore } from '@/stores/focus'
import { TRAY_FOCUS_ID, trayBadge, trayTodoCounts } from '@/lib/focusTray'
import { useGoogleCalendarStore } from '@/stores/googleCalendar'
import { usePrInboxStore } from '@/stores/prInbox'
import { useGithubMentionsStore } from '@/stores/githubMentions'
import { useAppSettingsStore } from '@/stores/appSettings'
import {
  activePause,
  clockTime,
  hoursMinutes,
  nextEventToday,
  pauseUntil,
  recentProjects,
  MORNING_HOUR,
} from '@/lib/trayModel'

type TrayItem =
  | { kind: 'item'; id: string; label: string }
  | { kind: 'header'; label: string }
  | { kind: 'submenu'; label: string; items: TrayItem[] }
  // Where Rust puts the "Other windows" submenu (the cached pop-outs; nothing when none).
  | { kind: 'otherWindows'; label: string }
  | { kind: 'separator' }

/**
 * Keep the menu-bar switcher in sync as a pop-out comes and goes: call this right
 * after `new WebviewWindow(...)` so the window appears in the switcher once it's
 * created and drops out when it's closed. Any window the user can switch to should
 * be tracked (session, file viewer, delivery radar, item editor, …).
 */
export function trackWindowForTray(win: WebviewWindow): void {
  win.once('tauri://created', () => {
    void refreshTray()
  })
  win.once('tauri://destroyed', () => {
    void refreshTray()
  })
}

// Menu ids share a `tray:` namespace so the Rust app-menu handler ignores them
// (both handlers see every click — see tray.rs). `tray:win:<label>` focuses a
// window; `tray:run:<runId>` opens a session; `tray:procs` opens the Processes
// screen; `tray:focus` the Todos; Quit is appended by Rust.
const winId = (label: string) => `tray:win:${label}`
const runId = (id: string) => `tray:run:${id}`
// `tray:menu:<id>` runs app-menu action `<id>` in the main window; `tray:show:<id>`
// raises the main window first (Settings…, see tray.rs).
const menuActionId = (id: string) => `tray:menu:${id}`
const showActionId = (id: string) => `tray:show:${id}`
// `tray:act:<action>` comes back to the main window as `TRAY_ACTION` (see
// `parseTrayAction`).
const trayActionId = (action: string) => `tray:act:${action}`

/** Emitted by Rust to the main window when a session row is clicked. */
export const TRAY_OPEN_RUN = 'tray://open-run'
export interface TrayOpenRun {
  runId: string
}

/** Emitted by Rust to the main window for a `tray:act:` row; the payload is the action. */
export const TRAY_ACTION = 'tray://action'
export type TrayAction =
  | { kind: 'new-session'; projectId: string }
  | { kind: 'event'; eventId: string }
  | { kind: 'pause'; mode: 'hour' | 'morning' | 'off' }
  | { kind: 'palette' }

/**
 * Decode a `TRAY_ACTION` payload (`new-session:<projectId>`, `event:<id>`,
 * `pause:<mode>`, `palette:open`).
 */
export function parseTrayAction(raw: string): TrayAction | null {
  const i = raw.indexOf(':')
  if (i < 0) return null
  const kind = raw.slice(0, i)
  const arg = raw.slice(i + 1)
  if (!arg) return null
  if (kind === 'new-session') return { kind, projectId: arg }
  if (kind === 'event') return { kind, eventId: arg }
  if (kind === 'pause' && (arg === 'hour' || arg === 'morning' || arg === 'off')) return { kind, mode: arg }
  if (kind === 'palette' && arg === 'open') return { kind }
  return null
}

/**
 * Minute clock of the tray body ("in 25m", the pause deadline, today's todos).
 * The main window ticks it (App.vue) so time-relative rows stay true.
 */
export const trayClock = ref(Date.now())

/**
 * Pause banner notifications (`hour` / `morning`) or resume them (`off`), and
 * keep the main window's settings copy in step so the tray row flips at once.
 */
export async function setNotificationPause(mode: 'hour' | 'morning' | 'off'): Promise<void> {
  const until = mode === 'off' ? 0 : pauseUntil(mode, Date.now())
  await invoke('set_notifications_paused_until', { untilMs: until })
  const settings = useAppSettingsStore().settings
  if (settings) settings.notifications_paused_until = until ? String(until) : ''
  trayClock.value = Date.now()
}

function t(key: string, named?: Record<string, unknown>): string {
  return named ? i18n.global.t(key, named) : i18n.global.t(key)
}

// Windows that are never useful "switch to" targets: the transient permission
// modal (it pops in and auto-dismisses, so listing
// it would just make a row flicker). Everything else is listed.
const HIDDEN_WINDOW_LABELS = new Set(['permission-prompt'])

// The label shown for a window in the switcher. Some window kinds carry a
// genuinely meaningful OS title — a session (the run name), a file viewer (the
// file's basename), a todo/note editor ("Task: …" / "Note: …"), and the create
// and list windows ("New Task" / "Todos" …, following their active tab) — so
// those use the live title, falling back to a generic name. Every other kind gets a fixed, localized
// name keyed off its label prefix. Creation-time placeholders ("Devdy",
// "Task — Devdy") never count as meaningful: they only show until the window sets
// its real title.
function labelFor(windowLabel: string, osTitle: string): string {
  return clip(rawLabelFor(windowLabel, osTitle))
}

function rawLabelFor(windowLabel: string, osTitle: string): string {
  const title = osTitle.trim()
  const meaningful = title && title !== 'Devdy' && !title.endsWith('— Devdy') ? title : ''

  if (windowLabel === 'main') return t('tray.mainWindow')
  if (windowLabel.startsWith('session-')) return meaningful || t('tray.untitledSession')
  if (windowLabel.startsWith('fileviewer-')) return meaningful || t('tray.fileWindow')
  if (windowLabel === 'delivery-radar') return t('tray.radarWindow')
  if (windowLabel === 'item-list-todo') return meaningful || t('tray.todoListWindow')
  if (windowLabel === 'item-list-note') return meaningful || t('tray.noteListWindow')
  if (windowLabel === 'secret-notes') return t('secretNotes.window.title')
  if (windowLabel === 'slack-threads') return meaningful || t('slackThread.window.title')
  if (windowLabel === 'pr-inbox') return meaningful || t('prInbox.window.title')
  if (windowLabel === 'github-mentions') return meaningful || t('githubMentions.title')
  if (windowLabel === 'calendar') return meaningful || t('calendar.window.title')
  if (windowLabel === 'focus') return meaningful || t('focus.window.title')
  // Unknown / future window kind: best effort — its title, else the raw label.
  return meaningful || windowLabel
}

// Native menu rows don't wrap; keep long run titles from blowing the menu wide.
const MAX_LABEL = 60
function clip(text: string): string {
  return text.length > MAX_LABEL ? `${text.slice(0, MAX_LABEL - 1)}…` : text
}

interface ActiveRun {
  runId: string
  projectId: string
  pending: number
  /** Tool of the head pending request ("" when none). */
  tool: string
}

// Same naming everywhere: issue/PR runs by number, sessions by title,
// else the project name — read from the session-wide `runMeta` cache so runs of
// background projects are named too. The project is appended for context.
function runLabel(r: ActiveRun): string {
  const { name, project } = runDisplayName(r.runId, r.projectId)
  return clip(project && name !== project ? `${name} — ${project}` : name)
}

/**
 * A run's human-readable name and its project's name (empty if unknown). Shared by
 * the tray and the permission windows so both identify a run the same way.
 */
export function runDisplayName(runId: string, projectId: string): { name: string; project: string } {
  const runs = useRunsStore()
  const project = useProjectsStore().projects.find((p) => p.id === projectId)?.name ?? ''
  const meta = runs.runMeta.get(runId)
  let name = ''
  if (meta?.title?.trim()) {
    name = meta.title.trim()
  } else if (meta && meta.run_type !== 'session' && meta.ref_number != null) {
    name = `${meta.run_type === 'analyze_issue' ? 'Issue' : 'PR'} #${meta.ref_number}`
  } else {
    name = project || t('tray.untitledSession')
  }
  return { name, project }
}

/**
 * The menu body, built from the main window's stores (only it sees every live
 * run). Reads reactive state, so App.vue also uses it as a watch source to
 * resend the menu whenever its contents change.
 */
export function buildTrayItems(): TrayItem[] {
  const sections = [
    buildSessionSection(),
    buildAgendaSection(),
    buildActionSection(),
    buildWindowSection(),
    buildFooterSection(),
  ].filter((section) => section.length > 0)
  return sections.flatMap((section, i) => (i ? [{ kind: 'separator' } as TrayItem, ...section] : section))
}

/** Every live session (streaming or awaiting the user), in the store's order. */
function activeRuns(): ActiveRun[] {
  const active: ActiveRun[] = []
  useLiveRunsStore().sessions.forEach((s) => {
    const pending = s.permissionQueue.length
    if (s.status === 'running' || pending > 0) {
      active.push({ runId: s.runId, projectId: s.projectId, pending, tool: s.permissionQueue[0]?.tool_name ?? '' })
    }
  })
  return active
}

/** Sessions with a pending permission / question — the `⚠N` of the badge. */
function waitingCount(): number {
  return activeRuns().filter((r) => r.pending > 0).length
}

// "⚠ Waiting for you" (every blocked run, workers included, flat — each needs an
// answer) above "● Running" (the rest, workers folded under their conductor).
function buildSessionSection(): TrayItem[] {
  const runs = useRunsStore()
  const active = activeRuns()
  const waiting = active.filter((r) => r.pending > 0)
  const running = active.filter((r) => r.pending === 0)
  if (!active.length) return [{ kind: 'header', label: t('tray.noRunningSessions') }]

  const items: TrayItem[] = []
  if (waiting.length) {
    items.push({ kind: 'header', label: `⚠ ${t('tray.waiting', { count: waiting.length })}` })
    for (const r of waiting) {
      const label = r.tool ? `${runLabel(r)}  · ${r.tool}` : runLabel(r)
      items.push({ kind: 'item', id: runId(r.runId), label: clip(label) })
    }
  }
  if (!running.length) return items

  items.push({ kind: 'header', label: `● ${t('tray.running', { count: running.length })}` })
  // Running workers are folded into a submenu under the conductor that spawned
  // them — even one that is itself waiting or has finished its own turn.
  const workersByConductor = new Map<string, ActiveRun[]>()
  for (const r of running) {
    const parent = runs.runMeta.get(r.runId)?.conductor_run_id
    if (!parent) continue
    const list = workersByConductor.get(parent) ?? []
    list.push(r)
    workersByConductor.set(parent, list)
  }
  const conductorRow = (conductorId: string, workers: ActiveRun[]): TrayItem => {
    const conductor = active.find((r) => r.runId === conductorId) ?? {
      runId: conductorId,
      projectId: runs.runMeta.get(conductorId)?.project_id ?? workers[0].projectId,
      pending: 0,
      tool: '',
    }
    return {
      kind: 'submenu',
      label: `▸ ${runLabel(conductor)} (${workers.length})`,
      items: [
        { kind: 'item', id: runId(conductor.runId), label: runLabel(conductor) },
        { kind: 'separator' },
        ...workers.map((w): TrayItem => ({ kind: 'item', id: runId(w.runId), label: runLabel(w) })),
      ],
    }
  }
  const grouped = new Set<string>()
  for (const r of running) {
    if (grouped.has(r.runId)) continue
    const parent = runs.runMeta.get(r.runId)?.conductor_run_id
    if (parent && workersByConductor.has(parent)) continue
    const workers = workersByConductor.get(r.runId)
    if (workers) {
      items.push(conductorRow(r.runId, workers))
      grouped.add(r.runId)
    } else {
      items.push({ kind: 'item', id: runId(r.runId), label: runLabel(r) })
    }
  }
  // Workers whose conductor isn't running itself (waiting, or between turns).
  for (const [conductorId, workers] of workersByConductor) {
    if (!grouped.has(conductorId)) items.push(conductorRow(conductorId, workers))
  }
  return items
}

// Today at a glance: the next calendar event, the Todos, PRs to review and
// mentions to answer. Each row only when there is something to show; the counts
// are the ones the stores already poll for the sidebar.
function buildAgendaSection(): TrayItem[] {
  const now = trayClock.value
  const items: TrayItem[] = []

  // The reminder window CalendarReminder keeps loaded (to the end of today); empty
  // when no Google account is connected or reminders are off.
  const next = nextEventToday(useGoogleCalendarStore().reminderEvents, now)
  if (next) {
    const { h, m } = hoursMinutes(next.minutes)
    const rel = h ? (m ? t('tray.inHoursMinutes', { h, m }) : t('tray.inHours', { h })) : t('tray.inMinutes', { m })
    const title = next.event.title || t('tray.untitledEvent')
    items.push({
      kind: 'item',
      id: trayActionId(`event:${next.event.id}`),
      label: clip(t('tray.nextEvent', { time: clockTime(next.start), title, rel })),
    })
  }

  const focus = useFocusStore()
  const todos = trayTodoCounts(focus.items, Math.max(focus.now, now))
  const parts = [
    todos.overdue ? t('tray.todosOverdue', { count: todos.overdue }) : '',
    todos.today ? t('tray.todosToday', { count: todos.today }) : '',
  ].filter(Boolean)
  // Always shown: the tray's only way to the Focus board.
  items.push({
    kind: 'item',
    id: TRAY_FOCUS_ID,
    label: parts.length ? t('tray.todosCounts', { parts: parts.join(' · ') }) : t('tray.todos'),
  })

  const prs = usePrInboxStore().pendingCount
  if (prs > 0) items.push({ kind: 'item', id: menuActionId('go./pr-inbox'), label: t('tray.prReview', { count: prs }) })
  const mentions = useGithubMentionsStore().pendingCount
  if (mentions > 0) {
    items.push({ kind: 'item', id: menuActionId('go./github-mentions'), label: t('tray.mentions', { count: mentions }) })
  }
  return items
}

// Start something: a session in a recent project, a todo / note, or a search
// (`palette:open` always opens the palette — ⌘K's `palette.open` toggles it).
function buildActionSection(): TrayItem[] {
  const items: TrayItem[] = []
  const projects = recentProjects(useProjectsStore().projects)
  if (projects.length) {
    items.push({
      kind: 'submenu',
      label: t('tray.newSession'),
      items: projects.map((p): TrayItem => ({ kind: 'item', id: trayActionId(`new-session:${p.id}`), label: clip(p.name) })),
    })
  }
  // Quick capture without bringing up the main window first.
  items.push(
    { kind: 'item', id: menuActionId('file.newTodo'), label: t('menu.newTodo') },
    { kind: 'item', id: menuActionId('file.newNote'), label: t('menu.newNote') },
    { kind: 'item', id: trayActionId('palette:open'), label: t('tray.quickSearch') },
  )
  return items
}

// "Background processes (N)": sessions plus processes left behind, so stray dev
// servers stay reachable from the menu bar; a click comes back as
// `tray:open-processes`.
function buildWindowSection(): TrayItem[] {
  const items: TrayItem[] = [
    { kind: 'item', id: winId('main'), label: t('tray.openDevdy') },
    { kind: 'otherWindows', label: t('tray.otherWindows') },
  ]
  const n = trayCount(useBackgroundProcessesStore().counts)
  if (n > 0) items.push({ kind: 'item', id: TRAY_PROCS_ID, label: t('tray.backgroundProcesses', { count: n }) })
  return items
}

// Pause banner notifications (permission prompts still show), then Settings…;
// Rust appends Quit.
function buildFooterSection(): TrayItem[] {
  const now = trayClock.value
  const paused = activePause(useAppSettingsStore().settings?.notifications_paused_until, now)
  const pause: TrayItem = paused
    ? { kind: 'item', id: trayActionId('pause:off'), label: t('tray.resumeNotifications', { time: clockTime(new Date(paused)) }) }
    : {
        kind: 'submenu',
        label: t('tray.pauseNotifications'),
        items: [
          { kind: 'item', id: trayActionId('pause:hour'), label: t('tray.pauseHour') },
          {
            kind: 'item',
            id: trayActionId('pause:morning'),
            label: t('tray.pauseMorning', { time: clockTime(new Date(2000, 0, 1, MORNING_HOUR)) }),
          },
        ],
      }
  return [pause, { kind: 'item', id: showActionId('go./settings'), label: t('tray.settings') }]
}

// Serialize refreshes: several triggers (open + title-set + destroyed) can fire in
// a burst, and set_tray_menu should apply them in order without overlapping.
let refreshing = false
let queued = false

/** Rebuild the tray menu (window list, plus the body in the main window) and push it to Rust. */
export async function refreshTray(): Promise<void> {
  if (refreshing) {
    queued = true
    return
  }
  refreshing = true
  try {
    const wins = await getAllWebviewWindows()
    const windows: TrayItem[] = []

    // Main window pinned first (the app menu's Window submenu lists it; the
    // tray's "Other windows" leaves it out); every other Devdy window follows
    // (except the hidden ones above), sorted by label so the order stays stable
    // across refreshes rather than following getAllWebviewWindows' arbitrary order.
    if (wins.some((w) => w.label === 'main')) {
      windows.push({ kind: 'item', id: winId('main'), label: t('tray.mainWindow') })
    }

    const others = wins
      .filter((w) => w.label !== 'main' && !HIDDEN_WINDOW_LABELS.has(w.label))
      .sort((a, b) => a.label.localeCompare(b.label))
    const titles = await Promise.all(others.map((w) => w.title().catch(() => '')))
    for (let i = 0; i < others.length; i++) {
      windows.push({ kind: 'item', id: winId(others[i].label), label: menuText(labelFor(others[i].label, titles[i])) })
    }

    // The badge and the body need every live run, so they must come from the
    // main window's stores — each pop-out only tracks its own run. Other windows
    // omit `title` / `items` entirely so they can't clobber what the main window
    // set (see tray.rs).
    const spec: {
      windows: TrayItem[]
      items?: TrayItem[]
      quitLabel: string
      title?: string
    } = { windows, quitLabel: t('tray.quit') }
    let isMain = false
    try {
      isMain = getCurrentWebviewWindow().label === 'main'
    } catch {
      /* outside the Tauri shell */
    }
    if (isMain) {
      spec.title = trayBadge(useLiveRunsStore().runningIds.length, waitingCount())
      spec.items = buildTrayItems()
    }

    await invoke('set_tray_menu', { spec })
  } catch {
    // Outside the Tauri shell (browser dev) there is no tray.
  } finally {
    refreshing = false
    if (queued) {
      queued = false
      void refreshTray()
    }
  }
}
