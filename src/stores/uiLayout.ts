import { defineStore } from 'pinia'
import { ref } from 'vue'
import { parseHiddenPanes, type ListPaneKey } from '@/lib/listPane'

/**
 * App-wide layout visibility state shared between App.vue and RunView.
 *
 * `focusMode` (⌘.) collapses any screen down to its content: the sidebar,
 * the tab strip and the screen's list pane are hidden (on a run, also its
 * issue/PR Content). It is intentionally a transient, in-memory flag — it
 * resets on reload rather than persisting.
 *
 * `sidebarHidden` is the separate, deliberate "give me the full width on every
 * screen" toggle. Unlike focus mode it applies to ALL routes and IS
 * persisted, because someone who works with the nav hidden expects it to stay
 * hidden across restarts rather than to reappear on every launch.
 */
const SIDEBAR_STORAGE_KEY = 'devdy.sidebarHidden'
/**
 * The list panes (left column of a list-detail screen) the user hid, one flag
 * per screen (lib/listPane), persisted like `sidebarHidden`.
 */
const LIST_HIDDEN_KEY = 'devdy.listPanesHidden'

function loadHiddenPanes(): ListPaneKey[] {
  try {
    return parseHiddenPanes(localStorage.getItem(LIST_HIDDEN_KEY))
  } catch {
    return []
  }
}

/**
 * Row density shared by the session lists — the History list (RunView's left
 * rail) and the worker panel. Persisted like `sidebarHidden`, since it is a
 * lasting reading preference.
 *  - comfortable: the full multi-line row (badges + timestamp line)
 *  - compact:     two lines — title row + "account · model"
 *  - dense:       one line; the rest lives in the row tooltip
 */
export type ListDensity = 'comfortable' | 'compact' | 'dense'
const LIST_DENSITY_KEY = 'devdy.listDensity'
// Pre-rename key (History-only density); read once so the choice carries over.
const LEGACY_HISTORY_DENSITY_KEY = 'devdy.historyDensity'
const LIST_DENSITIES: readonly ListDensity[] = ['comfortable', 'compact', 'dense']

function loadListDensity(): ListDensity {
  try {
    let v = localStorage.getItem(LIST_DENSITY_KEY)
    if (v == null) {
      v = localStorage.getItem(LEGACY_HISTORY_DENSITY_KEY)
      if (v != null) {
        localStorage.setItem(LIST_DENSITY_KEY, v)
        localStorage.removeItem(LEGACY_HISTORY_DENSITY_KEY)
      }
    }
    if (v && (LIST_DENSITIES as readonly string[]).includes(v)) return v as ListDensity
  } catch {
    /* storage unavailable — fall through to the default */
  }
  return 'compact'
}

/**
 * The run view's right-hand side panel (Worker, Messages, Changed files, Bash
 * commands…) that is open, global across sessions and persisted. `undefined`
 * means the user never picked one: the run view then opens Worker for a
 * session that has workers. An explicit close is stored as `'none'`.
 */
const SIDE_PANEL_KEY = 'devdy.sidePanel'
const SIDE_PANEL_WIDTHS_KEY = 'devdy.sidePanelWidths'

function loadSidePanelWidths(): Record<string, number> {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(SIDE_PANEL_WIDTHS_KEY) ?? '{}')
    if (!value || typeof value !== 'object' || Array.isArray(value)) return {}
    return Object.fromEntries(Object.entries(value).filter(([, width]) => typeof width === 'number' && Number.isFinite(width) && width >= 280))
  } catch { return {} }
}
// The worker timeline these panels replaced; its flags are cleared once.
const LEGACY_TIMELINE_KEYS = ['devdy.workerTimelineOpen', 'devdy.workerTimelineHeight']

function loadSidePanel(): string | undefined {
  try {
    for (const k of LEGACY_TIMELINE_KEYS) localStorage.removeItem(k)
    return localStorage.getItem(SIDE_PANEL_KEY) ?? undefined
  } catch {
    return undefined
  }
}

function loadSidebarHidden(): boolean {
  try {
    return localStorage.getItem(SIDEBAR_STORAGE_KEY) === '1'
  } catch {
    return false
  }
}

export const useUILayoutStore = defineStore('uiLayout', () => {
  const focusMode = ref(false)
  const sidebarHidden = ref(loadSidebarHidden())

  function toggleFocus() {
    focusMode.value = !focusMode.value
  }

  const hiddenPanes = ref<ListPaneKey[]>(loadHiddenPanes())

  function isListHidden(key: ListPaneKey): boolean {
    return hiddenPanes.value.includes(key)
  }

  function setListHidden(key: ListPaneKey, hidden: boolean) {
    const next = hiddenPanes.value.filter((k) => k !== key)
    if (hidden) next.push(key)
    hiddenPanes.value = next
    try {
      localStorage.setItem(LIST_HIDDEN_KEY, JSON.stringify(next))
    } catch {
      /* storage unavailable — the in-memory flag still works for this session */
    }
  }

  function setSidebarHidden(hidden: boolean) {
    sidebarHidden.value = hidden
    try {
      if (hidden) localStorage.setItem(SIDEBAR_STORAGE_KEY, '1')
      else localStorage.removeItem(SIDEBAR_STORAGE_KEY)
    } catch {
      /* storage unavailable — the in-memory flag still works for this session */
    }
  }

  function toggleSidebar() {
    setSidebarHidden(!sidebarHidden.value)
  }

  const listDensity = ref<ListDensity>(loadListDensity())

  function setListDensity(density: ListDensity) {
    listDensity.value = density
    try {
      localStorage.setItem(LIST_DENSITY_KEY, density)
    } catch {
      /* storage unavailable — the in-memory value still works for this session */
    }
  }

  const sidePanel = ref<string | undefined>(loadSidePanel())
  const sidePanelWidths = ref<Record<string, number>>(loadSidePanelWidths())
  function setSidePanelWidth(id: string, width: number) {
    sidePanelWidths.value = { ...sidePanelWidths.value, [id]: width }
    try { localStorage.setItem(SIDE_PANEL_WIDTHS_KEY, JSON.stringify(sidePanelWidths.value)) } catch { /* storage unavailable */ }
  }

  /** `null` closes the panel (remembered as an explicit close). */
  function setSidePanel(id: string | null) {
    sidePanel.value = id ?? 'none'
    try {
      localStorage.setItem(SIDE_PANEL_KEY, sidePanel.value)
    } catch {
      /* storage unavailable — the in-memory value still works for this session */
    }
  }

  return {
    focusMode,
    toggleFocus,
    hiddenPanes,
    isListHidden,
    setListHidden,
    sidebarHidden,
    setSidebarHidden,
    toggleSidebar,
    listDensity,
    setListDensity,
    sidePanel,
    setSidePanel,
    sidePanelWidths,
    setSidePanelWidth,
  }
})
