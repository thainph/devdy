<script setup lang="ts">
/**
 * GitHub Mentions pane for the Remote Control desktop layout (T4):
 * GithubMentionsView over the Host's mention cache instead of Tauri. Same
 * header (count, search, refresh, the "Filter & display" modal), the Needs
 * reply / FYI / Done tabs, grouping, keyboard and right-click menu. Mark read,
 * move, mute and the muted list need a Host with `mention_actions`; without
 * it those rows are hidden. Lookback days, AI sorting and the check prompt
 * are the Host's settings: shown when it has `inbox_settings`.
 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import type { PaneEmits, PaneProps } from '../panes'
import { paneKeyOf } from '@/lib/remoteDesktop/surfaceHash'
import { hostHas, listSavedPromptsCmd, type MentionMuteInfo } from '@/controller/protocol'
import { useControllerSession } from '@/controller/session'
import { createMentionsSource, usePersistedPrefs } from '../sources/inbox'
import {
  activeFilters,
  applyFilters,
  categoryOf,
  checkStatusOf,
  filterOptions,
  groupMentions,
  MENTION_CATEGORIES,
  MENTION_REASONS,
  sanitizeFilters,
  splitByCategory,
  EMPTY_MENTION_FILTERS,
  type MentionCategory,
  type MentionFilterDimension,
  type MentionFilterOption,
  type MentionGroup,
  type MentionItem,
} from '@/lib/githubMentions'
import { ambiguousRepoNames } from '@/lib/prInboxFilters'
import {
  accountErrorKey, fetchErrorKey, mentionAccountTone, mentionMenuModel, mentionRef, readMentionPrefs,
} from '@/lib/remoteDesktop/inboxParity'
import PromptConfigEditor from '@/components/PromptConfigEditor.vue'
import type { TodoPrefill } from '@/lib/focus'
import { usePlatform } from '@/lib/platform'
import { useInboxKeyboard } from '@/composables/useInboxKeyboard'
import { useToast } from '@/composables/useToast'
import MentionCard from '@/components/githubMentions/MentionCard.vue'
import MentionFiltersPanel from '@/components/githubMentions/MentionFiltersPanel.vue'
import MentionDisplaySections from '@/components/githubMentions/MentionDisplaySections.vue'
import InboxGroupHeader from '@/components/inbox/InboxGroupHeader.vue'
import InboxList from '@/components/inbox/InboxList.vue'
import InboxOptionsButton from '@/components/inbox/InboxOptionsButton.vue'
import ListFilterSummary from '@/components/listDetail/ListFilterSummary.vue'
import PrAvatar from '@/components/prInbox/PrAvatar.vue'
import WebTodoCaptureModal from '../WebTodoCaptureModal.vue'
import {
  Banner, Button, ContextMenu, DropdownItem, DropdownSeparator, PageHeader, PageHeaderSearch, SegmentedControl, Skeleton,
} from '@/components/ui'
import {
  AtSign, BellOff, BookMarked, Check, CheckCheck, CircleDashed, Copy, Folder, EyeOff, ExternalLink, FolderX, Info,
  ListPlus, Loader2, MailOpen, RefreshCw, Reply, SearchX, Undo2,
} from 'lucide-vue-next'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

const { t } = useI18n()
const { toast } = useToast()
const platform = usePlatform()
const session = useControllerSession()
const hostActions = computed(() => hostHas(session.hostFeatures.value, 'mention_actions'))
const canTodo = computed(() => hostHas(session.hostFeatures.value, 'data'))
const hasSettings = computed(() => hostHas(session.hostFeatures.value, 'inbox_settings'))
const source = createMentionsSource(session.mentionsStore, () => hostActions.value)
const prefs = usePersistedPrefs('devdy.remoteDesktop.mentions', readMentionPrefs)

const paneKey = computed(() => paneKeyOf(props.surface))

/** The last fetch's failure in words (the Host sends a code only). */
const fetchError = computed(() => {
  const key = fetchErrorKey('mentions', source.error.value)
  return key ? t(key) : null
})
/** Each failed account and why (a code from the Host, never the error text). */
const failedDetails = computed(() => {
  const errors = source.accountErrors.value
  if (errors.length === 0) return source.failedAccounts.value.join(' · ')
  return errors.map(e => `${e.account_label}: ${t(accountErrorKey(e.code))}`).join(' · ')
})
/** How many days back mentions are looked at (the desktop's default until the Host says). */
const lookbackDays = computed(() => source.lookbackDays.value ?? 3)

