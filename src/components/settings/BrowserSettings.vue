<script setup lang="ts">
// Settings → Browser: the shared Devdy Browser every agent's Playwright MCP
// attaches to (docs/devdy-browser-plan.md §4.5–4.6). What it is and the trust
// it implies, the machine-local opt-in, live status + Open / Restart / Stop,
// the pinned executable, behavior switches, restored tabs and Reset profile.
// Settings apply at once (`update_setting`), like every switch in Settings.
import { computed, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronDown, Eye, Globe, Loader2, Play, RotateCw, Square, Trash2, X } from 'lucide-vue-next'
import { Banner, Button, Card, DropdownItem, DropdownMenu, Input, StatusBadge, ToggleSwitch } from '@/components/ui'
import BrowserSettingRow from './BrowserSettingRow.vue'
import { invoke } from '@/lib/tauri'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { useAppSettingsStore } from '@/stores/appSettings'
import { useDevdyBrowserStore } from '@/stores/devdyBrowser'
import {
  browserSettingsOf,
  executableLabel,
  familyName,
  isFamilySwitch,
  isLive,
  isOn,
  parseMinutes,
  type BrowserExecutable,
  type BrowserSettingKey,
} from '@/lib/devdyBrowser'

const { t } = useI18n()
const { confirm } = useConfirm()
const { toast } = useToast()
const appSettings = useAppSettingsStore()
const browser = useDevdyBrowserStore()

/** Local copy of the browser_* settings, written optimistically. */
const form = ref(browserSettingsOf(appSettings.settings))
watch(() => appSettings.settings, (s) => { form.value = browserSettingsOf(s) })

const enabled = computed(() => isOn(form.value.browser_enabled))
const status = computed(() => browser.status)
const state = computed(() => status.value?.state ?? 'stopped')
const live = computed(() => isLive(state.value))

/** The "what is this" card: open on first visit (not enabled yet), on demand after. */
const showAbout = ref(!enabled.value)

/** The one action running; actions lock each other out. */
const pending = ref<'open' | 'restart' | 'stop' | 'show' | 'reset' | 'closeTabs' | 'executable' | null>(null)
const savingKey = ref<BrowserSettingKey | null>(null)
const actionError = ref<string | null>(null)

onMounted(async () => {
  await Promise.all([appSettings.ensureLoaded().catch(() => {}), browser.ensureListening()])
  form.value = browserSettingsOf(appSettings.settings)
  showAbout.value = !enabled.value
})

async function save(key: BrowserSettingKey, value: string) {
  const before = form.value[key]
  form.value = { ...form.value, [key]: value }
  savingKey.value = key
  actionError.value = null
  try {
    await browser.setSetting(key, value)
  } catch (e) {
    form.value = { ...form.value, [key]: before }
    actionError.value = String(e)
  } finally {
    if (savingKey.value === key) savingKey.value = null
  }
}

function toggle(key: BrowserSettingKey) {
  void save(key, isOn(form.value[key]) ? 'false' : 'true')
}

async function run(kind: NonNullable<typeof pending.value>, cmd: string, args?: Record<string, unknown>): Promise<boolean> {
  pending.value = kind
  actionError.value = null
  try {
    await invoke(cmd, args)
    await browser.refresh()
    return true
  } catch (e) {
    actionError.value = String(e)
    return false
  } finally {
    pending.value = null
    // A restart with `headless` saved browser_headless on the backend: keep the toggle in step (even if the launch failed).
    if (cmd === 'browser_restart' && args && 'headless' in args) await appSettings.refresh().catch(() => {})
  }
}

// ── Minutes fields: saved on change (blur / Enter) when valid ──
const minuteErrors = ref<Partial<Record<BrowserSettingKey, boolean>>>({})
function saveMinutes(key: 'browser_close_tabs_after_minutes' | 'browser_idle_close_minutes', raw: string | number) {
  const value = parseMinutes(raw)
  minuteErrors.value = { ...minuteErrors.value, [key]: value === null }
  if (value !== null && value !== form.value[key]) void save(key, value)
}

// ── Executable ──
const executables = ref<BrowserExecutable[] | null>(null)
const detecting = ref(false)
const pinned = computed<BrowserExecutable | undefined>(() => {
  if (status.value?.executable) return status.value.executable
  const path = form.value.browser_executable
  return path ? { family: form.value.browser_family as BrowserExecutable['family'], path } : undefined
})

async function onExecutableMenu(open: boolean) {
  if (!open || detecting.value) return
  detecting.value = true
  try {
    executables.value = await invoke<BrowserExecutable[]>('browser_detect_executables')
  } catch (e) {
    executables.value = []
    actionError.value = String(e)
  } finally {
    detecting.value = false
  }
}

