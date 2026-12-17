// Whether a view is really in front of the user: active (not parked by
// <KeepAlive>) in a page that is visible. Free of Vue / Tauri, so it can be
// unit-tested with `node --test`; composables/useOnScreen binds it to a view.
import { documentVisibility, type VisibilitySource } from './visibleInterval.ts'

export function screenPresence(
  onChange: (onScreen: boolean) => void,
  source: VisibilitySource | null = documentVisibility(),
) {
  // A view outside <KeepAlive> is never told it became active: start so.
  let active = true
  const read = () => active && !source?.isHidden()
  let last = read()
  const update = () => {
    const next = read()
    if (next === last) return
    last = next
    onChange(next)
  }
  const unsubscribe = source?.onChange(update)
  return {
    onScreen: read,
    setActive(value: boolean) {
      active = value
      update()
    },
    stop: () => unsubscribe?.(),
  }
}