const items = computed(() => source.items.value ?? [])
const search = ref('')
const collapsed = ref<Set<string>>(new Set())

// The muted list for Filter & display; the Host pushes it again after every
// mute / unmute.
watch(hostActions, (on) => { if (on) source.loadMutes() }, { immediate: true })

const options = computed(() => filterOptions(items.value))
const effective = computed(() => activeFilters(prefs.filters, items.value))
const activeCount = computed(() => Object.values(effective.value).reduce((n, v) => n + v.length, 0))
const visible = computed(() => applyFilters(items.value, effective.value, search.value))
const split = computed(() => splitByCategory(visible.value))
const groups = computed(() => groupMentions(split.value[prefs.tab], prefs.groupBy))
/** Mentions that need an answer (the header count) — the desktop's pendingCount. */
const pendingCount = computed(() => items.value.filter(i => categoryOf(i) === 'reply').length)
const triaging = computed(() => items.value.filter(i => i.triage_pending).length)

const CATEGORY_ICONS = { reply: Reply, fyi: Info, done: CheckCheck } as const
const tabOptions = computed(() => MENTION_CATEGORIES.map(c => ({
  value: c,
  label: `${t(`githubMentions.tab.${c}`)} · ${split.value[c].length}`,
  icon: CATEGORY_ICONS[c],
  title: t(`githubMentions.tab.${c}Hint`),
})))

function setFilter(dimension: MentionFilterDimension, values: string[]) {
  prefs.filters = sanitizeFilters({ ...prefs.filters, [dimension]: values })
}

function clearFilters() {
  prefs.filters = { ...EMPTY_MENTION_FILTERS }
}

function optionLabel(d: MentionFilterDimension, o: MentionFilterOption): string {
  if (d === 'reasons' && (MENTION_REASONS as string[]).includes(o.value)) return t(`githubMentions.reason.${o.value}`)
  return o.label
}

/** "Reason: Tagged you · Repository: org/api" for the line under the header. */
const filterParts = computed(() =>
  (Object.keys(effective.value) as MentionFilterDimension[]).flatMap(d =>
    effective.value[d].map(value => {
      const o = options.value[d].find(x => x.value === value)
      const title = t(`githubMentions.filters.${d === 'reasons' ? 'reason' : d === 'accounts' ? 'account' : 'repo'}`)
      return `${title}: ${o ? optionLabel(d, o) : value}`
    }),
  ),
)

function groupLabel(g: MentionGroup): string {
  if (g.unmapped) return t('githubMentions.notInDevdyGroup')
  if (g.label) return g.label
  return prefs.groupBy === 'person' ? t('githubMentions.unknownAuthor') : ''
}

function toggleGroup(key: string) {
  const next = new Set(collapsed.value)
  if (next.has(key)) next.delete(key)
  else next.add(key)
  collapsed.value = next
}

const ambiguousRepos = computed(() => ambiguousRepoNames(items.value))
// The account dot's colour by the configured list (the PR inbox frame carries
// it), as on the desktop.
const accountTone = computed(() => mentionAccountTone(session.prStore.state.accounts, items.value))
const showAccount = computed(() => new Set(items.value.map(i => i.account_label)).size > 1)

