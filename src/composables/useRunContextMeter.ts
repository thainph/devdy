// What the run's transcript knows about its model and context window: the
// context meter's tokens / model / rate limit, the model on the composer's
// run-settings badge, and the engine session id.
import { computed, type Ref } from 'vue'
import type { RunRecord } from '@/stores/runs'
import type { RunTranscript } from '@/lib/runTranscript'
import { mergeContextModel, selectContextModel } from '@/lib/contextLimits'
import { shortModelLabel } from '@/lib/modelShortLabel'

export function useRunContextMeter(deps: {
  tMeta: Readonly<Ref<RunTranscript['meta'] | null>>
  currentRun: Readonly<Ref<RunRecord | undefined>>
  currentStatus: Readonly<Ref<string>>
  pinnedModel: Readonly<Ref<string | null | undefined>>
  globalDefaultModel: Readonly<Ref<string | null | undefined>>
}) {
  const { tMeta, currentRun, currentStatus, pinnedModel, globalDefaultModel } = deps

  // Context-window meter state for the focused run, as its transcript knows it
  // (its log, then its live events).
  const contextTokens = computed(() => tMeta.value?.contextTokens ?? 0)
  const contextModel = computed(() =>
    // `system.init` drops the `[1m]` suffix; re-attach it from the effective model
    // so 1M-context runs resolve to 1M rather than 200K.
    mergeContextModel(
      tMeta.value?.model ?? currentRun.value?.engine ?? null,
      selectContextModel(currentStatus.value, currentRun.value?.model, pinnedModel.value, globalDefaultModel.value),
    ),
  )
  // Model shown on the composer's run-settings badge: the live model when known,
  // else the pinned model, else the run's last-used model, else the settings default.
  // Apply mergeContextModel so a 1M-context run shows "… 1M" instead of the base name.
  const composerModelLabel = computed(() => {
    const reported = tMeta.value?.model || pinnedModel.value || currentRun.value?.model || globalDefaultModel.value || null
    const selected = selectContextModel(currentStatus.value, currentRun.value?.model, pinnedModel.value, globalDefaultModel.value)
    return mergeContextModel(reported, selected) || ''
  })
  const composerModelShortLabel = computed(() => shortModelLabel(composerModelLabel.value))
  const contextRateLimit = computed(() => tMeta.value?.rateLimit ?? null)
  const currentSessionId = computed(() => tMeta.value?.sessionId || currentRun.value?.session_id || null)

  return {
    contextTokens,
    contextModel,
    composerModelShortLabel,
    contextRateLimit,
    currentSessionId,
  }
}
