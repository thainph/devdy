/**
 * A fake Controller connection for the Playwright harness (e2e/controller/).
 * Only a `vite --mode fake` build reaches this module (see ../connectionFactory.ts);
 * production builds tree-shake it and the bundle guard proves it.
 *
 * It replays a fixture (`e2e/controller/fixtures/<name>.json`, picked with
 * `?fixture=<name>`, default `default`) instead of dialing the relay:
 *   - `connect()` authenticates at once with a stored token, or waits for
 *     `submitOtp(fixture.otp)` on a fresh link;
 *   - every accepted gate sends `onAuth` frames, then replays the link's run
 *     (`replies["open_run:<link run>"]`) — fixtures carry the Host's pending
 *     prompts there, so it stays even when the gate (`gateRunFor`) names none;
 *   - each command is recorded and answered with `replies["<action>:<run_id>"]`,
 *     `replies["<action>:<item_id>"]` or `replies["<action>"]` frames, then
 *     acked (with `ackRunId` / `ackItemId` / `ackCount` by action).
 * Frames go through `parseStreamPayload`, so fixtures must stay wire-valid.
 *
 * Tests drive it through `window.__controllerFake` (sent commands, extra frames,
 * refusals set at runtime). `?dropFeatures=a,b` plays an older Host that lacks
 * those features; `?hostLocale=vi` a desktop set to that language.
 */
import { ref } from 'vue'
import type { AuthState, CommandAckHandler, ConnStatus, SecretSource, StreamHandler } from '../connection'
import type { ControllerConnectionLike } from '../connectionFactory'
import { setHostLocale } from '../language'
import { wrongRunOf } from '../reconnectPolicy'
import {
  closeRunCmd,
  openRunCmd,
  parseStreamPayload,
  type CmdPayload,
  type HistoryCursor,
  type SessionLinkPayload,
} from '../protocol'

export interface FakeFixture {
  hostFeatures?: string[]
  /** `session_token.host_locale` (none = an older Host). */
  hostLocale?: string
  /** The Host app version the session token carries (absent = an older Host). */
  hostVersion?: string
  /** The OTP a fresh link accepts. */
  otp?: string
  /** Frames sent after every accepted gate. */
  onAuth?: unknown[]
  /** Frames answering a command, by `action:run_id`, `action:item_id` or `action`. */
  replies?: Record<string, unknown[]>
  /** Acks that refuse, by `action` (value: the reason). */
  refuse?: Record<string, string>
  /** `run_id` handed back with an accepted ack, by `action`. */
  ackRunId?: Record<string, string>
  /** `item_id` handed back with an accepted ack, by `action`. */
  ackItemId?: Record<string, string>
  /** `count` handed back with an accepted ack, by `action`. */
  ackCount?: Record<string, number>
}

export interface FakeControl {
  /** Every command sent, in order. */
  sent: CmdPayload[]
  /** Connections built so far (a layout switch must not add one). */
  connections: number
  /** Deliver a frame as if the Host sent it. */
  emit: (frame: unknown) => void
  /** Drop and re-accept the session, as a relay re-dial would (a new gate). */
  reconnect: () => void
  /** Acks that refuse from now on, by `action` (value: the reason); on top of the fixture's. */
  refuse: Record<string, string>
}

declare global {
  interface Window {
    __controllerFake?: FakeControl
  }
}

const FIXTURES = import.meta.glob<FakeFixture>('../../../e2e/controller/fixtures/*.json', { import: 'default' })

async function loadFixture(): Promise<FakeFixture> {
  const name = new URLSearchParams(window.location.search).get('fixture') || 'default'
  const load = FIXTURES[`../../../e2e/controller/fixtures/${name}.json`]
  if (!load) throw new Error(`Unknown controller fixture: ${name}`)
  return load()
}

function control(): FakeControl {
  if (!window.__controllerFake) {
    window.__controllerFake = { sent: [], connections: 0, emit: () => {}, reconnect: () => {}, refuse: {} }
  }
  return window.__controllerFake
}

class FakeConnection {
  readonly state: ControllerConnectionLike['state']
  historyCursorFor: ((runId: string) => HistoryCursor | null) | null = null
  gateRunFor: (() => string | null) | null = null
  onWrongRun: ((runId: string) => void) | null = null
  private gateRun: string | null = null

  private readonly link: SessionLinkPayload
  private readonly secret: SecretSource | null
  private readonly onStream: StreamHandler
  private fixture: FakeFixture | null = null
  private closed = false
  /** A code typed before the fixture loaded: checked once it has, as the real
   * connection keeps one typed before the Host's handshake offer arrives. */
  private pendingOtp: string | null = null

