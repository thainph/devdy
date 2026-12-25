<script setup lang="ts">
// Device pull sync: pick another online Devdy and type its master password, tick what to
// take, then pull once and compare it item by item with this machine and the last sync
// (docs/device-sync-versioning.md). Only what changed is applied; an item changed on both
// machines is a conflict the user resolves (per item, or per category). Nothing is written
// before "Apply"; cancelling drops the analysis. Every applied sync can be undone for a while.
// Steps: device (+ password) → options → running (analysis) → conflicts (only when there are
// some) → applying → result.
// A wrong password goes back to the device step with the password kept and focused.
// "Remember on this machine" keeps the key derived from a password that worked in the
// Keychain (per source device), so the next pull from that device needs no password.
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { visibleInterval } from '@/lib/visibleInterval'
import { openUrl } from '@tauri-apps/plugin-opener'
import {
  AlertTriangle, ArrowDownToLine, Check, Circle, Copy, FolderX, Info, KeyRound, Link2Off, Loader2,
  Monitor, RefreshCw, RotateCcw, Undo2, WifiOff,
} from 'lucide-vue-next'
import { Banner, Button, Checkbox, Input, Modal } from '@/components/ui'
import { invoke } from '@/lib/tauri'
import { codexDeviceSecsLeft, formatSecsAsMMSS } from '@/lib/codexAccounts'
import {
  DEVICE_SYNC_PROGRESS, PLAN_COLUMNS, REPORT_COLUMNS, SYNC_CATEGORY_KEYS, SYNC_GROUPS, SYNC_PHASES, WARNING_PREVIEW,
  carryChoices, carrySshKeysFrom, chooseCategory, choiceCounts, compactReport, conflictsByCategory, defaultCategories, deviceLabel, deviceLabels,
  groupState, groupWarnings, initialChoices, isDeviceGone, loginFor, needsRelogin, needsReview, planTotals, progressPercent, unresolvedProjects,
  reportTotals, selectedCategories, syncErrorCode,
  type PlanSummary, type SyncCategories, type SyncCategory, type SyncDevice, type SyncProgress, type SyncReport,
  type SyncSide, type SyncWarning, type SyncWarningGroup, type UndoReport,
} from '@/lib/deviceSync'
import { useDeviceSyncRefresh } from '@/composables/useDeviceSyncRefresh'
import { useConfirm } from '@/composables/useConfirm'
import { bumpSyncHistory, useSyncHistory } from '@/composables/useSyncHistory'
import { useRemoteControlStore } from '@/stores/remoteControl'
import SyncConflictCard from './SyncConflictCard.vue'
import SyncProjectMatches from './SyncProjectMatches.vue'

const props = defineProps<{ open: boolean }>()
const emit = defineEmits<{ close: [] }>()

const { t, te } = useI18n()
const { refreshAfterSync } = useDeviceSyncRefresh()
const { confirm } = useConfirm()
const { undo: undoSync } = useSyncHistory()
const store = useRemoteControlStore()

type Step = 'device' | 'options' | 'running' | 'conflicts' | 'applying' | 'result'
const step = ref<Step>('device')

/** How often the device list is looked up again while it is empty. */
const EMPTY_POLL_MS = 5000

// ---- Step 1: online devices + master password ----
const devices = ref<SyncDevice[]>([])
const loadingDevices = ref(false)
const devicesLoaded = ref(false)
const devicesError = ref('')
const selectedId = ref<string | null>(null)
const selectedDevice = computed(() => devices.value.find(d => d.deviceId === selectedId.value) ?? null)
const labels = computed(() => deviceLabels(devices.value))
const selectedName = computed(() => (selectedDevice.value ? labels.value[selectedDevice.value.deviceId] ?? deviceLabel(selectedDevice.value) : ''))
const relayHost = computed(() => {
  try {
    return new URL(store.status?.relay_url ?? '').host
  } catch {
    return ''
  }
})
const password = ref('')
/** The last sync failed on the master password: the field is kept and highlighted. */
const passwordError = ref(false)
/** Why the last sync failed, shown on top of the step it went back to. */
const syncError = ref('')
const passwordEl = ref<HTMLElement | null>(null)
/** Source devices whose master password this machine remembers. */
const savedKeys = ref<Set<string>>(new Set())
/** Keep the typed password's key after a pull that worked. */
const remember = ref(true)
/** Type a password although one is remembered (e.g. it changed on the other machine). */
const typeAnyway = ref(false)
const useSaved = computed(() => !!selectedDevice.value && savedKeys.value.has(selectedDevice.value.deviceId) && !typeAnyway.value)
const canNext = computed(() => !!selectedDevice.value && (useSaved.value || !!password.value))

async function loadSavedKeys() {
  try {
    savedKeys.value = new Set(await invoke<string[]>('device_sync_saved_keys'))
  } catch {
    savedKeys.value = new Set()
  }
}

function setSaved(deviceId: string, saved: boolean) {
  const next = new Set(savedKeys.value)
  if (saved) next.add(deviceId)
  else next.delete(deviceId)
  savedKeys.value = next
}

async function forgetSaved() {
  const d = selectedDevice.value
  if (!d) return
  try {
    await invoke('device_sync_forget_key', { deviceId: d.deviceId })
    setSaved(d.deviceId, false)
    typeAnyway.value = false
    void focusPassword()
  } catch (e) {
    syncError.value = errorMessage(e, selectedName.value)
  }
}

function enterAnother() {
  typeAnyway.value = true
  void focusPassword()
}

async function focusPassword(select = false) {
  await nextTick()
  const input = passwordEl.value?.querySelector('input')
  input?.focus({ preventScroll: true })
  if (select) input?.select()
}

async function loadDevices() {
  if (loadingDevices.value) return
  loadingDevices.value = true
  devicesError.value = ''
  try {
    devices.value = await invoke<SyncDevice[]>('device_sync_list_devices')
    if (selectedId.value && !devices.value.some(d => d.deviceId === selectedId.value)) selectedId.value = null
    // Only one device: nothing to choose.
    if (!selectedId.value && devices.value.length === 1) {
      selectedId.value = devices.value[0].deviceId
      if (step.value === 'device') void focusPassword()
    }
  } catch (e) {
    devices.value = []
    devicesError.value = errorMessage(e)
  } finally {
    loadingDevices.value = false
    devicesLoaded.value = true
  }
}

function pick(d: SyncDevice) {
  if (selectedId.value !== d.deviceId) {
    selectedId.value = d.deviceId
    passwordError.value = false
    syncError.value = ''
    typeAnyway.value = false
  }
  void focusPassword()
}

function next() {
  if (canNext.value) step.value = 'options'
}

