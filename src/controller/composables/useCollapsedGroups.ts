import { ref } from 'vue'

/**
 * Which groups of a grouped list are collapsed, kept on this device under `key`
 * (localStorage, `{ [groupKey]: collapsed }`). Only the groups the user toggled
 * are stored, so a group's default (the PR Bots group starts collapsed) holds
 * until then. Storage can be missing or throw (private mode, blocked site
 * data): the choice then lasts for this visit only.
 */
export function useCollapsedGroups(key: string) {
  let initial: Record<string, boolean> = {}
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(key) ?? '{}')
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      initial = Object.fromEntries(
        Object.entries(parsed).filter((e): e is [string, boolean] => typeof e[1] === 'boolean'),
      )
    }
  } catch {
    // Storage unavailable or unreadable: every group starts at its default.
  }
  const state = ref<Record<string, boolean>>(initial)

  function isCollapsed(group: string, byDefault = false): boolean {
    return state.value[group] ?? byDefault
  }

  function toggle(group: string, byDefault = false): void {
    state.value = { ...state.value, [group]: !isCollapsed(group, byDefault) }
    try {
      localStorage.setItem(key, JSON.stringify(state.value))
    } catch {
      // Storage unavailable: kept for this visit only.
    }
  }

  return { isCollapsed, toggle }
}
