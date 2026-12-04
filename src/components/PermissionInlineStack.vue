<script setup lang="ts">
// In-app answers for pending permission / question requests while the main window
// is in front (mounted once in the main window, next to PermissionWindowManager —
// which closes the standalone permission windows meanwhile).
//
// The desktop container of PermissionStackView: the stack is fed by
// usePermissionDecisions — the single writer every answer goes through — which
// also keeps what the user hid or brought forward. Requests docked in a split
// RunView or popped out into a window aren't stacked (`stackEntries`).
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import PermissionStackView, { type PermissionStackEntry } from '@/components/PermissionStackView.vue'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { useMarkdown } from '@/lib/markdown'
import { registerStackHost, usePermissionDecisions } from '@/composables/usePermissionDecisions'

const live = useLiveRunsStore()
const perms = usePermissionDecisions()
const { renderText, loadMarkdown } = useMarkdown()

const entries = computed<PermissionStackEntry[]>(() =>
  perms.stackEntries.value.map((e) => ({
    runId: e.runId,
    requestId: e.requestId,
    request: e.request,
    session: perms.sessionOf(e.runId),
    allowedTools: live.get(e.runId)?.allowedTools ?? [],
  })),
)

watch(perms.entries, () => perms.prune())

function onDecide(e: PermissionStackEntry, decision: 'allow' | 'deny', remember: boolean) {
  void perms.decide(e.runId, e.requestId, decision, remember)
}

function onAnswer(e: PermissionStackEntry, answers: Record<string, string>) {
  void perms.answerQuestion(e.runId, e.requestId, answers)
}

// Focus requests from the title-bar pill: bring the card forward (done by
// focusRun) and move keyboard focus into its prompt.
const stackRef = ref<InstanceType<typeof PermissionStackView> | null>(null)
watch(perms.focusRequest, (req) => {
  // A run docked in a RunView focuses its own prompt there.
  if (!req || perms.dockedRuns.value.has(req.runId)) return
  void stackRef.value?.focusFront()
})

let unregister: (() => void) | null = null
onMounted(() => {
  unregister = registerStackHost()
  loadMarkdown()
})
onBeforeUnmount(() => unregister?.())
</script>

<template>
  <PermissionStackView
    ref="stackRef"
    :entries="entries"
    :collapsed="perms.collapsed.value"
    :promoted="perms.promoted.value"
    :render-text="renderText"
    :show="perms.surface.value === 'inline'"
    @decide="onDecide"
    @answer="onAnswer"
    @bring="perms.bringToFront"
    @collapse="perms.collapse"
    @open-session="perms.openSession"
  />
</template>