// Look again every few seconds while nobody is online (only while this dialog is open).
let stopPolling: (() => void) | null = null
function clearPolling() {
  stopPolling?.()
  stopPolling = null
}
watch(
  () => props.open && step.value === 'device' && devicesLoaded.value && !devices.value.length,
  (poll) => {
    clearPolling()
    if (poll) stopPolling = visibleInterval(() => void loadDevices(), EMPTY_POLL_MS)
  },
)

// ---- Step 2: categories ----
const categories = ref<SyncCategories>(defaultCategories())
const pickedCount = computed(() => selectedCategories(categories.value).length)
const allSelected = computed(() => pickedCount.value === SYNC_CATEGORY_KEYS.length)

function toggleAll() {
  const v = !allSelected.value
  for (const k of SYNC_CATEGORY_KEYS) categories.value[k] = v
}

function setGroup(items: readonly SyncCategory[], v: boolean) {
  for (const k of items) categories.value[k] = v
}

/** Carry the user's own SSH key files of VPS servers (machine-local setting, default on). */
const carrySshKeys = ref(true)
invoke<{ device_sync_carry_ssh_keys?: string }>('get_settings')
  .then(s => (carrySshKeys.value = carrySshKeysFrom(s)))
  .catch(() => {})
watch(carrySshKeys, (v) => {
  invoke('update_setting', { key: 'device_sync.carry_ssh_keys', value: v ? 'true' : 'false' }).catch(() => {})
})

// ---- Step 4: conflicts ----
/** The analysis waiting for "Apply" (dropped on cancel). */
const plan = ref<PlanSummary | null>(null)
const choices = ref<Record<string, SyncSide>>({})
const conflictGroups = computed(() => (plan.value ? conflictsByCategory(plan.value.conflicts) : []))
const chosen = computed(() => (plan.value ? choiceCounts(choices.value, plan.value.conflicts) : { a: 0, b: 0 }))
const planParts = computed(() => {
  if (!plan.value) return []
  const totals = planTotals(plan.value)
  return PLAN_COLUMNS.filter(c => c !== 'conflicts' && totals[c] > 0).map(c => `${totals[c]} ${t(`deviceSync.plan.columns.${c}`)}`)
})
const notSentList = computed(() => (plan.value?.notSent ?? []).map(sectionLabel).join(', '))

function choose(id: string, side: SyncSide) {
  choices.value = { ...choices.value, [id]: side }
}

function chooseAll(category: string, side: SyncSide) {
  if (plan.value) choices.value = chooseCategory(choices.value, plan.value.conflicts, category, side)
}

/** A project pick is being re-analysed. */
const matching = ref(false)

/** Apply a source project to `localId` (`''`: skip it) and analyse the pulled data again. */
async function pickProject(sourceKey: string, localId: string) {
  const current = plan.value
  if (!current || matching.value) return
  matching.value = true
  try {
    const summary = await invoke<PlanSummary>('device_sync_match_project', {
      planId: current.planId,
      sourceKey,
      localProjectId: localId || null,
    })
    plan.value = summary
    choices.value = carryChoices(choices.value, summary.conflicts)
  } catch (e) {
    // The analysis is gone (expired, or this machine could not be read again): start over.
    syncError.value = errorMessage(e, selectedName.value)
    plan.value = null
    step.value = 'options'
  } finally {
    matching.value = false
  }
}

/** Drop a pending analysis on the backend (cancel / close): nothing is written. */
function discardPlan() {
  const id = plan.value?.planId
  plan.value = null
  choices.value = {}
  if (id) void invoke('device_sync_discard', { planId: id }).catch(() => {})
}

// ---- Step 3/5/6: progress + report ----
const progress = ref<SyncProgress | null>(null)
const report = ref<SyncReport | null>(null)
const syncedSettings = ref(false)
const finishedAt = ref<Date | null>(null)
/** The device takes long to answer the connection: say so. */
const slowConnect = ref(false)
let slowTimer: ReturnType<typeof setTimeout> | null = null
let unlistenProgress: UnlistenFn | null = null

const percent = computed(() => progressPercent(progress.value))
const phaseIndex = computed(() => (progress.value ? SYNC_PHASES.indexOf(progress.value.phase) : 0))
const table = computed(() => (report.value ? compactReport(report.value) : { rows: [], columns: [], hidden: 0 }))
const totals = computed(() => (report.value ? reportTotals(report.value) : null))
const summaryParts = computed(() => {
  const s = totals.value
  if (!s) return []
  return REPORT_COLUMNS.filter(c => s[c] > 0).map(c => t(`deviceSync.result.total.${c}`, { n: s[c], name: selectedName.value }))
})
const relogin = computed(() => (report.value ? needsRelogin(report.value) : false))
const allWarningGroups = computed(() => (report.value ? groupWarnings(report.value.warnings) : []))
// Accounts already set up here are good news, listed outside the attention box.
const warningGroups = computed(() => allWarningGroups.value.filter(g => g.group !== 'ready'))
const readyGroup = computed(() => allWarningGroups.value.find(g => g.group === 'ready'))
const warningCount = computed(() => warningGroups.value.reduce((n, g) => n + g.items.length, 0))
const expanded = ref(new Set<SyncWarningGroup>())

function toggleGroup(group: SyncWarningGroup) {
  const next = new Set(expanded.value)
  if (next.has(group)) next.delete(group)
  else next.add(group)
  expanded.value = next
}

function visibleWarnings(group: SyncWarningGroup, items: SyncWarning[]) {
  return expanded.value.has(group) ? items : items.slice(0, WARNING_PREVIEW)
}

const GROUP_ICON = { problems: AlertTriangle, login: KeyRound, ready: Check, folders: FolderX, links: Link2Off, leftAlone: Info } as const

// Login for accounts the pull left signed out here (AWS profile, Azure, Cloudflare, Claude, Codex), keyed by `loginFor().key`.
// One AWS login covers every profile on the same sso-session.
const logins = ref<Record<string, 'running' | 'done' | string>>({})
// Claude: if the browser can't reach the CLI's localhost callback, the manual sign-in page
// (URL from the `claude_login_url` event) shows a code to paste here, as in Settings.
const claudeLoginUrl = ref<Record<string, string>>({})
const claudeLoginCode = ref<Record<string, string>>({})
// A failed code submit; the `claude auth login` keeps running, so the login stays `running`.
const claudeCodeError = ref<Record<string, string>>({})
let claudeUrlListener: Promise<UnlistenFn | null> | null = null
// Codex: waiting for browser OAuth; URL from `codex_login_url` event.
const codexLoginUrl = ref<Record<string, string>>({})
let codexUrlListener: Promise<UnlistenFn | null> | null = null
// Codex: device code from `codex_login_device` event.
interface CodexDeviceInfo { verificationUrl: string; userCode: string; expiresAt: string }
const codexDeviceInfo = ref<Record<string, CodexDeviceInfo>>({})
const codexDeviceSecsLeftMap = ref<Record<string, number | null>>({})
const codexDeviceCountdowns = new Map<string, ReturnType<typeof setInterval>>()
let codexDeviceListener: Promise<UnlistenFn | null> | null = null
// Attempt token per codex account key: only the latest attempt may write result/error/clear state.
const codexLoginAttempts = new Map<string, number>()

