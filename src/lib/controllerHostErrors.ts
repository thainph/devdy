/**
 * Maps raw host / relay error codes to i18n message keys.
 *
 * Keep this module pure (no Vue, no i18n import) so it is easy to unit-test.
 * The caller resolves the key with `t()`.
 */

/** i18n key for each known code. */
const CODE_MAP: Record<string, string> = {
  host_ack_timeout: 'controller.errors.hostAckTimeout',
  connection_lost: 'controller.errors.connectionLost',
  disconnected: 'controller.errors.disconnected',
  not_connected: 'controller.errors.notConnected',
  already_handled: 'controller.errors.alreadyHandled',
  delivery_failed: 'controller.errors.deliveryFailed',
  remember_not_allowed: 'controller.errors.rememberNotAllowed',
  not_found: 'controller.errors.notFound',
  rate_limited: 'controller.errors.rateLimited',
  forbidden: 'controller.errors.forbidden',
  pair_invalid: 'controller.errors.pairInvalid',
  room_full: 'controller.errors.roomFull',
  auth_failed: 'controller.errors.authFailed',
  authentication_failed: 'controller.errors.authFailed',
  room_not_found: 'controller.errors.roomNotFound',
  // Run actions (rename / pin / delete / rerun / mark unread).
  protected: 'controller.errors.protected',
  run_active: 'controller.errors.runActive',
  // File-tree ops on a path the Host keeps read-only (.git, .claude, .devdy …).
  protected_path: 'controller.errors.protectedPath',
  action_failed: 'controller.errors.actionFailed',
  malformed: 'controller.errors.malformed',
  // A re-send of a message the Host is still delivering.
  in_flight: 'controller.errors.inFlight',
  over_budget: 'controller.errors.overBudget',
  // The model the web tried to pin is not compatible with this run's engine.
  model_rejected: 'controller.errors.modelRejected',
  // Engine selection (pre_start_engine feature).
  engine_locked: 'controller.errors.engineLocked',
  invalid_engine: 'controller.errors.invalidEngine',
}

/**
 * Returns the i18n key for a known error code, or null when the code is
 * unknown (caller may fall back to `controller.errors.unknownCode`).
 */
export function hostErrorKey(code: string | null | undefined): string | null {
  if (!code) return null
  return CODE_MAP[code] ?? null
}

/** True when this code maps to a known friendly message. */
export function isKnownHostCode(code: string): boolean {
  return code in CODE_MAP
}

/** All codes that have entries, for testing completeness. */
export const KNOWN_HOST_CODES = Object.keys(CODE_MAP)
