/**
 * The live connection, provided once by the Controller root so every screen's
 * header can show the reconnect bar and the connection badge's details popover
 * without threading props through each screen.
 */
import type { InjectionKey, Ref } from 'vue'
import type { ConnStatus } from './connection'

export interface ConnectionContext {
  status: Readonly<Ref<ConnStatus>>
  live: Readonly<Ref<boolean>>
  /** The status in words ("Reconnecting…", "Connected"). */
  statusLabel: Readonly<Ref<string>>
  /** Verified Host fingerprint (hex), once the handshake checked it. */
  hostFingerprint: Readonly<Ref<string | null>>
  relayUrl: Readonly<Ref<string | null>>
  /** Re-dials since the last drop (0 while connected). */
  reconnectAttempt: Readonly<Ref<number>>
  /** ms timestamp the current outage began; null while connected. */
  downSince: Readonly<Ref<number | null>>
  /** ms timestamp of the last accepted gate. */
  connectedSince: Readonly<Ref<number | null>>
  /** Forget this device's pairing and go back to link entry. */
  disconnect: () => void
  /** Prod the reconnect loop (safe to call even while connected). */
  nudge: () => void
}

export const CONNECTION_KEY: InjectionKey<ConnectionContext> = Symbol('controller-connection')