async function runLogin(w: SyncWarning) {
  const login = loginFor(w)
  if (!login || logins.value[login.key] === 'running') return
  logins.value = { ...logins.value, [login.key]: 'running' }
  const claudeId = w.code === 'claude_login_needed' ? w.params.id : ''
  const codexId = w.code === 'codex_login_needed' ? w.params.id : ''
  const codexKey = codexId ? `codex:${codexId}` : ''
  const myCodexAttempt = codexId ? (codexLoginAttempts.get(codexKey) ?? 0) + 1 : 0
  if (codexId) codexLoginAttempts.set(codexKey, myCodexAttempt)
  if (claudeId) {
    // One shared listener, registered before the login starts so its URL event isn't missed.
    claudeUrlListener ??= listen<{ accountId: string, url: string }>('claude_login_url', (e) => {
      claudeLoginUrl.value = { ...claudeLoginUrl.value, [e.payload.accountId]: e.payload.url }
    }).catch(() => null)
    await claudeUrlListener
  }
  if (codexId) {
    codexUrlListener ??= listen<{ accountId: string, url: string }>('codex_login_url', (e) => {
      codexLoginUrl.value = { ...codexLoginUrl.value, [e.payload.accountId]: e.payload.url }
    }).catch(() => null)
    await codexUrlListener
    codexDeviceListener ??= listen<{ accountId: string; verificationUrl: string; userCode: string; expiresAt: string }>(
      'codex_login_device', (e) => {
        const id = e.payload.accountId
        codexDeviceInfo.value = { ...codexDeviceInfo.value, [id]: { verificationUrl: e.payload.verificationUrl, userCode: e.payload.userCode, expiresAt: e.payload.expiresAt } }
        codexDeviceSecsLeftMap.value = { ...codexDeviceSecsLeftMap.value, [id]: codexDeviceSecsLeft(e.payload.expiresAt) }
        if (!codexDeviceCountdowns.has(id)) {
          codexDeviceCountdowns.set(id, setInterval(() => {
            codexDeviceSecsLeftMap.value = { ...codexDeviceSecsLeftMap.value, [id]: codexDeviceSecsLeft(codexDeviceInfo.value[id]?.expiresAt ?? null) }
          }, 1_000))
        }
      },
    ).catch(() => null)
    await codexDeviceListener
  }
  try {
    const result = await invoke<{ logged_in?: boolean, loggedIn?: boolean } | null>(login.command, login.args)
    // `cloudflare_login` returns the account (camelCase); a finished login without a session is not "done".
    const cloudflare = w.code === 'cloudflare_login_needed'
    const signedIn = cloudflare
      ? (result?.loggedIn ?? result?.logged_in) === true
      : !claudeId || result?.logged_in === true
    if (!codexId || codexLoginAttempts.get(codexKey) === myCodexAttempt) {
      logins.value = { ...logins.value, [login.key]: signedIn ? 'done' : t('deviceSync.login.notSignedIn') }
    }
  }
  catch (e) {
    const msg = String(e)
    if (!codexId || codexLoginAttempts.get(codexKey) === myCodexAttempt) {
      logins.value = { ...logins.value, [login.key]: msg.includes('cancelled') ? '' : msg || t('deviceSync.login.failed') }
    }
  }
  finally {
    if (claudeId) {
      for (const map of [claudeLoginUrl, claudeLoginCode, claudeCodeError]) {
        const next = { ...map.value }
        delete next[claudeId]
        map.value = next
      }
    }
    if (codexId && codexLoginAttempts.get(codexKey) === myCodexAttempt) {
      const next = { ...codexLoginUrl.value }
      delete next[codexId]
      codexLoginUrl.value = next
      clearCodexDeviceInfo(codexId)
    }
  }
}

function clearCodexDeviceInfo(id: string) {
  const timer = codexDeviceCountdowns.get(id)
  if (timer) { clearInterval(timer); codexDeviceCountdowns.delete(id) }
  const dNext = { ...codexDeviceInfo.value }
  delete dNext[id]
  codexDeviceInfo.value = dNext
  const sNext = { ...codexDeviceSecsLeftMap.value }
  delete sNext[id]
  codexDeviceSecsLeftMap.value = sNext
}

async function runCodexDeviceLogin(id: string) {
  const key = `codex:${id}`
  // Increment before cancel so runLogin's finally (which runs after cancel resolves)
  // sees a stale attempt number and skips its cleanup.
  const myAttempt = (codexLoginAttempts.get(key) ?? 0) + 1
  codexLoginAttempts.set(key, myAttempt)
  if (logins.value[key] === 'running') {
    // Cancel browser login then start device login
    void invoke('cancel_codex_account_login', { id }).catch(() => {})
  }
  logins.value = { ...logins.value, [key]: 'running' }
  codexDeviceListener ??= listen<{ accountId: string; verificationUrl: string; userCode: string; expiresAt: string }>(
    'codex_login_device', (e) => {
      const aid = e.payload.accountId
      codexDeviceInfo.value = { ...codexDeviceInfo.value, [aid]: { verificationUrl: e.payload.verificationUrl, userCode: e.payload.userCode, expiresAt: e.payload.expiresAt } }
      codexDeviceSecsLeftMap.value = { ...codexDeviceSecsLeftMap.value, [aid]: codexDeviceSecsLeft(e.payload.expiresAt) }
      if (!codexDeviceCountdowns.has(aid)) {
        codexDeviceCountdowns.set(aid, setInterval(() => {
          codexDeviceSecsLeftMap.value = { ...codexDeviceSecsLeftMap.value, [aid]: codexDeviceSecsLeft(codexDeviceInfo.value[aid]?.expiresAt ?? null) }
        }, 1_000))
      }
    },
  ).catch(() => null)
  await codexDeviceListener
  try {
    await invoke('login_codex_account', { id, method: 'device' })
    if (codexLoginAttempts.get(key) === myAttempt) {
      logins.value = { ...logins.value, [key]: 'done' }
    }
  } catch (e) {
    if (codexLoginAttempts.get(key) === myAttempt) {
      const msg = String(e)
      logins.value = { ...logins.value, [key]: msg.includes('cancelled') ? '' : msg || t('deviceSync.login.failed') }
    }
  } finally {
    if (codexLoginAttempts.get(key) === myAttempt) {
      clearCodexDeviceInfo(id)
      const urlNext = { ...codexLoginUrl.value }
      delete urlNext[id]
      codexLoginUrl.value = urlNext
    }
  }
}

