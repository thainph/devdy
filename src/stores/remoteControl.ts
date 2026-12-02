import { defineStore } from 'pinia'
import { ref } from 'vue'
import { invoke } from '@/lib/tauri'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { DeviceConflict } from '@/lib/remoteDevice'
import type { LastSync } from '@/lib/deviceSync'
import { visibleInterval } from '@/lib/visibleInterval'

/**
 * Host-side Remote Control state. Wraps the `remote_*` Tauri commands from the
 * Host agent and mirrors the current status so the Settings UI can reflect
 * whether the feature is on, whether the relay socket is up, and whether a run
 * is currently bound to a remote session.
 *
 * Secrets never live here: `createSessionLink` returns the one-time link (which
 * carries `link_secret`) once and hands it straight to the caller to render as
 * a QR / copy link — it is deliberately NOT cached in the store and NEVER
 * logged.
 */

/** Mirror of the backend `RemoteStatus` (commands.rs). */
export interface RemoteStatus {
  enabled: boolean
  running: boolean
  /** A phone / web controller is attached and authenticated. */
  connected: boolean
  /** The host socket is up and the relay acked its registration. */
  relay_online: boolean
  /** Host↔relay socket is down and the agent is retrying (backoff). Distinct from
   * `connected`: drives a "reconnecting…" badge during a transient blip. */
  reconnecting: boolean
  relay_url: string
  has_auth_token: boolean
  /** Whether an owner master password is set (controller may use it vs the OTP). */
  has_master_password: boolean
  device_id: string | null
  /** This device's name; selects its password-login code. */
  device_alias: string | null
  /** Run the session link was minted for. A multi-run controller can move
   * beyond it — see `focus_run_id`. */
  bound_run_id: string | null
  /** Run the controller is currently looking at; equals `bound_run_id` until it
   * opens another run. */
  focus_run_id: string | null
  /** Every run the controller is currently streaming. */
  subscribed_run_ids: string[]
  /** Whether a controller has completed the OTP handshake. */
  session_authenticated: boolean
  /** Unix seconds at which the idle session token expires (sliding 3h). */
  session_idle_expires_at: number | null
  /** A device id / name clash the relay reported (also the `remote://device-conflict` event). */
  deviceConflict: DeviceConflict | null
  /** Why the agent is not connected right now (`remote::last_error` code), else null. */
  last_error: string | null
  /** "Keep the Mac awake while Remote Control is on" (the setting). */
  keep_awake: boolean
  /** Whether the idle-sleep assertion is held right now. */
  keep_awake_active: boolean
}

/** Tauri event carrying the current `DeviceConflict` (`null` once cleared). */
export const DEVICE_CONFLICT_EVENT = 'remote://device-conflict'

/**
 * Mirror of the backend `LinkPayload` (agent.rs), returned once by
 * `remote_create_session_link`. Carries the out-of-band `link_secret`.
 */
export interface SessionLink {
  relay_url: string
  host_fingerprint: string
  rendezvous_code: string
  run_id: string
  link_secret: string
}

/** Mirror of the backend `OtpReveal` (on-demand pairing code). */
export interface OtpReveal {
  otp: string
  otp_expires_at: number
  attempts_left: number
}

/** Mirror of the backend `AuditEntry`. */
export interface AuditEntry {
  id: string
  ts: string
  device_id: string | null
  room_id: string | null
  run_id: string | null
  action: string
  result: string
  reason: string | null
}

