/**
 * ProcessesSource implementation for the web desktop layout (T6).
 * Backed by the controller session's onFrame('process_list', …) and
 * list/kill/cleanup commands. Auto-refresh is started by the pane.
 */
import { computed, onBeforeUnmount, ref } from 'vue'
import type { ProcessesSource } from '@/lib/ports/index'
import type { RemoteProcEntry } from '@/lib/remoteProcs'
import {
  FEATURE_PROCESSES,
  hostHas,
  killProcessCmd,
  killPidCmd,
  cleanupLeftoversCmd,
  listProcessesCmd,
} from '../../protocol'
import { useControllerSession } from '../../session'

export function createProcessesSource(): ProcessesSource {
  const session = useControllerSession()
  const { send, onFrame, hostFeatures } = session

  const entries = ref<readonly RemoteProcEntry[]>([])
  const cpuHistory = ref<readonly number[]>([])
  const rssHistory = ref<readonly number[]>([])
  const totalMemKb = ref(0)
  const cpuCount = ref(0)
  const loading = ref(false)
  const error = ref<string | null>(null)

  const off = onFrame('process_list', (p) => {
    entries.value = p.entries
    cpuHistory.value = p.cpu_history ?? []
    rssHistory.value = p.rss_history ?? []
    // Additive T3 fields (absent / 0 from older Hosts).
    if (p.sys_mem_total) totalMemKb.value = p.sys_mem_total
    if (p.sys_cpu_count) cpuCount.value = p.sys_cpu_count
    loading.value = false
    error.value = null
  })
  onBeforeUnmount(off)

  function available(): boolean {
    return hostHas(hostFeatures.value, FEATURE_PROCESSES)
  }

  function refresh(): void {
    if (!available()) return
    loading.value = true
    const sent = send(listProcessesCmd())
    if (!sent) {
      loading.value = false
      error.value = 'connection_lost'
    }
  }

  async function killEntry(id: string, _force: boolean): Promise<void> {
    if (!available()) return
    const [ok, reason] = await new Promise<[boolean, string | null | undefined]>((resolve) => {
      const sent = send(killProcessCmd(id), (accepted, r) => resolve([accepted, r]))
      if (!sent) resolve([false, 'connection_lost'])
    })
    if (!ok) throw new Error(reason ?? 'failed')
  }

  async function killPid(pid: number): Promise<void> {
    if (!available()) return
    const [ok, reason] = await new Promise<[boolean, string | null | undefined]>((resolve) => {
      const sent = send(killPidCmd(pid), (accepted, r) => resolve([accepted, r]))
      if (!sent) resolve([false, 'connection_lost'])
    })
    if (!ok) throw new Error(reason ?? 'failed')
  }

  async function cleanupLeftovers(ids: string[]): Promise<void> {
    if (!available() || ids.length === 0) return
    const [ok, reason] = await new Promise<[boolean, string | null | undefined]>((resolve) => {
      const sent = send(cleanupLeftoversCmd(ids), (accepted, r) => resolve([accepted, r]))
      if (!sent) resolve([false, 'connection_lost'])
    })
    if (!ok) throw new Error(reason ?? 'failed')
  }

  return {
    entries: computed(() => entries.value),
    cpuHistory: computed(() => cpuHistory.value),
    rssHistory: computed(() => rssHistory.value),
    totalMemKb: computed(() => totalMemKb.value),
    cpuCount: computed(() => cpuCount.value),
    loading: computed(() => loading.value),
    error: computed(() => error.value),
    refresh,
    killEntry,
    killPid,
    cleanupLeftovers,
  }
}
