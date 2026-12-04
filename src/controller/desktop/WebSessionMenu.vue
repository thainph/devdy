<script setup lang="ts">
/**
 * The web desktop layout's session menu — one implementation for the session
 * rail, the Dashboard History and the Worker panel, as the desktop shares
 * RunActionItems / SessionMenu. "Open" replaces the desktop's pop-out (a web
 * session opens in the main pane); the rest is the desktop's RunActionItems
 * with its labels and order: the issue / PR on GitHub, Refetch, read state,
 * Rename · Pin · Protect, Copy link / session ID / log path, View log file,
 * then Stop (running) or Delete (with a confirm; the Host refuses a protected
 * run).
 *
 * The parent opens the run, renames inline when it can (the rail; `rename`
 * then just asks it to), and re-reads its list on `changed`; everything else
 * happens here over the remote protocol (runMenu.ts).
 */
import { ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { SquareArrowOutUpRight } from 'lucide-vue-next'
import { ContextMenu, DropdownItem } from '@/components/ui'
import RunActionItems from '@/components/RunActionItems.vue'
import { useConfirm } from '@/composables/useConfirm'
import { usePrompt } from '@/composables/usePrompt'
import { useToast } from '@/composables/useToast'
import { menuRunView, type WebRunTarget } from '@/lib/remoteDesktop/runMenuTarget'
import { useControllerSession } from '../session'
import type { FileReadResult } from '../fileStore'
import { RunMenuError, type RunMenuApi } from './runMenu'
import WebFileViewer from './WebFileViewer.vue'

const props = withDefaults(
  defineProps<{
    open: boolean
    x: number
    y: number
    target: WebRunTarget | null
    api: RunMenuApi
    /** The caller renames in place (the rail): `rename` is emitted instead of a dialog. */
    renameInline?: boolean
    /** Offer "Open" (false where the row on screen already is the run). */
    openable?: boolean
  }>(),
  { renameInline: false, openable: true },
)
const emit = defineEmits<{
  close: []
  open: [target: WebRunTarget]
  rename: [target: WebRunTarget]
  /** Marked read (false) or unread (true). */
  read: [target: WebRunTarget, unread: boolean]
  /** Renamed / pinned / protected / stopped / refetched: re-read the list. */
  changed: []
  deleted: [runId: string]
}>()

const { t } = useI18n()
const session = useControllerSession()
const { confirm } = useConfirm()
const { prompt } = usePrompt()
const { toast } = useToast()

const busy = ref({ refetching: '', pinning: '', protecting: '', deleting: '' })
function busyFor(id: string | undefined) {
  const b = busy.value
  return {
    refetching: !!id && b.refetching === id,
    pinning: !!id && b.pinning === id,
    protecting: !!id && b.protecting === id,
    deleting: !!id && b.deleting === id,
  }
}

function fail(e: unknown): void {
  const reason = e instanceof RunMenuError ? e.reason : String(e)
  toast.error(session.friendlyNotice(reason))
}

/** Close the menu, then run `fn` on its target. */
function act(fn: (s: WebRunTarget) => unknown): void {
  const s = props.target
  emit('close')
  if (!s) return
  Promise.resolve()
    .then(() => fn(s))
    .catch(fail)
}

async function withBusy(key: keyof typeof busy.value, id: string, fn: () => Promise<unknown>): Promise<void> {
  busy.value = { ...busy.value, [key]: id }
  try {
    await fn()
  } finally {
    if (busy.value[key] === id) busy.value = { ...busy.value, [key]: '' }
  }
}

async function copy(text: string, done: string): Promise<void> {
  await navigator.clipboard.writeText(text)
  toast.success(done)
}

function openGithub(s: WebRunTarget): void {
  if (s.webUrl) window.open(s.webUrl, '_blank', 'noopener,noreferrer')
}

async function refetch(s: WebRunTarget): Promise<void> {
  await withBusy('refetching', s.runId, () => props.api.refetch(s.runId))
  emit('changed')
}

async function markRead(s: WebRunTarget, read: boolean): Promise<void> {
  emit('read', s, !read)
  try {
    await (read ? props.api.markRead(s.runId) : props.api.markUnread(s.runId))
  } catch (e) {
    emit('read', s, read)
    throw e
  }
}

async function rename(s: WebRunTarget): Promise<void> {
  if (props.renameInline) {
    emit('rename', s)
    return
  }
  const title = await prompt({ title: t('run.rename'), label: t('run.runNamePlaceholder'), initialValue: s.title ?? s.name })
  if (title === null || title.trim() === (s.title ?? '')) return
  await props.api.rename(s.runId, title.trim())
  toast.success(t('run.runRenamed'))
  emit('changed')
}

async function togglePin(s: WebRunTarget): Promise<void> {
  const willPin = !s.pinned
  await withBusy('pinning', s.runId, () => props.api.setPinned(s.runId, willPin))
  toast.success(willPin ? t('run.runPinned') : t('run.runUnpinned'))
  emit('changed')
}

async function toggleProtect(s: WebRunTarget): Promise<void> {
  const willProtect = !s.protected
  await withBusy('protecting', s.runId, () => props.api.setProtected(s.runId, willProtect))
  toast.success(willProtect ? t('run.runProtected') : t('run.runUnprotected'))
  emit('changed')
}

async function copyLogPath(s: WebRunTarget): Promise<void> {
  const log = await props.api.readLog(s.runId)
  if (!log?.path) {
    toast.info(t('run.noLogFileYet'))
    return
  }
  await copy(log.path, t('run.logPathCopied'))
}

// "View log file": the log's end in the shared file viewer.
const viewer = ref<{ path: string; line: number | null } | null>(null)
let shownLog: FileReadResult | null = null
async function viewLog(s: WebRunTarget): Promise<void> {
  const log = await props.api.readLog(s.runId)
  if (!log?.path) {
    toast.info(t('run.noLogFileYet'))
    return
  }
  shownLog = {
    kind: 'project_file',
    run_id: s.runId,
    request_id: '',
    path: log.path,
    rel_path: null,
    size: log.size,
    file_kind: 'text',
    content: log.text,
    truncated: log.truncated,
    mime: null,
    data_base64: null,
    error: null,
  }
  viewer.value = { path: log.path, line: null }
}
async function readShownLog(): Promise<FileReadResult> {
  return shownLog ?? { error: t('run.noLogFileYet') }
}

async function stop(s: WebRunTarget): Promise<void> {
  const ok = await confirm({
    title: t('dashboard.history.menu.stopTitle'),
    message: t('dashboard.history.menu.stopMessage', { name: s.name }),
    confirmLabel: t('dashboard.history.menu.stop'),
  })
  if (!ok) return
  await props.api.stop(s.runId)
  emit('changed')
}

async function remove(s: WebRunTarget): Promise<void> {
  const ok = await confirm({
    title: t('run.deleteRunTitle'),
    message: t('run.deleteRunMessage', { label: s.name }),
    confirmLabel: t('common.delete'),
  })
  if (!ok) return
  await withBusy('deleting', s.runId, () => props.api.remove(s.runId))
  toast.success(t('run.runDeleted'))
  emit('deleted', s.runId)
}

const handlers = {
  openGithub: () => act(openGithub),
  refetch: () => act(refetch),
  markRead: (read: boolean) => act((s) => markRead(s, read)),
  copyLink: () => act((s) => (s.webUrl ? copy(s.webUrl, t('dashboard.history.menu.linkCopied')) : undefined)),
  copyId: () => act((s) => copy(s.runId, t('run.sessionIdCopied'))),
  copyLogPath: () => act(copyLogPath),
  viewLog: () => act(viewLog),
  rename: () => act(rename),
  togglePin: () => act(togglePin),
  toggleProtect: () => act(toggleProtect),
  stop: () => act(stop),
  delete: () => act(remove),
}
</script>

<template>
  <ContextMenu :open="open && !!target" :x="x" :y="y" @close="emit('close')">
    <template v-if="target">
      <DropdownItem v-if="openable" class="font-semibold" @click="act((s) => emit('open', s))">
        <SquareArrowOutUpRight class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
        {{ t('remoteRun.menu.open') }}
      </DropdownItem>
      <RunActionItems
        :run="menuRunView(target)"
        section="actions"
        :is-session-window="true"
        :github-url="target.webUrl"
        :unread="target.unread"
        :stoppable="true"
        :extras="api.hasMenu.value"
        :busy="busyFor(target.runId)"
        v-on="handlers"
      />
      <RunActionItems
        :run="menuRunView(target)"
        section="delete"
        :is-session-window="true"
        :github-url="target.webUrl"
        :stoppable="true"
        :busy="busyFor(target.runId)"
        v-on="handlers"
      />
    </template>
  </ContextMenu>
  <WebFileViewer :target="viewer" :read="readShownLog" @close="viewer = null" />
</template>