export const useRemoteControlStore = defineStore('remoteControl', () => {
  const status = ref<RemoteStatus | null>(null)
  const audit = ref<AuditEntry[]>([])
  const loaded = ref(false)
  /** The last successful device sync pull on this machine (null = never). */
  const lastSync = ref<LastSync | null>(null)

  async function refreshLastSync(): Promise<LastSync | null> {
    lastSync.value = await invoke<LastSync | null>('device_sync_last')
    return lastSync.value
  }

  /** Give this machine a new device id (after a `device_id` clash); reconnects when on. */
  async function regenerateDeviceId(): Promise<string> {
    const id = await invoke<string>('remote_regenerate_device_id')
    if (status.value) status.value = { ...status.value, deviceConflict: null }
    await refreshStatus()
    return id
  }

  /** Fetch the current status snapshot (feature on?, socket up?, bound run). */
  async function refreshStatus(): Promise<RemoteStatus> {
    const s = await invoke<RemoteStatus>('remote_status')
    status.value = s
    loaded.value = true
    return s
  }

  /** Read the most recent audit entries. */
  async function refreshAudit(limit = 200): Promise<AuditEntry[]> {
    const list = await invoke<AuditEntry[]>('remote_get_audit', { limit })
    audit.value = list
    return list
  }

  /** Load everything the Settings screen needs in one shot. */
  async function refreshAll(): Promise<void> {
    await refreshStatus()
    await refreshAudit()
  }

  /**
   * Purge the entire audit log (owner-initiated, destructive). Returns the
   * number of entries removed and clears the local mirror so the UI updates
   * without waiting for a refresh.
   */
  async function clearAudit(): Promise<number> {
    const removed = await invoke<number>('remote_clear_audit')
    audit.value = []
    return removed
  }

  /**
   * Persist the relay URL and (optionally) the auth token. An empty/omitted
   * token leaves the stored token unchanged (never in SQLite).
   */
  async function setConfig(relayUrl: string, authToken?: string): Promise<void> {
    await invoke('remote_set_config', {
      relayUrl,
      authToken: authToken && authToken.trim() ? authToken.trim() : null,
    })
    await refreshStatus()
  }

  /** Enable the feature and start the agent. */
  async function enable(): Promise<void> {
    await invoke('remote_enable')
    await refreshStatus()
  }

  /** Keep the Mac from idle-sleeping while Remote Control is on (macOS). */
  async function setKeepAwake(enabled: boolean): Promise<void> {
    await invoke('remote_set_keep_awake', { enabled })
    await refreshStatus()
  }

  /** Disable the feature and stop the agent. */
  async function disable(): Promise<void> {
    await invoke('remote_disable')
    await refreshStatus()
  }

  /**
   * Create a remote session link (landing on `runId`, or the latest run when
   * null) and return the payload ONCE. The
   * caller renders it as a QR / copy link; the `link_secret` is not kept in the
   * store. Supersedes any existing bound session on the host side.
   */
  async function createSessionLink(runId: string | null): Promise<SessionLink> {
    const link = await invoke<SessionLink>('remote_create_session_link', { runId })
    await refreshStatus()
    return link
  }

  /** End the active remote session (best-effort) and refresh status/audit. */
  async function endSession(): Promise<void> {
    await invoke('remote_end_session')
    await Promise.all([refreshStatus(), refreshAudit()])
  }

  /**
   * Reveal the current pairing OTP for a run on demand (minting one if none is
   * live), so the desktop can re-show the code without waiting for a controller
   * to (re)join. Returns null when no session is bound to this run.
   */
  /** The pairing code belongs to the session, not to a run — a paired device can
   * drive any run — so this takes no run id. */
  async function revealOtp(): Promise<OtpReveal | null> {
    return await invoke<OtpReveal | null>('remote_reveal_otp')
  }

  /** Kill switch: cut off the controller attached right now and sign it out
   * (its session token stops working). It may sign in again with the master
   * password or a pairing code; changing the password keeps it out. */
  async function kickController(): Promise<void> {
    await invoke('remote_kick_controller')
    await refreshStatus()
  }

  /** Set (or clear, with an empty string) the owner master password, then refresh
   * status so `has_master_password` reflects the change. */
  async function setMasterPassword(password: string): Promise<void> {
    await invoke('remote_set_master_password', { password })
    await refreshStatus()
  }

  /** Name this device (empty clears it), then refresh `device_alias`. */
  async function setDeviceAlias(alias: string): Promise<void> {
    await invoke('remote_set_device_alias', { alias })
    await refreshStatus()
  }

  // ── Live status for always-visible indicators ──────────────────────────────
  // One feed however many indicators are mounted: the remote:// lifecycle events
  // refresh at once, a light poll covers missed events (mounted mid-session) and
  // relay connectivity, which has no event of its own.
  let watchers = 0
  let stopPoll: (() => void) | null = null
  let unlisteners: UnlistenFn[] = []
  let feedGen = 0

  async function startFeed(): Promise<void> {
    const gen = ++feedGen
    const refresh = () => refreshStatus().catch(() => {})
    void refresh()
    // Sleeps while the window is hidden; refreshes at once when it's back.
    stopPoll = visibleInterval(refresh, 8000)
    const fns = await Promise.all(
      [
        'remote://controller-requested-session',
        'remote://connection-authenticated',
        'remote://auth-failed',
        'remote://disconnected',
        'remote://session-expired',
      ].map((ev) => listen(ev, refresh)),
    )
    // A clash comes with its payload (null = cleared): apply it right away.
    fns.push(await listen<DeviceConflict | null>(DEVICE_CONFLICT_EVENT, (e) => {
      if (status.value) status.value = { ...status.value, deviceConflict: e.payload ?? null }
      void refresh()
    }))
    // Stopped (or restarted) while the listeners were being registered.
    if (gen !== feedGen) fns.forEach((un) => un())
    else unlisteners = fns
  }

  function stopFeed(): void {
    feedGen++
    stopPoll?.()
    stopPoll = null
    unlisteners.forEach((un) => un())
    unlisteners = []
  }

  /** Keep `status` fresh while the returned stop function has not been called. */
  function watchStatus(): () => void {
    if (watchers++ === 0) void startFeed()
    let stopped = false
    return () => {
      if (stopped) return
      stopped = true
      if (--watchers === 0) stopFeed()
    }
  }

  return {
    status,
    audit,
    loaded,
    lastSync,
    refreshLastSync,
    regenerateDeviceId,
    refreshStatus,
    refreshAudit,
    refreshAll,
    clearAudit,
    setConfig,
    enable,
    disable,
    setKeepAwake,
    createSessionLink,
    endSession,
    revealOtp,
    kickController,
    setMasterPassword,
    setDeviceAlias,
    watchStatus,
  }
})
