// True while the calling view is in front of the user: not parked by
// <KeepAlive>, in a visible page. For "seen" marks and for scrolling, which do
// nothing useful (or lie) while the view is hidden. No Tauri, no Pinia: shared
// with the Remote Control web client.
import { onActivated, onBeforeUnmount, onDeactivated, readonly, ref, type Ref } from 'vue'
import { screenPresence } from '@/lib/screenPresence'

export function useOnScreen(): Readonly<Ref<boolean>> {
  const onScreen = ref(false)
  const presence = screenPresence((value) => { onScreen.value = value })
  onScreen.value = presence.onScreen()
  onActivated(() => presence.setActive(true))
  onDeactivated(() => presence.setActive(false))
  onBeforeUnmount(presence.stop)
  return readonly(onScreen)
}
