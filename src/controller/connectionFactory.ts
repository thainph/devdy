/**
 * The one place a Controller connection is built. Production always gets the
 * real {@link ControllerConnection}; a `vite --mode fake` build (the Playwright
 * harness, e2e/controller/) swaps in the fixture-replaying fake. The switch is a
 * build-time constant (`VITE_CONTROLLER_FAKE`, defined in vite.config.ts), so the
 * fake and its fixtures are tree-shaken out of every other build — the bundle
 * guard (scripts/check-controller-bundle.mjs) asserts that.
 */
import { ControllerConnection, type SecretSource, type StreamHandler } from './connection'
import type { SessionLinkPayload } from './protocol'
import { createFakeConnection } from './testing/fakeConnection'

/** What the screens use of a connection (the fake implements exactly this). */
export type ControllerConnectionLike = Pick<
  ControllerConnection,
  | 'state'
  | 'isActive'
  | 'initialRunId'
  | 'historyCursorFor'
  | 'gateRunFor'
  | 'gateRunId'
  | 'onWrongRun'
  | 'openRun'
  | 'closeRun'
  | 'connect'
  | 'close'
  | 'nudge'
  | 'sendCommand'
  | 'submitOtp'
>

export type ConnectionFactory = (
  link: SessionLinkPayload,
  secret: SecretSource | null,
  onStream: StreamHandler,
) => ControllerConnectionLike

export const createConnection: ConnectionFactory =
  import.meta.env.VITE_CONTROLLER_FAKE === '1'
    ? createFakeConnection
    : (link, secret, onStream) => new ControllerConnection(link, secret, onStream)