async function submitClaudeCode(id: string) {
  const code = claudeLoginCode.value[id]?.trim()
  if (!code) return
  claudeCodeError.value = { ...claudeCodeError.value, [id]: '' }
  try {
    await invoke('submit_claude_login_code', { id, code })
    claudeLoginCode.value = { ...claudeLoginCode.value, [id]: '' }
  }
  catch (e) {
    claudeCodeError.value = { ...claudeCodeError.value, [id]: String(e) }
  }
}

function cancelClaudeLogin(id: string) {
  void invoke('cancel_claude_account_login', { id }).catch(() => {})
}

function cancelCodexLogin(id: string) {
  void invoke('cancel_codex_account_login', { id }).catch(() => {})
  clearCodexDeviceInfo(id)
}

function copyToClipboard(text: string) {
  void navigator.clipboard.writeText(text).catch(() => {})
}

/** Stop background logins started here (Claude + Codex), so Settings can start new ones. */
function cancelRunningLogins() {
  for (const [key, state] of Object.entries(logins.value)) {
    if (state !== 'running') continue
    if (key.startsWith('claude:')) cancelClaudeLogin(key.slice('claude:'.length))
    if (key.startsWith('codex:')) cancelCodexLogin(key.slice('codex:'.length))
  }
  const claudeL = claudeUrlListener
  claudeUrlListener = null
  void claudeL?.then(unlisten => unlisten?.())
  const codexL = codexUrlListener
  codexUrlListener = null
  void codexL?.then(unlisten => unlisten?.())
  const codexDL = codexDeviceListener
  codexDeviceListener = null
  void codexDL?.then(unlisten => unlisten?.())
}

function loginState(w: SyncWarning) {
  const login = loginFor(w)
  return login ? logins.value[login.key] : undefined
}

function loginError(w: SyncWarning) {
  const s = loginState(w)
  return s && s !== 'running' && s !== 'done' ? s : ''
}

/** Localised text of a report line; section / link kind params are translated too. */
function warningText(w: SyncWarning) {
  const params: Record<string, string> = { ...w.params }
  if (params.section) params.section = sectionLabel(params.section)
  if (params.kind) {
    const path = `deviceSync.linkKinds.${params.kind}`
    params.kind = te(path) ? t(path) : params.kind
  }
  const path = `deviceSync.warnings.${w.code}`
  return te(path) ? t(path, params) : (params.message ?? w.code)
}

/** Localised message for a known error code, else the backend text verbatim. */
function errorMessage(err: unknown, name = '') {
  const code = syncErrorCode(err)
  return code ? t(`deviceSync.errors.${code}`, { name }) : String(err)
}

function sectionLabel(key: string) {
  const path = `deviceSync.sections.${key}`
  return te(path) ? t(path) : key
}

function fmtMb(bytes: number) {
  return (bytes / 1_048_576).toLocaleString(undefined, { maximumFractionDigits: 1, minimumFractionDigits: 1 })
}

function clearSlow() {
  if (slowTimer) clearTimeout(slowTimer)
  slowTimer = null
  slowConnect.value = false
}

async function runSync() {
  const device = selectedDevice.value
  if (!device || !canNext.value || !pickedCount.value) return
  const name = selectedName.value
  passwordError.value = false
  syncError.value = ''
  expanded.value = new Set()
  discardPlan()
  progress.value = { phase: 'connecting', received: 0, total: 0 }
  step.value = 'running'
  clearSlow()
  slowTimer = setTimeout(() => (slowConnect.value = progress.value?.phase === 'connecting'), 10_000)
  const picked = { ...categories.value }
  const typed = useSaved.value ? '' : password.value
  const keep = remember.value
  try {
    unlistenProgress = await listen<SyncProgress>(DEVICE_SYNC_PROGRESS, (e) => {
      if (e.payload) progress.value = e.payload
      if (e.payload?.phase !== 'connecting') slowConnect.value = false
    })
  } catch {
    // Outside Tauri: progress just stays on "connecting".
  }
  try {
    const summary = await invoke<PlanSummary>('device_sync_analyze', {
      deviceId: device.deviceId,
      categories: { ...picked, skipPersonalSshKeys: picked.vpsServers && !carrySshKeys.value },
      password: typed || null,
      remember: keep,
      sourceAlias: device.alias,
    })
    password.value = ''
    if (typed) setSaved(device.deviceId, keep)
    typeAnyway.value = false
    plan.value = summary
    choices.value = initialChoices(summary.conflicts)
    // Conflicts / an ambiguous project need the user; otherwise the ticked categories were the
    // confirmation.
    if (needsReview(summary)) step.value = 'conflicts'
    else await applyPlan()
  } catch (e) {
    const code = syncErrorCode(e)
    syncError.value = errorMessage(e, name)
    // The remembered key no longer opens that device: it was forgotten, so type the password.
    if (code === 'saved_password_rejected' || code === 'password_required') setSaved(device.deviceId, false)
    const badPassword = code === 'wrong_password' || code === 'saved_password_rejected' || code === 'password_required'
    if (badPassword || isDeviceGone(code)) {
      // Back to the device step: fix the password, or pick a device that is still there.
      passwordError.value = badPassword
      step.value = 'device'
      if (passwordError.value) void focusPassword(true)
      else void loadDevices()
    } else {
      step.value = 'options'
    }
  } finally {
    clearSlow()
    unlistenProgress?.()
    unlistenProgress = null
  }
}

/**
 * "Apply" in the review step: projects left unresolved (several candidates, same name with other
 * repos, claimed twice) are confirmed first — their items keep their current local project and
 * their project settings are not applied. Never blocks the sync.
 */
async function confirmApply() {
  const open = plan.value ? unresolvedProjects(plan.value) : []
  if (open.length) {
    const ok = await confirm({
      title: t('deviceSync.projects.unresolvedTitle', { n: open.length }, open.length),
      message: t('deviceSync.projects.unresolvedMessage', {
        list: open.map(m => m.sourceName).join(', '),
        name: selectedName.value,
      }),
      confirmLabel: t('deviceSync.projects.applyAnyway'),
      cancelLabel: t('deviceSync.projects.goBack'),
      variant: 'primary',
    })
    if (!ok) return
  }
  await applyPlan()
}

/** Write the analysed plan with the chosen sides; nothing was written before this. */
async function applyPlan() {
  const current = plan.value
  if (!current) return
  const picked = { ...categories.value }
  step.value = 'applying'
  try {
    report.value = await invoke<SyncReport>('device_sync_apply', { planId: current.planId, choices: choices.value })
    plan.value = { ...current, planId: '' }
    syncedSettings.value = picked.settings
    finishedAt.value = new Date()
    undoResult.value = null
    step.value = 'result'
    store.refreshLastSync().catch(() => {})
    bumpSyncHistory()
    await refreshAfterSync(picked)
  } catch (e) {
    syncError.value = errorMessage(e, selectedName.value)
    // The analysis is gone (applied in part, or expired): start again from the options.
    plan.value = null
    step.value = 'options'
  }
}

