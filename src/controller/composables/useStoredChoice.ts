import { ref, watch, type Ref } from 'vue'
import { parseChoice } from '@/lib/storedChoice'

/**
 * A choice kept on this device under `key` (localStorage). Storage can be
 * missing or throw (private mode, blocked site data): the choice then lasts
 * for this visit only.
 */
export function useStoredChoice<T extends string>(key: string, choices: readonly T[], fallback: T): Ref<T> {
  let raw: string | null = null
  try {
    raw = localStorage.getItem(key)
  } catch {
    // Storage unavailable: start from the default.
  }
  const choice = ref(parseChoice(raw, choices, fallback)) as Ref<T>
  watch(choice, (value) => {
    try {
      localStorage.setItem(key, value)
    } catch {
      // Storage unavailable: kept for this visit only.
    }
  })
  return choice
}
