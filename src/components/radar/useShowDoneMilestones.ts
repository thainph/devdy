import { ref, watch, type Ref } from 'vue'

const KEY = 'devdy:radarShowDoneMilestones'

/** Whether finished milestones are listed: off by default, remembered on this device. */
export function useShowDoneMilestones(): Ref<boolean> {
  const showDone = ref(false)
  try { showDone.value = localStorage.getItem(KEY) === '1' } catch { /* keep the default */ }
  watch(showDone, (v) => {
    try { localStorage.setItem(KEY, v ? '1' : '0') } catch { /* best-effort */ }
  })
  return showDone
}
