<script setup lang="ts">
/**
 * The desktop layout's pending-request stack, bottom-right (mockup D2 ②): the
 * shared PermissionStackView over the controller run store's prompt queues.
 * Mounted once by the shell. Runs whose prompt is docked in a visible session
 * (split view, `dockedRunIds`) are left to that session's dock.
 *
 * Hiding a card or bringing one forward is this browser's own view state;
 * answering goes to the Host (`respond_permission`), and a card leaves only
 * once the Host confirms it (`permission_resolved`).
 */
import { computed, onMounted, ref, watch } from 'vue'
import PermissionStackView, { type PermissionStackEntry } from '@/components/PermissionStackView.vue'
import { useMarkdown } from '@/lib/markdown'
import { promote, stackLayout } from '@/lib/permissionSurface'
import { webAllowAlways, wireDecision } from '@/lib/remoteDesktop/runComposer'
import { webRunLabel } from '@/lib/remoteDesktop/runRows'
import { useI18n } from 'vue-i18n'
import { hostHas, respondPermissionCmd } from '../protocol'
import { useControllerSession } from '../session'

const props = withDefaults(defineProps<{ dockedRunIds?: readonly string[] }>(), { dockedRunIds: () => [] })
const emit = defineEmits<{ 'open-session': [runId: string, projectId?: string] }>()

const { t } = useI18n()
const session = useControllerSession()
const st = session.runStore.state
const { renderText, loadMarkdown } = useMarkdown()
onMounted(loadMarkdown)

const collapsed = ref<Set<string>>(new Set())
const promoted = ref<string[]>([])

/** Every open prompt, oldest first (the order the Host asked in). */
const entries = computed<PermissionStackEntry[]>(() => {
  const remember = hostHas(session.hostFeatures.value, 'remember')
  const all = Object.values(st.pendingQueues).flat()
  const seen = (id: string) => st.pendingSeenAt[id] ?? 0
  return all
    .slice()
    .sort((a, b) => seen(a.request_id) - seen(b.request_id))
    .map((request) => {
      const row = st.runList.find((r) => r.id === request.run_id)
      return {
        runId: request.run_id,
        requestId: request.request_id,
        request,
        session: {
          name: row ? webRunLabel(row, t) : t('run.labelSession'),
          project: row?.project_name ?? null,
        },
        allowAlways: webAllowAlways(request, remember),
      }
    })
})

// Answered / resolved requests leave the hidden set (and the bring-forward order
// keeps only runs that still ask).
watch(entries, (list) => {
  const ids = new Set(list.map((e) => e.requestId))
  if ([...collapsed.value].some((id) => !ids.has(id))) {
    collapsed.value = new Set([...collapsed.value].filter((id) => ids.has(id)))
  }
  const runs = new Set(list.map((e) => e.runId))
  if (promoted.value.some((id) => !runs.has(id))) promoted.value = promoted.value.filter((id) => runs.has(id))
})

function respond(e: PermissionStackEntry, decision: Parameters<typeof respondPermissionCmd>[2], answers?: Record<string, string>): void {
  if (!session.send(respondPermissionCmd(e.runId, e.requestId, decision, answers))) {
    st.notice = t('controller.app.notConnected')
  }
}

function collapse(requestId: string): void {
  collapsed.value = new Set([...collapsed.value, requestId])
}

function bring(runId: string): void {
  promoted.value = promote(promoted.value, runId)
  const head = st.pendingQueues[runId]?.[0]
  if (head && collapsed.value.has(head.request_id)) {
    const next = new Set(collapsed.value)
    next.delete(head.request_id)
    collapsed.value = next
  }
}

const stack = ref<InstanceType<typeof PermissionStackView> | null>(null)

/** The run the stack shows first (its front card, else the first hidden one);
 * null when nothing is stacked (every prompt docked in a split session). */
function firstRunId(): string | null {
  const docked = props.dockedRunIds
  const stacked = docked.length ? entries.value.filter((e) => !docked.includes(e.runId)) : entries.value
  const l = stackLayout(stacked, collapsed.value, promoted.value)
  return (l.visible[0] ?? l.overflow[0] ?? l.collapsed[0])?.runId ?? null
}

/** Bring `runId`'s card to the front with the keyboard in it (the pill). */
function focusRun(runId: string): void {
  bring(runId)
  void stack.value?.focusFront()
}

defineExpose({
  /** Bring `runId`'s card to the front. */
  bring,
  firstRunId,
  focusRun,
})

function openSession(runId: string): void {
  emit('open-session', runId, st.runList.find((r) => r.id === runId)?.project_id)
}
</script>

<template>
  <PermissionStackView
    ref="stack"
    :entries="entries"
    :collapsed="collapsed"
    :promoted="promoted"
    :docked-run-ids="props.dockedRunIds"
    :render-text="renderText"
    @decide="(e, d, r) => respond(e, wireDecision(d, r))"
    @answer="(e, a) => respond(e, 'allow_once', a)"
    @bring="bring"
    @collapse="collapse"
    @open-session="openSession"
  />
</template>