async function pickExecutable(exe: BrowserExecutable) {
  if (exe.path === pinned.value?.path) return
  const from = pinned.value?.family ?? form.value.browser_family
  if (isFamilySwitch(from, exe)) {
    const ok = await confirm({
      title: t('devdyBrowser.settings.switchFamilyTitle'),
      message: t('devdyBrowser.settings.switchFamilyMessage', { from: familyName(from), to: familyName(exe.family) }),
      confirmLabel: t('devdyBrowser.settings.switchFamilyConfirm'),
      variant: 'primary',
    })
    if (!ok) return
  }
  if (await run('executable', 'browser_set_executable', { path: exe.path })) {
    await appSettings.refresh().catch(() => {})
  }
}

// ── Profile ──
async function resetProfile() {
  const ok = await confirm({
    title: t('devdyBrowser.settings.resetTitle'),
    message: t('devdyBrowser.settings.resetMessage', {
      browser: executableLabel(pinned.value) || t('devdyBrowser.settings.title'),
    }),
    confirmLabel: t('devdyBrowser.settings.resetConfirm'),
  })
  if (!ok) return
  if (await run('reset', 'browser_reset_profile')) toast.success(t('devdyBrowser.settings.resetDone'))
}

const restoredTabs = computed(() => status.value?.restoredTabs ?? [])
</script>