// ---- Undo from the result ----
const undoResult = ref<UndoReport | null>(null)
const undoing = ref(false)
const undoError = ref('')

async function undoThisSync() {
  const id = report.value?.historyId
  if (!id || undoing.value) return
  undoing.value = true
  undoError.value = ''
  try {
    const r = await undoSync(id, selectedName.value)
    if (r) undoResult.value = r
  } catch (e) {
    undoError.value = errorMessage(e, selectedName.value)
  } finally {
    undoing.value = false
  }
}

function reset() {
  step.value = 'device'
  selectedId.value = null
  devicesError.value = ''
  devicesLoaded.value = false
  categories.value = defaultCategories()
  discardPlan()
  undoResult.value = null
  undoError.value = ''
  password.value = ''
  passwordError.value = false
  typeAnyway.value = false
  remember.value = true
  syncError.value = ''
  expanded.value = new Set()
  progress.value = null
  report.value = null
  cancelRunningLogins()
  logins.value = {}
  syncedSettings.value = false
  finishedAt.value = null
}

function close() {
  if (step.value === 'running' || step.value === 'applying') return
  discardPlan()
  emit('close')
}

// Settings (theme, language…) and screens that loaded before the sync: a reload picks it all up.
function reloadApp() {
  window.location.reload()
}

watch(
  () => props.open,
  (open) => {
    if (!open) {
      clearPolling()
      cancelRunningLogins()
      discardPlan()
      return
    }
    reset()
    void loadSavedKeys()
    void loadDevices()
  },
  { immediate: true },
)
onBeforeUnmount(() => {
  discardPlan()
  cancelRunningLogins()
  clearPolling()
  clearSlow()
  unlistenProgress?.()
  for (const [id] of codexDeviceCountdowns) clearCodexDeviceInfo(id)
})
</script>