  constructor(link: SessionLinkPayload, secret: SecretSource | null, onStream: StreamHandler) {
    this.link = link
    this.secret = secret
    this.onStream = onStream
    this.state = {
      status: ref<ConnStatus>('idle'),
      roomId: ref<string | null>(null),
      hostFingerprint: ref<string | null>(null),
      lastError: ref<string | null>(null),
      live: ref(false),
      decodeErrors: ref(0),
      auth: ref<AuthState | null>(null),
      superseded: ref(false),
      hostFeatures: ref<string[] | null>(null),
      hostVersion: ref<string | null>(null),
      authEpoch: ref(0),
      streamGaps: ref(0),
      reconnectAttempt: ref(0),
      downSince: ref<number | null>(null),
      connectedSince: ref<number | null>(null),
    }
    const ctl = control()
    ctl.connections += 1
    ctl.emit = (frame) => this.deliver(frame)
    ctl.reconnect = () => {
      if (this.closed || this.state.auth.value !== 'authenticated') return
      this.state.status.value = 'reconnecting'
      setTimeout(() => this.authenticate(), 0)
    }
  }

  get isActive(): boolean {
    return !this.closed && this.state.status.value === 'connected' && this.state.auth.value === 'authenticated'
  }

  get initialRunId(): string {
    return this.link.run_id
  }

  get gateRunId(): string | null {
    return this.gateRun
  }

  async connect(): Promise<void> {
    this.fixture = await loadFixture()
    if (this.closed) return
    this.state.status.value = 'handshaking'
    this.state.hostFingerprint.value = this.link.host_fingerprint
    this.state.roomId.value = 'fake-room'
    if (this.secret?.mode === 'session') this.authenticate()
    else if (this.pendingOtp !== null) this.submitOtp(this.pendingOtp)
  }

  submitOtp(otp: string): void {
    if (this.closed) return
    if (!this.fixture) {
      this.pendingOtp = otp
      return
    }
    this.pendingOtp = null
    if (otp === (this.fixture.otp ?? '000000')) {
      this.authenticate()
    } else {
      this.state.auth.value = 'failed'
      this.state.lastError.value = 'otp_rejected'
    }
  }

  close(): void {
    this.closed = true
    this.state.status.value = 'disconnected'
  }

  nudge(): void {
    // No-op in the fake: the fake is always connected if not explicitly closed.
  }

  openRun(runId: string, history?: HistoryCursor | null): boolean {
    return this.sendCommand(openRunCmd(runId, history))
  }

  closeRun(runId: string): boolean {
    return this.sendCommand(closeRunCmd(runId))
  }

  sendCommand(cmd: CmdPayload, onAck?: CommandAckHandler): boolean {
    if (!this.isActive) return false
    control().sent.push(cmd)
    const fx = this.fixture ?? {}
    const frames =
      fx.replies?.[`${cmd.action}:${cmd.run_id ?? ''}`] ??
      (cmd.item_id ? fx.replies?.[`${cmd.action}:${cmd.item_id}`] : undefined) ??
      fx.replies?.[cmd.action] ??
      []
    setTimeout(() => {
      if (this.closed) return
      for (const f of frames) this.deliver(f)
      const refused = control().refuse[cmd.action] ?? fx.refuse?.[cmd.action]
      onAck?.(
        !refused,
        refused ?? null,
        fx.ackRunId?.[cmd.action] ?? null,
        fx.ackItemId?.[cmd.action] ?? null,
        fx.ackCount?.[cmd.action] ?? null,
      )
    }, 0)
    return true
  }

  private authenticate(): void {
    const fx = this.fixture ?? {}
    this.state.status.value = 'connected'
    this.state.auth.value = 'authenticated'
    this.state.lastError.value = null
    const params = new URLSearchParams(window.location.search)
    const dropped = (params.get('dropFeatures') ?? '').split(',')
    this.state.hostFeatures.value = (fx.hostFeatures ?? []).filter((f) => !dropped.includes(f))
    setHostLocale(params.get('hostLocale') ?? fx.hostLocale)
    this.state.hostVersion.value = fx.hostVersion ?? null
    this.state.connectedSince.value = Date.now()
    // The run the gate names (the session skips re-opening it).
    this.gateRun = this.gateRunFor ? this.gateRunFor() : this.link.run_id
    this.state.authEpoch.value += 1
    for (const f of fx.onAuth ?? []) this.deliver(f)
    // Fixtures put the Host's state for the link's run here: replayed on every gate.
    for (const f of fx.replies?.[`open_run:${this.link.run_id}`] ?? []) this.deliver(f)
  }

  private deliver(frame: unknown): void {
    const p = parseStreamPayload(frame)
    if (!p) {
      this.state.decodeErrors.value += 1
      return
    }
    this.state.live.value = true
    this.onStream(p)
    const goneRun = wrongRunOf(p)
    if (goneRun) this.onWrongRun?.(goneRun)
  }
}

export function createFakeConnection(
  link: SessionLinkPayload,
  secret: SecretSource | null,
  onStream: StreamHandler,
): ControllerConnectionLike {
  return new FakeConnection(link, secret, onStream)
}