<template>
  <div class="space-y-4" data-settings-card="browser">
    <!-- What it is: shared identity, local profile, per-server opt-out -->
    <Card v-if="showAbout" body-class="p-4 space-y-2">
      <template #header>
        <Globe class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
        <span class="flex-1 text-xs font-semibold">{{ t('devdyBrowser.settings.about.title') }}</span>
        <Button
          v-if="enabled"
          variant="ghost"
          size="icon-xs"
          :title="t('common.close')"
          :aria-label="t('common.close')"
          @click="showAbout = false"
        >
          <X class="h-3 w-3" :stroke-width="2" />
        </Button>
      </template>
      <p class="text-meta text-muted-foreground">{{ t('devdyBrowser.settings.about.shared') }}</p>
      <p class="text-meta text-foreground">{{ t('devdyBrowser.settings.about.logins') }}</p>
      <p class="text-meta text-muted-foreground">{{ t('devdyBrowser.settings.about.local') }}</p>
      <p class="text-meta text-muted-foreground">{{ t('devdyBrowser.settings.about.optOut') }}</p>
    </Card>

    <Card body-class="p-4 space-y-3">
      <template #header>
        <Globe class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
        <span class="flex-1 text-xs font-semibold">{{ t('devdyBrowser.settings.title') }}</span>
        <button
          v-if="!showAbout"
          type="button"
          class="cursor-pointer text-meta text-primary hover:underline"
          @click="showAbout = true"
        >
          {{ t('devdyBrowser.settings.about.title') }}
        </button>
      </template>

      <BrowserSettingRow :title="t('devdyBrowser.settings.enabled')" :hint="t('devdyBrowser.settings.enabledHint')">
        <ToggleSwitch
          size="md"
          :checked="enabled"
          :loading="savingKey === 'browser_enabled'"
          :label="t('devdyBrowser.settings.enabled')"
          @toggle="toggle('browser_enabled')"
        />
      </BrowserSettingRow>

      <Banner v-if="browser.loadError" tone="destructive">
        {{ t('devdyBrowser.settings.loadFailed', { error: browser.loadError }) }}
      </Banner>

      <!-- Status + process actions -->
      <BrowserSettingRow
        :title="t('devdyBrowser.settings.status')"
        :hint="status?.pid ? t('devdyBrowser.settings.statusHint', { pid: status.pid }) : undefined"
      >
        <StatusBadge :status="state" />
        <span v-if="status?.headless && live" class="text-meta text-muted-foreground">
          {{ t('devdyBrowser.settings.headlessTag') }}
        </span>
        <template #below>
          <div class="flex flex-wrap items-center gap-1.5">
            <Button variant="outline" size="xs" :disabled="!!pending || !enabled" @click="run('open', 'browser_open')">
              <Loader2 v-if="pending === 'open'" class="h-3 w-3 animate-spin" :stroke-width="2" />
              <Play v-else class="h-3 w-3" :stroke-width="2" />
              {{ t('devdyBrowser.settings.open') }}
            </Button>
            <Button
              variant="outline"
              size="xs"
              :disabled="!!pending || !live"
              @click="run('restart', 'browser_restart', {})"
            >
              <Loader2 v-if="pending === 'restart'" class="h-3 w-3 animate-spin" :stroke-width="2" />
              <RotateCw v-else class="h-3 w-3" :stroke-width="2" />
              {{ t('devdyBrowser.settings.restart') }}
            </Button>
            <Button variant="outline" size="xs" :disabled="!!pending || !live" @click="run('stop', 'browser_stop')">
              <Loader2 v-if="pending === 'stop'" class="h-3 w-3 animate-spin" :stroke-width="2" />
              <Square v-else class="h-3 w-3" :stroke-width="2" />
              {{ t('devdyBrowser.settings.stop') }}
            </Button>
            <Button
              v-if="status?.headless && live"
              variant="outline"
              size="xs"
              :disabled="!!pending"
              :title="t('devdyBrowser.settings.showBrowserHint')"
              @click="run('show', 'browser_restart', { headless: false })"
            >
              <Loader2 v-if="pending === 'show'" class="h-3 w-3 animate-spin" :stroke-width="2" />
              <Eye v-else class="h-3 w-3" :stroke-width="2" />
              {{ t('devdyBrowser.settings.showBrowser') }}
            </Button>
          </div>
        </template>
      </BrowserSettingRow>

      <Banner v-if="state === 'unavailable'" tone="warning">
        {{ status?.reason
          ? t('devdyBrowser.settings.unavailable', { reason: status.reason })
          : t('devdyBrowser.settings.unavailableNoReason') }}
      </Banner>
      <Banner v-if="actionError" tone="destructive" live>
        {{ actionError }}
        <template #actions>
          <Button
            variant="ghost"
            size="icon-xs"
            :title="t('common.close')"
            :aria-label="t('common.close')"
            @click="actionError = null"
          >
            <X class="h-3 w-3" :stroke-width="2" />
          </Button>
        </template>
      </Banner>

      <!-- Pinned executable -->
      <BrowserSettingRow
        :title="t('devdyBrowser.settings.executable')"
        :hint="pinned ? executableLabel(pinned) : t('devdyBrowser.settings.executableAuto')"
      >
        <DropdownMenu align="right" @update:open="onExecutableMenu">
          <template #trigger>
            <Button variant="outline" size="xs" :disabled="!!pending">
              <Loader2 v-if="pending === 'executable'" class="h-3 w-3 animate-spin" :stroke-width="2" />
              {{ t('devdyBrowser.settings.change') }}
              <ChevronDown class="h-3 w-3" :stroke-width="2" />
            </Button>
          </template>
          <DropdownItem v-if="detecting" disabled>
            <Loader2 class="animate-spin" :stroke-width="1.75" />
            {{ t('devdyBrowser.settings.detecting') }}
          </DropdownItem>
          <DropdownItem v-else-if="!executables?.length" disabled>
            {{ t('devdyBrowser.settings.noExecutables') }}
          </DropdownItem>
          <DropdownItem
            v-for="exe in detecting ? [] : (executables ?? [])"
            :key="exe.path"
            :variant="exe.path === pinned?.path ? 'primary' : 'default'"
            :title="exe.path"
            @click="pickExecutable(exe)"
          >
            <span class="flex min-w-0 flex-col">
              <span>{{ executableLabel(exe) }}</span>
              <span class="max-w-72 truncate font-mono text-caption text-muted-foreground">{{ exe.path }}</span>
            </span>
          </DropdownItem>
        </DropdownMenu>
        <template v-if="pinned" #below>
          <p class="truncate font-mono text-caption text-subtle-foreground" :title="pinned.path">{{ pinned.path }}</p>
        </template>
      </BrowserSettingRow>
    </Card>

    <!-- Behavior -->
    <Card body-class="p-4 space-y-3">
      <template #header>
        <span class="text-xs font-semibold">{{ t('devdyBrowser.settings.behavior') }}</span>
      </template>

      <BrowserSettingRow :title="t('devdyBrowser.settings.tabIsolation')" :hint="t('devdyBrowser.settings.tabIsolationHint')">
        <ToggleSwitch
          size="md"
          :checked="isOn(form.browser_tab_isolation)"
          :loading="savingKey === 'browser_tab_isolation'"
          :label="t('devdyBrowser.settings.tabIsolation')"
          @toggle="toggle('browser_tab_isolation')"
        />
        <template v-if="!isOn(form.browser_tab_isolation)" #below>
          <Banner tone="warning">{{ t('devdyBrowser.settings.tabIsolationOff') }}</Banner>
        </template>
      </BrowserSettingRow>

      <BrowserSettingRow :title="t('devdyBrowser.settings.stealFocus')" :hint="t('devdyBrowser.settings.stealFocusHint')">
        <ToggleSwitch
          size="md"
          :checked="isOn(form.browser_steal_focus)"
          :loading="savingKey === 'browser_steal_focus'"
          :label="t('devdyBrowser.settings.stealFocus')"
          @toggle="toggle('browser_steal_focus')"
        />
      </BrowserSettingRow>

      <BrowserSettingRow :title="t('devdyBrowser.settings.headless')" :hint="t('devdyBrowser.settings.headlessHint')">
        <ToggleSwitch
          size="md"
          :checked="isOn(form.browser_headless)"
          :loading="savingKey === 'browser_headless'"
          :label="t('devdyBrowser.settings.headless')"
          @toggle="toggle('browser_headless')"
        />
      </BrowserSettingRow>

      <BrowserSettingRow :title="t('devdyBrowser.settings.keepOnQuit')" :hint="t('devdyBrowser.settings.keepOnQuitHint')">
        <ToggleSwitch
          size="md"
          :checked="isOn(form.browser_keep_on_quit)"
          :loading="savingKey === 'browser_keep_on_quit'"
          :label="t('devdyBrowser.settings.keepOnQuit')"
          @toggle="toggle('browser_keep_on_quit')"
        />
      </BrowserSettingRow>

      <BrowserSettingRow
        v-for="key in (['browser_close_tabs_after_minutes', 'browser_idle_close_minutes'] as const)"
        :key="key"
        :title="t(key === 'browser_idle_close_minutes' ? 'devdyBrowser.settings.idleClose' : 'devdyBrowser.settings.closeTabsAfter')"
        :hint="t(key === 'browser_idle_close_minutes' ? 'devdyBrowser.settings.idleCloseHint' : 'devdyBrowser.settings.closeTabsAfterHint')"
      >
        <Input
          :model-value="form[key]"
          type="number"
          min="0"
          step="1"
          inputmode="numeric"
          size="xs"
          class="w-20 text-right"
          :invalid="!!minuteErrors[key]"
          :aria-label="t(key === 'browser_idle_close_minutes' ? 'devdyBrowser.settings.idleClose' : 'devdyBrowser.settings.closeTabsAfter')"
          @change="saveMinutes(key, ($event.target as HTMLInputElement).value)"
        />
        <span class="text-meta text-muted-foreground">{{ t('devdyBrowser.settings.minutes') }}</span>
        <template v-if="minuteErrors[key]" #below>
          <p class="text-meta text-destructive">{{ t('devdyBrowser.settings.invalidMinutes') }}</p>
        </template>
      </BrowserSettingRow>
    </Card>

    <!-- Restored tabs (unowned, display only) -->
    <Card v-if="restoredTabs.length" body-class="p-4 space-y-2">
      <template #header>
        <span class="flex-1 text-xs font-semibold">{{ t('devdyBrowser.settings.restoredTabs') }}</span>
        <Button variant="outline" size="xs" :disabled="!!pending" @click="run('closeTabs', 'browser_close_restored_tabs')">
          <Loader2 v-if="pending === 'closeTabs'" class="h-3 w-3 animate-spin" :stroke-width="2" />
          {{ t('devdyBrowser.settings.closeAll') }}
        </Button>
      </template>
      <p class="text-meta text-muted-foreground">{{ t('devdyBrowser.settings.restoredTabsHint') }}</p>
      <ul class="divide-y divide-border/50">
        <li v-for="tab in restoredTabs" :key="tab.targetId" class="min-w-0 py-1.5">
          <p class="truncate text-xs">{{ tab.title || t('devdyBrowser.settings.untitled') }}</p>
          <p class="truncate font-mono text-caption text-subtle-foreground" :title="tab.url">{{ tab.url }}</p>
        </li>
      </ul>
    </Card>

    <!-- Profile -->
    <Card body-class="p-4">
      <template #header>
        <span class="text-xs font-semibold">{{ t('devdyBrowser.settings.danger') }}</span>
      </template>
      <BrowserSettingRow :title="t('devdyBrowser.settings.resetProfile')" :hint="t('devdyBrowser.settings.resetProfileHint')">
        <Button variant="destructive" size="xs" :disabled="!!pending" @click="resetProfile">
          <Loader2 v-if="pending === 'reset'" class="h-3 w-3 animate-spin" :stroke-width="2" />
          <Trash2 v-else class="h-3 w-3" :stroke-width="2" />
          {{ t('devdyBrowser.settings.resetConfirm') }}
        </Button>
      </BrowserSettingRow>
    </Card>
  </div>
</template>