// ── Check with AI ────────────────────────────────────────────────────────────
// A session's live status (the Host's run list) wins over the cache snapshot.
function runStatus(item: MentionItem): string | null {
  const id = item.existing_run_id
  if (!id) return null
  return session.runStore.state.runList.find(r => r.id === id)?.status ?? item.existing_run_status
}

function checkStatus(item: MentionItem) {
  return checkStatusOf(item, runStatus(item))
}

function isBusy(item: MentionItem): boolean {
  return !!source.busyKeys.value[item.key]
}

function failure(): string {
  return source.actionError.value ?? t('controller.data.errors.failed')
}

function openRun(item: MentionItem) {
  if (item.existing_run_id) emit('open-session', item.existing_run_id, item.project_id ?? undefined)
}

// Like the desktop, a started check stays here: the button follows the session.
async function check(item: MentionItem) {
  const status = checkStatus(item)
  if (status === 'running' || status === 'done') { openRun(item); return }
  if (status !== 'none' || isBusy(item)) return
  const runId = await source.checkStart(item.key)
  if (runId) toast.success(t('githubMentions.check.started', { ref: `${item.repo}#${item.number}` }))
  else toast.error(t('githubMentions.check.failed', { error: failure() }))
}

function urlOf(item: MentionItem): string {
  return item.trigger?.html_url || item.html_url
}

// Card @open: open on GitHub and mark read.
function openMention(item: MentionItem) {
  platform.openExternal(urlOf(item))
  if (item.unread) void source.markRead(item.key)
}

async function copyLink(item: MentionItem) {
  try {
    await navigator.clipboard.writeText(urlOf(item))
    toast.success(t('githubMentions.menu.copied'))
  } catch (e) {
    toast.error(String(e))
  }
}

// Keyboard: j / k select a row, Enter = "Check with AI" (or open its
// session), o = open on GitHub (marks read), c = copy link.
const scrollEl = ref<HTMLElement | null>(null)
const visibleRows = computed(() => {
  const rows = new Map<string, MentionItem>()
  for (const g of groups.value) {
    if (prefs.groupBy !== 'none' && collapsed.value.has(g.key)) continue
    for (const item of g.items) rows.set(item.key, item)
  }
  return rows
})
function rowAction(fn: (item: MentionItem) => void | Promise<void>) {
  return (key: string) => {
    const item = visibleRows.value.get(key)
    if (item) void fn(item)
  }
}
const keyboard = useInboxKeyboard({
  keys: () => [...visibleRows.value.keys()],
  root: () => scrollEl.value,
  onPrimary: rowAction(item => {
    if (categoryOf(item) === 'done' && checkStatus(item) === 'none') return
    return check(item)
  }),
  onOpen: rowAction(openMention),
  onCopy: rowAction(copyLink),
})

// "+ Todo" from the card menu, prefilled from the mention.
const todoOpen = ref(false)
const todoPrefill = ref<TodoPrefill>({})

// Card menu (right-click).
const menu = ref<{ open: boolean; x: number; y: number; item: MentionItem | null }>({ open: false, x: 0, y: 0, item: null })
const menuModel = computed(() => menu.value.item
  ? mentionMenuModel(menu.value.item, { hostActions: hostActions.value, canTodo: canTodo.value })
  : null)

function openMenu(item: MentionItem, x: number, y: number) {
  menu.value = { open: true, x, y, item }
}
function closeMenu() {
  menu.value = { ...menu.value, open: false }
}

function addTodo() {
  const item = menu.value.item
  closeMenu()
  if (!item) return
  todoPrefill.value = {
    text: t('githubMentions.todoText', { title: item.title, ref: mentionRef(item) }),
    projectId: item.project_id ?? undefined,
    sourceUrl: urlOf(item),
  }
  todoOpen.value = true
}

async function moveTo(category: MentionCategory | null) {
  const item = menu.value.item
  closeMenu()
  if (!item) return
  if (await source.setCategory(item.key, category)) {
    toast.success(category ? t('githubMentions.menu.moved', { tab: t(`githubMentions.tab.${category}`) }) : t('githubMentions.menu.autoSorted'))
  } else {
    toast.error(failure())
  }
}

