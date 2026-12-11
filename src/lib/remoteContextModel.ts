/**
 * Attach the `[1m]` suffix from `selected` to `reported` when needed, so a
 * stream model that has already dropped the suffix can still resolve to the
 * 1 M-token context limit.  Mirrors `mergeContextModel` in contextLimits.ts
 * (inlined here so this module stays import-free for `node --test`).
 */
function mergeContextModel(
  reported: string | null | undefined,
  selected: string | null | undefined,
): string | null {
  const has1m = (s: string | null | undefined) => !!s && /1m\]/i.test(s)
  if (has1m(selected) && reported && !has1m(reported)) return `${reported}[1m]`
  return reported || selected || null
}

/**
 * Resolve the model string passed to the context meter on the Remote web.
 *
 * - **Running turn**: use `RunInfo.model` (the host-applied model, may carry
 *   `[1m]`) as the "selected" hint, so the stream model inherits the 1 M token
 *   context limit instead of the default 200 K.
 * - **Idle**: fall back to the user-pinned model, then to the effective settings
 *   model from `run_meta`.
 *
 * @param streamModel    Model id from the stream's `system.init` event (may
 *                       lack the `[1m]` suffix that some API variants carry).
 * @param running        True while the run is executing a turn.
 * @param infoModel      `RunInfo.model` — the host-applied model; may carry
 *                       `[1m]`.  Pass `null` / `undefined` when the run list
 *                       has no entry yet.
 * @param modelPin       Model pinned for this run; `null` / `undefined` = no
 *                       pin (follow Settings).
 * @param selectionModel Effective model from `run_meta.model` (the settings
 *                       default).
 */
export function remoteContextModel(
  streamModel: string | null | undefined,
  running: boolean,
  infoModel: string | null | undefined,
  modelPin: string | null | undefined,
  selectionModel: string | null | undefined,
): string | null {
  // When running: the host-applied model carries authoritative context info
  // (including [1m] when the 1M-context variant is in use).  Prefer that over
  // the user's local pin or the settings default.
  const selected = running
    ? (infoModel || modelPin || selectionModel)
    : (modelPin || selectionModel || infoModel)
  return mergeContextModel(streamModel, selected)
}