<template>
  <Modal
    :open="open"
    :title="t('deviceSync.title')"
    :size="step === 'conflicts' ? 'lg' : 'md'"
    scroll-body
    :closable="step !== 'running' && step !== 'applying'"
    :dismiss-on-overlay="false"
    @close="close"
  >
    <!-- Step 1: pick a device + its master password -->
    <div v-if="step === 'device'" class="space-y-4 p-4">
      <div class="flex items-center gap-2">
        <p class="flex-1 text-meta text-muted-foreground">
          <span class="font-medium text-foreground">{{ t('deviceSync.stepOf', { n: 1, total: 2 }) }}</span>
          · {{ relayHost ? t('deviceSync.device.help', { host: relayHost }) : t('deviceSync.device.helpNoHost') }}
        </p>
        <Button
          variant="outline"
          size="icon-sm"
          :disabled="loadingDevices"
          :title="t('deviceSync.device.refresh')"
          :aria-label="t('deviceSync.device.refresh')"
          @click="loadDevices"
        >
          <RefreshCw class="h-3.5 w-3.5" :class="{ 'animate-spin': loadingDevices }" :stroke-width="1.75" />
        </Button>
      </div>

      <Banner v-if="devicesError" tone="destructive" live>{{ devicesError }}</Banner>

      <div v-if="!devicesLoaded" class="flex items-center justify-center gap-2 py-6 text-xs text-muted-foreground">
        <Loader2 class="h-3.5 w-3.5 animate-spin" :stroke-width="1.75" />
        {{ t('deviceSync.device.loading') }}
      </div>

      <!-- Nobody online: what the other machine needs -->
      <div v-else-if="!devices.length && !devicesError" class="flex flex-col items-center gap-3 py-4 text-center">
        <div class="flex h-12 w-12 items-center justify-center rounded-xl bg-muted">
          <WifiOff class="h-6 w-6 text-muted-foreground" :stroke-width="1.5" />
        </div>
        <p class="text-sm font-medium">{{ t('deviceSync.device.empty') }}</p>
        <div class="w-full max-w-xs space-y-1.5 rounded-lg border border-border/60 bg-muted/20 p-3 text-left">
          <p class="text-meta font-medium text-muted-foreground">{{ t('deviceSync.device.emptyCheck') }}</p>
          <p v-for="k in ['relay', 'remote', 'password']" :key="k" class="flex items-center gap-2 text-xs">
            <Circle class="h-3 w-3 shrink-0 text-muted-foreground" :stroke-width="1.75" />
            {{ t(`deviceSync.device.needs.${k}`, { host: relayHost }) }}
          </p>
        </div>
        <p class="flex items-center gap-1.5 text-meta text-muted-foreground">
          <Loader2 class="h-3 w-3 animate-spin" :stroke-width="1.75" />{{ t('deviceSync.device.polling') }}
        </p>
      </div>

      <template v-else-if="devices.length">
        <ul class="divide-y divide-border/50 rounded-lg border border-border/60" role="listbox">
          <li v-for="d in devices" :key="d.deviceId">
            <button
              type="button"
              role="option"
              :aria-selected="selectedId === d.deviceId"
              class="flex w-full items-center gap-3 px-3 py-2.5 text-left transition-colors cursor-pointer"
              :class="selectedId === d.deviceId ? 'bg-primary/15' : 'hover:bg-accent/50'"
              @click="pick(d)"
            >
              <Monitor class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
              <span class="min-w-0 flex-1">
                <span class="block truncate font-mono text-body font-medium">{{ labels[d.deviceId] }}</span>
                <span class="block text-meta text-muted-foreground">
                  {{ d.appVersion ? t('deviceSync.device.version', { version: d.appVersion }) : t('deviceSync.device.versionUnknown') }}
                </span>
              </span>
              <Check v-if="selectedId === d.deviceId" class="h-3.5 w-3.5 shrink-0 text-primary" :stroke-width="2" />
            </button>
          </li>
        </ul>

        <Banner v-if="syncError" tone="destructive" live>
          <span class="block font-medium">{{ t('deviceSync.options.failed', { name: selectedName }) }}</span>
          <span class="block">{{ syncError }}</span>
        </Banner>

        <section v-if="selectedDevice" ref="passwordEl" class="space-y-1.5">
          <label class="text-xs font-medium text-muted-foreground">
            {{ t('deviceSync.options.password') }} <span class="font-mono text-foreground">{{ selectedName }}</span>
          </label>
          <div v-if="useSaved" class="flex items-center gap-2 rounded-md border border-border/60 bg-muted/20 px-2.5 py-2">
            <KeyRound class="h-3.5 w-3.5 shrink-0 text-success" :stroke-width="1.75" />
            <span class="min-w-0 flex-1 text-xs">{{ t('deviceSync.saved.using') }}</span>
            <Button variant="ghost" size="xs" @click="enterAnother">{{ t('deviceSync.saved.enterAnother') }}</Button>
            <Button variant="ghost" size="xs" @click="forgetSaved">{{ t('deviceSync.saved.forget') }}</Button>
          </div>
          <template v-else>
            <Input
              v-model="password"
              type="password"
              autocomplete="off"
              :invalid="passwordError"
              @update:model-value="passwordError = false"
              @keydown.enter="next"
            />
            <Checkbox v-model="remember">
              <span class="block text-xs">{{ t('deviceSync.saved.remember') }}</span>
            </Checkbox>
          </template>
          <p class="text-meta text-muted-foreground">
            {{ useSaved ? t('deviceSync.saved.hint', { name: selectedName }) : t('deviceSync.options.passwordHint', { name: selectedName }) }}
          </p>
        </section>
      </template>
    </div>

    <!-- Step 2: what to take -->
    <div v-else-if="step === 'options'" class="space-y-3 p-4">
      <Banner v-if="syncError" tone="destructive" live>
        <span class="block font-medium">{{ t('deviceSync.options.failed', { name: selectedName }) }}</span>
        <span class="block">{{ syncError }}</span>
      </Banner>
      <div class="flex items-center gap-2">
        <p class="flex-1 text-meta text-muted-foreground">
          <span class="font-medium text-foreground">{{ t('deviceSync.stepOf', { n: 2, total: 2 }) }}</span>
          · {{ t('deviceSync.options.from', { name: selectedName }) }}
        </p>
        <button type="button" class="text-meta text-primary hover:underline cursor-pointer" @click="toggleAll">
          {{ allSelected ? t('deviceSync.options.selectNone') : t('deviceSync.options.selectAll') }}
        </button>
      </div>

      <div v-for="g in SYNC_GROUPS" :key="g.key" class="rounded-lg border border-border/60">
        <div class="flex items-center gap-2 border-b border-border/50 bg-muted/20 px-3 py-2">
          <Checkbox
            class="flex-1"
            :model-value="groupState(categories, g.items)"
            @update:model-value="setGroup(g.items, $event)"
          >
            <span class="block text-xs font-medium">{{ t(`deviceSync.groups.${g.key}`) }}</span>
          </Checkbox>
          <span class="text-2xs tabular-nums text-muted-foreground">
            {{ g.items.filter(k => categories[k]).length }}/{{ g.items.length }}
          </span>
        </div>
        <div class="grid grid-cols-2 gap-x-3 gap-y-2 px-3 py-2.5">
          <Checkbox v-for="k in g.items" :key="k" v-model="categories[k]" :title="t(`deviceSync.rules.${k}`)">
            <span class="block text-xs">{{ t(`deviceSync.sections.${k}`) }}</span>
            <span class="block truncate text-2xs text-muted-foreground">{{ t(`deviceSync.short.${k}`) }}</span>
          </Checkbox>
        </div>
      </div>

      <Checkbox v-if="categories.vpsServers" v-model="carrySshKeys" :title="t('deviceSync.options.carrySshKeysHint')">
        <span class="block text-xs">{{ t('deviceSync.options.carrySshKeys') }}</span>
        <span class="block text-2xs text-muted-foreground">{{ t('deviceSync.options.carrySshKeysHint') }}</span>
      </Checkbox>

      <p class="text-meta text-muted-foreground">{{ t('deviceSync.options.keepLocal', { name: selectedName }) }}</p>
    </div>

    <!-- Step 3: running -->
    <div v-else-if="step === 'running'" class="space-y-4 p-4">
      <p class="text-xs">{{ t('deviceSync.running.title', { n: pickedCount, name: selectedName }) }}</p>
      <div class="h-1.5 w-full overflow-hidden rounded-full bg-muted">
        <div class="h-full bg-primary transition-all" :style="{ width: `${percent}%` }" />
      </div>
      <ol class="space-y-1.5 text-xs">
        <li
          v-for="(phase, i) in SYNC_PHASES.slice(0, -1)"
          :key="phase"
          class="flex items-center gap-2"
          :class="i > phaseIndex ? 'text-muted-foreground' : ''"
        >
          <Check v-if="i < phaseIndex" class="h-3.5 w-3.5 text-success" :stroke-width="2" />
          <Loader2 v-else-if="i === phaseIndex" class="h-3.5 w-3.5 animate-spin text-primary" :stroke-width="1.75" />
          <span v-else class="h-3.5 w-3.5" />
          {{ t(`deviceSync.phases.${phase}`, { name: selectedName }) }}
          <span
            v-if="phase === 'downloading' && i === phaseIndex && progress && progress.total > 0"
            class="tabular-nums text-meta text-muted-foreground"
          >{{ t('deviceSync.running.size', { percent, received: fmtMb(progress.received), total: fmtMb(progress.total) }) }}</span>
        </li>
      </ol>
      <p v-if="slowConnect" class="text-meta text-warning">{{ t('deviceSync.running.slow', { name: selectedName }) }}</p>
      <p class="text-meta text-muted-foreground">{{ t('deviceSync.running.keepOpen') }}</p>
    </div>

    <!-- Step 4: conflicts (only when the analysis found some) -->
    <div v-else-if="step === 'conflicts' && plan" class="space-y-3 p-4">
      <div class="space-y-1">
        <p v-if="plan.conflicts.length" class="text-sm font-medium">{{ t('deviceSync.conflicts.title', { n: plan.conflicts.length }) }}</p>
        <p v-else class="text-sm font-medium">{{ t('deviceSync.projects.reviewTitle') }}</p>
        <p class="text-meta text-muted-foreground">{{ t('deviceSync.conflicts.help') }}</p>
        <p v-if="planParts.length" class="text-meta text-muted-foreground">
          {{ t('deviceSync.plan.title', { name: selectedName }) }}: {{ planParts.join(' · ') }}
        </p>
      </div>
      <Banner v-if="plan.firstSync" tone="info">{{ t('deviceSync.plan.firstSync', { name: selectedName }) }}</Banner>
      <Banner v-if="plan.notSent.length" tone="warning">{{ t('deviceSync.plan.notSent', { name: selectedName, list: notSentList }) }}</Banner>
      <SyncProjectMatches :plan="plan" :name="selectedName" :busy="matching" @pick="pickProject" />
      <section v-for="g in conflictGroups" :key="g.category" class="space-y-2">
        <div class="flex flex-wrap items-center gap-2">
          <h4 class="flex-1 text-xs font-medium">
            {{ sectionLabel(g.category) }} <span class="tabular-nums text-muted-foreground">· {{ g.items.length }}</span>
          </h4>
          <Button variant="outline" size="xs" @click="chooseAll(g.category, 'a')">
            {{ t('deviceSync.conflicts.allThere', { name: selectedName }) }}
          </Button>
          <Button variant="outline" size="xs" @click="chooseAll(g.category, 'b')">
            {{ t('deviceSync.conflicts.allHere') }}
          </Button>
        </div>
        <SyncConflictCard
          v-for="c in g.items"
          :key="c.id"
          :conflict="c"
          :choice="choices[c.id] ?? 'b'"
          :name="selectedName"
          @choose="choose(c.id, $event)"
        />
      </section>
    </div>

    <!-- Step 5: applying -->
    <div v-else-if="step === 'applying'" class="flex items-center gap-2 p-4 text-xs">
      <Loader2 class="h-3.5 w-3.5 animate-spin text-primary" :stroke-width="1.75" />
      {{ t('deviceSync.running.applying') }}
    </div>

    <!-- Step 4: report -->
    <div v-else-if="report" class="space-y-3 p-4">
      <Banner tone="success">
        {{ t('deviceSync.result.done', { name: selectedName, time: finishedAt?.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) ?? '' }) }}
      </Banner>
      <p v-if="summaryParts.length" class="text-sm font-medium">{{ summaryParts.join(' · ') }}</p>
      <Banner v-if="plan?.notSent.length" tone="warning">{{ t('deviceSync.plan.notSent', { name: selectedName, list: notSentList }) }}</Banner>
      <Banner v-if="undoError" tone="destructive" live>{{ undoError }}</Banner>
      <Banner v-if="undoResult" tone="info" live>
        <span class="block">{{ t('deviceSync.undo.done', { restored: undoResult.restored, removed: undoResult.removed }) }}</span>
        <span v-if="undoResult.skipped" class="block">{{ t('deviceSync.undo.skipped', { n: undoResult.skipped }) }}</span>
        <span v-if="undoResult.partial" class="block">{{ t('deviceSync.undo.partial', { n: undoResult.partial }) }}</span>
        <span v-for="(w, i) in undoResult.warnings" :key="i" class="block text-meta">{{ warningText(w) }}</span>
      </Banner>

      <template v-if="table.rows.length">
        <table class="w-full text-xs">
          <thead class="text-2xs uppercase tracking-wider text-muted-foreground">
            <tr>
              <th class="py-1 text-left font-medium" />
              <th v-for="c in table.columns" :key="c" class="text-right font-medium">{{ t(`deviceSync.result.${c}`, { name: selectedName }) }}</th>
            </tr>
          </thead>
          <tbody class="tabular-nums">
            <tr v-for="row in table.rows" :key="row.key">
              <td class="py-0.5 text-muted-foreground">{{ sectionLabel(row.key) }}</td>
              <td
                v-for="c in table.columns"
                :key="c"
                class="text-right"
                :class="!row.counts[c] ? 'text-subtle-foreground' : c === 'deleted' ? 'text-destructive' : c === 'skipped' ? 'text-muted-foreground' : ''"
              >{{ row.counts[c] || '–' }}</td>
            </tr>
          </tbody>
        </table>
        <p v-if="table.hidden" class="text-meta text-subtle-foreground">{{ t('deviceSync.result.hidden', { n: table.hidden }) }}</p>
      </template>
      <p v-else class="text-meta text-muted-foreground">{{ t('deviceSync.plan.nothing') }}</p>

      <section v-if="readyGroup" class="space-y-1 rounded-md border border-border bg-muted/30 p-2.5">
        <p class="flex items-center gap-1.5 text-meta font-medium text-muted-foreground">
          <Check class="h-3 w-3 shrink-0 text-success" :stroke-width="2" />
          {{ t('deviceSync.warningGroups.ready', { n: readyGroup.items.length }) }}
        </p>
        <ul class="space-y-0.5 pl-[18px] text-meta">
          <li v-for="(w, i) in readyGroup.items" :key="i" class="break-words">{{ warningText(w) }}</li>
        </ul>
      </section>
      <div v-if="warningGroups.length" class="space-y-2 rounded-md border border-warning/30 bg-warning/10 p-2.5">
        <p class="flex items-center gap-1.5 text-meta font-medium">
          <AlertTriangle class="h-3.5 w-3.5 text-warning" :stroke-width="2" />{{ t('deviceSync.result.attention', { n: warningCount }) }}
        </p>
        <section v-for="g in warningGroups" :key="g.group" class="space-y-1">
          <p class="flex items-center gap-1.5 text-meta font-medium text-muted-foreground">
            <component :is="GROUP_ICON[g.group]" class="h-3 w-3 shrink-0" :stroke-width="1.75" />
            {{ t(`deviceSync.warningGroups.${g.group}`, { n: g.items.length }) }}
          </p>
          <ul class="space-y-0.5 pl-[18px] text-meta">
            <li v-for="(w, i) in visibleWarnings(g.group, g.items)" :key="i" class="break-words">
              <template v-if="loginFor(w)">
                <div class="flex items-center gap-2">
                  <span class="min-w-0 flex-1">{{ warningText(w) }}</span>
                  <span v-if="loginState(w) === 'done'" class="flex items-center gap-1 text-success">
                    <Check class="h-3 w-3" :stroke-width="2" />{{ t('deviceSync.login.done') }}
                  </span>
                  <Button
                    v-else
                    variant="outline"
                    size="xs"
                    :disabled="loginState(w) === 'running'"
                    @click="runLogin(w)"
                  >
                    <Loader2 v-if="loginState(w) === 'running'" class="h-3 w-3 animate-spin" />
                    {{ t('deviceSync.login.action') }}
                  </Button>
                </div>
                <div
                  v-if="w.code === 'claude_login_needed' && loginState(w) === 'running'"
                  class="mt-1 space-y-1.5 rounded-md border border-border bg-muted/40 p-2"
                >
                  <div class="flex items-center gap-2">
                    <span class="min-w-0 flex-1 text-muted-foreground">{{ t('settings.claude.loginWaitingHint') }}</span>
                    <Button variant="ghost" size="xs" @click="cancelClaudeLogin(w.params.id)">{{ t('deviceSync.actions.cancel') }}</Button>
                  </div>
                  <template v-if="claudeLoginUrl[w.params.id]">
                    <button
                      type="button"
                      class="text-primary hover:underline cursor-pointer"
                      @click="openUrl(claudeLoginUrl[w.params.id]).catch(() => {})"
                    >
                      {{ t('settings.claude.loginManualLink') }}
                    </button>
                    <div class="flex items-center gap-1.5">
                      <Input
                        v-model="claudeLoginCode[w.params.id]"
                        size="xs"
                        class="flex-1"
                        :placeholder="t('settings.claude.loginCodePlaceholder')"
                        @keyup.enter="submitClaudeCode(w.params.id)"
                      />
                      <Button
                        variant="outline"
                        size="xs"
                        :disabled="!claudeLoginCode[w.params.id]?.trim()"
                        @click="submitClaudeCode(w.params.id)"
                      >
                        {{ t('settings.claude.loginSubmitCode') }}
                      </Button>
                    </div>
                    <p v-if="claudeCodeError[w.params.id]" class="text-destructive">{{ claudeCodeError[w.params.id] }}</p>
                  </template>
                </div>
                <div
                  v-if="w.code === 'codex_login_needed' && loginState(w) === 'running'"
                  class="mt-1 space-y-1.5 rounded-md border border-border bg-muted/40 p-2"
                >
                  <div class="flex items-center gap-2">
                    <span class="min-w-0 flex-1 text-muted-foreground">{{ codexDeviceInfo[w.params.id] ? t('settings.codex.loginDeviceHint') : t('settings.codex.loginWaitingHint') }}</span>
                    <Button v-if="!codexDeviceInfo[w.params.id]" variant="ghost" size="xs" @click="runCodexDeviceLogin(w.params.id)">{{ t('settings.codex.loginSwitchToDevice') }}</Button>
                    <Button variant="ghost" size="xs" @click="cancelCodexLogin(w.params.id)">{{ t('deviceSync.actions.cancel') }}</Button>
                  </div>
                  <template v-if="codexDeviceInfo[w.params.id]">
                    <div class="rounded-md border border-border bg-muted/50 p-2 space-y-1.5">
                      <div class="flex items-center gap-2">
                        <a :href="codexDeviceInfo[w.params.id].verificationUrl" target="_blank" class="text-xs font-mono text-primary underline break-all">{{ codexDeviceInfo[w.params.id].verificationUrl }}</a>
                        <button class="shrink-0 text-muted-foreground hover:text-foreground" @click="copyToClipboard(codexDeviceInfo[w.params.id].verificationUrl)"><Copy class="h-3 w-3" /></button>
                      </div>
                      <div class="flex items-center gap-2">
                        <span class="font-mono font-bold tracking-widest">{{ codexDeviceInfo[w.params.id].userCode }}</span>
                        <button class="shrink-0 text-muted-foreground hover:text-foreground" @click="copyToClipboard(codexDeviceInfo[w.params.id].userCode)"><Copy class="h-3 w-3" /></button>
                        <span v-if="codexDeviceSecsLeftMap[w.params.id] !== null" class="ml-auto text-2xs text-muted-foreground tabular-nums">{{ formatSecsAsMMSS(codexDeviceSecsLeftMap[w.params.id]!) }}</span>
                      </div>
                    </div>
                  </template>
                  <button
                    v-else-if="codexLoginUrl[w.params.id]"
                    type="button"
                    class="text-primary hover:underline cursor-pointer"
                    @click="openUrl(codexLoginUrl[w.params.id]).catch(() => {})"
                  >
                    {{ t('settings.codex.loginManualLink') }}
                  </button>
                </div>
                <p v-if="loginError(w)" class="text-destructive">{{ loginError(w) }} {{ t('deviceSync.login.settingsHint') }}</p>
              </template>
              <template v-else>{{ warningText(w) }}</template>
            </li>
          </ul>
          <button
            v-if="g.items.length > WARNING_PREVIEW"
            type="button"
            class="pl-[18px] text-meta text-primary hover:underline cursor-pointer"
            @click="toggleGroup(g.group)"
          >
            {{ expanded.has(g.group) ? t('deviceSync.result.showLess') : t('deviceSync.result.showMore', { n: g.items.length - WARNING_PREVIEW }) }}
          </button>
        </section>
      </div>
      <p v-if="relogin" class="text-meta text-muted-foreground">{{ t('deviceSync.result.reloginHint') }}</p>
      <p v-if="syncedSettings" class="text-meta text-muted-foreground">{{ t('deviceSync.result.reloadHint') }}</p>
    </div>

    <template #footer>
      <template v-if="step === 'device'">
        <Button variant="ghost" size="sm" @click="close">{{ t('deviceSync.actions.cancel') }}</Button>
        <Button size="sm" :disabled="!canNext" @click="next">{{ t('deviceSync.actions.next') }}</Button>
      </template>
      <template v-else-if="step === 'options'">
        <Button variant="ghost" size="sm" class="mr-auto" @click="step = 'device'">{{ t('deviceSync.actions.back') }}</Button>
        <Button variant="ghost" size="sm" @click="close">{{ t('deviceSync.actions.cancel') }}</Button>
        <Button size="sm" :disabled="!pickedCount" @click="runSync">
          <ArrowDownToLine class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('deviceSync.actions.syncN', { n: pickedCount, name: selectedName }) }}
        </Button>
      </template>
      <template v-else-if="step === 'running' || step === 'applying'">
        <Button size="sm" disabled>
          <Loader2 class="h-3.5 w-3.5 animate-spin" :stroke-width="1.75" />
          {{ t('deviceSync.actions.syncing') }}
        </Button>
      </template>
      <template v-else-if="step === 'conflicts'">
        <Button variant="ghost" size="sm" @click="close">{{ t('deviceSync.actions.cancel') }}</Button>
        <Button size="sm" :disabled="matching" @click="confirmApply">
          <Check class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ plan?.conflicts.length ? t('deviceSync.actions.applyChoices', { a: chosen.a, b: chosen.b, name: selectedName }) : t('deviceSync.actions.apply') }}
        </Button>
      </template>
      <template v-else-if="report?.historyId && !undoResult">
        <Button variant="outline" size="sm" class="mr-auto" :disabled="undoing" @click="undoThisSync">
          <Loader2 v-if="undoing" class="h-3.5 w-3.5 animate-spin" :stroke-width="1.75" />
          <Undo2 v-else class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('deviceSync.actions.undo') }}
        </Button>
        <Button v-if="syncedSettings" variant="ghost" size="sm" @click="close">{{ t('deviceSync.actions.close') }}</Button>
        <Button v-if="syncedSettings" size="sm" @click="reloadApp">
          <RotateCcw class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('deviceSync.actions.reload') }}
        </Button>
        <Button v-else size="sm" @click="close">{{ t('deviceSync.actions.close') }}</Button>
      </template>
      <template v-else-if="syncedSettings">
        <Button variant="ghost" size="sm" @click="close">{{ t('deviceSync.actions.close') }}</Button>
        <Button size="sm" @click="reloadApp">
          <RotateCcw class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('deviceSync.actions.reload') }}
        </Button>
      </template>
      <template v-else>
        <Button size="sm" @click="close">{{ t('deviceSync.actions.close') }}</Button>
      </template>
    </template>
  </Modal>
</template>