async function menuAction(action: 'open' | 'read' | 'copy' | 'dismiss' | 'muteThread' | 'muteRepo') {
  const item = menu.value.item
  closeMenu()
  if (!item) return
  if (action === 'open') return openMention(item)
  if (action === 'copy') return copyLink(item)
  if (action === 'read') {
    if (!(await source.markRead(item.key))) toast.error(failure())
  } else if (action === 'dismiss') {
    if (await source.dismiss(item.key)) toast.success(t('githubMentions.menu.dismissed'))
    else toast.error(failure())
  } else if (action === 'muteThread') {
    if (await source.mute(item.key, 'thread')) toast.success(t('githubMentions.menu.mutedThread'))
    else toast.error(failure())
  } else {
    if (await source.mute(item.key, 'repo')) toast.success(t('githubMentions.menu.mutedRepo', { repo: `${item.owner}/${item.repo}` }))
    else toast.error(failure())
  }
}

// ── Host settings (lookback, AI sorting, check prompt) ──────────────────────
function errorText(e: unknown): string {
  return e instanceof Error ? e.message : String(e)
}

async function setLookback(days: number) {
  try {
    await source.setLookbackDays(days)
  } catch (e) {
    toast.error(errorText(e))
  }
}

async function toggleAiTriage() {
  try {
    await source.setAiTriage(!source.aiTriage.value)
  } catch (e) {
    toast.error(errorText(e))
  }
}

const promptEditorOpen = ref(false)
function editPrompt(close: () => void) {
  close()
  // The prompt library first: its frame lands before the prompt's.
  session.conn.value?.sendCommand(listSavedPromptsCmd())
  promptEditorOpen.value = true
}
function savePromptText(prompt: string) {
  return source.savePrompt({ text: prompt })
}
// Unlinking is part of saving the text (the Host does both), so only a link is sent.
async function savePromptId(id: string | null) {
  if (id) await source.savePrompt({ savedPromptId: id })
}

async function unmute(m: MentionMuteInfo) {
  if (await source.unmute(m)) toast.success(t('githubMentions.muted.unmuted', { name: m.label }))
  else toast.error(failure())
}
</script>

<template>
  <section class="@container/screen flex h-full min-h-0 flex-col" :data-pane-key="paneKey">
    <PageHeader
      :title="t('githubMentions.title')"
      :count="items.length > 0 ? pendingCount : null"
      :count-title="t('githubMentions.pendingTitle')"
    >
      <template #actions>
        <PageHeaderSearch
          v-if="items.length > 0"
          v-model="search"
          :placeholder="t('githubMentions.searchPlaceholder')"
          :clear-label="t('githubMentions.clearSearch')"
        />
        <Button
          variant="outline"
          size="icon"
          :disabled="source.loading.value"
          :title="t('common.refresh')"
          :aria-label="t('common.refresh')"
          @click="source.refresh()"
        >
          <RefreshCw class="h-3.5 w-3.5" :class="{ 'animate-spin': source.loading.value }" :stroke-width="1.75" />
        </Button>
        <InboxOptionsButton v-slot="{ close }" :active-count="activeCount" @clear="clearFilters">
          <MentionFiltersPanel
            :options="options"
            :model-value="prefs.filters"
            :option-label="optionLabel"
            @update="setFilter"
          />
          <MentionDisplaySections
            :group-by="prefs.groupBy"
            :lookback-days="hasSettings ? source.lookbackDays.value : null"
            :ai-triage="hasSettings ? source.aiTriage.value : null"
            :show-prompt="hasSettings"
            :mutes="hostActions ? (source.mutes.value ?? []) : null"
            @set-group-by="(v) => (prefs.groupBy = v)"
            @set-lookback="setLookback"
            @toggle-ai-triage="toggleAiTriage"
            @edit-prompt="editPrompt(close)"
            @unmute="(m) => unmute(m as MentionMuteInfo)"
          />
        </InboxOptionsButton>
      </template>
    </PageHeader>

    <ListFilterSummary :parts="filterParts" class="!px-0 mx-3 pt-2 @[40rem]/screen:mx-6" @clear="clearFilters" />

    <!-- Focusable so the list takes j / k / Enter / o / c (useInboxKeyboard) -->
    <div
      ref="scrollEl"
      class="flex-1 overflow-auto outline-none"
      tabindex="0"
      @keydown="keyboard.onKeydown"
    >
      <!-- The padding is on the inner box: on the scroller it would pin the sticky
           group headers below the edge, over the rows. -->
      <div class="flex min-h-full flex-col p-3 @[40rem]/screen:p-6">
        <Banner v-if="fetchError" tone="destructive" class="mb-4">{{ fetchError }}</Banner>
        <Banner v-if="source.failedAccounts.value.length > 0" tone="warning" class="mb-4">
          <p class="font-medium text-warning">{{ t('githubMentions.partialFailTitle', source.failedAccounts.value.length) }}</p>
          <p class="mt-0.5 text-muted-foreground">{{ failedDetails }}</p>
        </Banner>

        <div v-if="source.loading.value && items.length === 0" class="flex flex-col gap-2">
          <p class="mb-1 text-xs text-muted-foreground">{{ t('githubMentions.firstLoadHint') }}</p>
          <Skeleton v-for="i in 5" :key="i" class="h-20 rounded-lg" />
        </div>

        <div
          v-else-if="items.length === 0 && !fetchError"
          class="flex flex-1 min-h-80 flex-col items-center justify-center text-center"
        >
          <div class="mb-4 flex h-12 w-12 items-center justify-center rounded-xl bg-muted">
            <AtSign class="h-6 w-6 text-muted-foreground" :stroke-width="1.5" />
          </div>
          <p class="text-sm font-medium">{{ t('githubMentions.emptyTitle') }}</p>
          <p class="mt-1 max-w-72 text-xs text-muted-foreground">{{ t('githubMentions.emptyHint', { days: lookbackDays }) }}</p>
        </div>

        <div v-else class="@container/list flex flex-col gap-5">
          <div
            v-if="visible.length === 0"
            class="flex items-center gap-2 rounded-lg border border-dashed border-border/60 px-3 py-3 text-xs text-muted-foreground"
          >
            <SearchX class="h-4 w-4 shrink-0" :stroke-width="1.75" />
            <span>{{ t('githubMentions.noMatch') }}</span>
            <span class="text-subtle-foreground">·</span>
            <button type="button" class="cursor-pointer font-medium text-primary hover:underline" @click="search = ''; clearFilters()">
              {{ t('githubMentions.clearSearchAndFilters') }}
            </button>
          </div>

          <template v-else>
            <div class="flex flex-wrap items-center gap-3">
              <SegmentedControl
                :model-value="prefs.tab"
                :options="tabOptions"
                :stretch="false"
                @update:model-value="(v) => { prefs.tab = v as MentionCategory }"
              />
              <span v-if="triaging > 0" class="inline-flex items-center gap-1.5 text-meta text-muted-foreground">
                <Loader2 class="h-3.5 w-3.5 animate-spin" :stroke-width="2" />
                {{ t('githubMentions.triaging', triaging) }}
              </span>
            </div>

            <p v-if="split[prefs.tab].length === 0" class="flex items-center gap-2 text-xs text-muted-foreground">
              <Check v-if="prefs.tab === 'reply'" class="h-4 w-4 text-success" :stroke-width="2" />
              {{ t(`githubMentions.tabEmpty.${prefs.tab}`, { days: Math.min(7, lookbackDays) }) }}
            </p>

            <section v-for="g in groups" :key="g.key" class="flex flex-col gap-2">
              <InboxGroupHeader
                v-if="prefs.groupBy !== 'none'"
                :label="groupLabel(g)"
                :count="g.items.length"
                :collapsed="collapsed.has(g.key)"
                :mono="prefs.groupBy === 'repo'"
                @toggle="toggleGroup(g.key)"
              >
                <template #icon>
                  <PrAvatar v-if="prefs.groupBy === 'person'" :url="g.avatarUrl" :name="g.label || '?'" :size="16" />
                  <BookMarked v-else-if="prefs.groupBy === 'repo'" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
                  <CircleDashed v-else-if="g.unmapped" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
                  <Folder v-else class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
                </template>
              </InboxGroupHeader>
              <InboxList v-if="!collapsed.has(g.key)">
                <MentionCard
                  v-for="(item, i) in g.items"
                  :key="item.key"
                  :data-inbox-key="item.key"
                  :item="item"
                  :selected="keyboard.selected.value === item.key"
                  :run-status="runStatus(item)"
                  :group-by="prefs.groupBy"
                  :show-owner="ambiguousRepos.has(item.repo.toLowerCase())"
                  :show-account="showAccount"
                  :account-tone="accountTone"
                  :index="i"
                  :check-status="checkStatus(item)"
                  :starting="isBusy(item)"
                  @select="keyboard.select(item.key)"
                  @menu="openMenu"
                  @check="check"
                  @open="openMention"
                />
              </InboxList>
            </section>
          </template>
        </div>
      </div>
    </div>

    <ContextMenu :open="menu.open" :x="menu.x" :y="menu.y" @close="closeMenu">
      <template v-if="menu.item && menuModel">
        <DropdownItem @click="menuAction('open')">
          <ExternalLink class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('githubMentions.openOnGithub') }}
        </DropdownItem>
        <DropdownItem v-if="menuModel.markRead" @click="menuAction('read')">
          <MailOpen class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('githubMentions.menu.markRead') }}
        </DropdownItem>
        <DropdownItem @click="menuAction('copy')">
          <Copy class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('githubMentions.menu.copyLink') }}
        </DropdownItem>
        <DropdownItem v-if="menuModel.addTodo" @click="addTodo">
          <ListPlus class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('focus.addTodoHint') }}
        </DropdownItem>
        <template v-if="menuModel.moves.length > 0">
          <DropdownSeparator />
          <DropdownItem v-for="c in menuModel.moves" :key="c" @click="moveTo(c)">
            <component :is="CATEGORY_ICONS[c]" class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('githubMentions.menu.moveTo', { tab: t(`githubMentions.tab.${c}`) }) }}
          </DropdownItem>
          <DropdownItem v-if="menuModel.autoSort" @click="moveTo(null)">
            <Undo2 class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('githubMentions.menu.autoSort') }}
          </DropdownItem>
        </template>
        <DropdownSeparator />
        <DropdownItem @click="menuAction('dismiss')">
          <EyeOff class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('githubMentions.menu.dismiss') }}
        </DropdownItem>
        <template v-if="menuModel.mute">
          <DropdownItem @click="menuAction('muteThread')">
            <BellOff class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('githubMentions.menu.muteThread') }}
          </DropdownItem>
          <DropdownItem @click="menuAction('muteRepo')">
            <FolderX class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('githubMentions.menu.muteRepo', { repo: `${menu.item.owner}/${menu.item.repo}` }) }}
          </DropdownItem>
        </template>
      </template>
    </ContextMenu>
    <WebTodoCaptureModal :open="todoOpen" :prefill="todoPrefill" @close="todoOpen = false" />
    <PromptConfigEditor
      v-if="hasSettings"
      :open="promptEditorOpen"
      :title="t('githubMentions.prompt.title')"
      :hint="t('githubMentions.prompt.hint')"
      :load="source.loadPrompt"
      :save-text="savePromptText"
      :save-id="savePromptId"
      :saved-prompts="session.runStore.state.savedPrompts"
      @close="promptEditorOpen = false"
    />
  </section>
</template>
