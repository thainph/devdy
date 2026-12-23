<script setup lang="ts">
/**
 * A project's settings (web), in the desktop's project-settings frame
 * (views/ProjectDetailView.vue: header with the path, section nav, a card per
 * section). The per-project switches — skills, rules, MCP servers, VPS servers
 * and the git / cloud / Claude accounts — come from `project_toggles_get` /
 * `project_toggle_set` (names and on/off only). On a Host with
 * `project_admin` it also holds the desktop's Overview (name, repositories,
 * worktrees), GitHub board, skill / rule groups, instruction warnings, sync
 * conflicts and tool permissions (`project_settings`, see
 * sources/projectAdmin). The desktop's "Manage" / "Add in Settings" links go to
 * screens the web does not have, so they are left out.
 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  AlertTriangle, ArrowLeft, CheckCircle2, Cloud, CloudCog, CloudLightning, ExternalLink, GitBranch, Github, Gitlab, GitMerge,
  KanbanSquare, Plus, Puzzle, Rocket, ScrollText, Server, Settings, ShieldCheck, Trash2, UserCircle, X, XCircle,
} from 'lucide-vue-next'
import { Badge, Banner, Button, Card, Input, PageHeader, ToggleSwitch } from '@/components/ui'
import ProjectGroupToggles from '@/components/ProjectGroupToggles.vue'
import ProjectWorktreeCard from '@/components/ProjectWorktreeCard.vue'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { instructionWarningText } from '@/lib/instructionWarnings'
import { boardGroups, type GroupWire, type RepoWire } from '@/lib/remoteDesktop/projectAdmin'
import { parseRepoUrl, repoKey, repoWebUrl } from '@/lib/repoUrl'
import { hostHas, type ProjectInfo, type ToggleItem, type ToggleKind } from '../../protocol'
import { useControllerSession } from '../../session'
import type { AdminOutcome, ProjectAdminSource } from '../sources/projectAdmin'

const props = defineProps<{ project: ProjectInfo; admin: ProjectAdminSource }>()
const emit = defineEmits<{ back: [] }>()

const { t } = useI18n()
const { confirm } = useConfirm()
const { toast } = useToast()
const session = useControllerSession()
const { dataStore } = session
const hasData = computed(() => hostHas(session.hostFeatures.value, 'data'))
const hasAdmin = computed(() => props.admin.available.value)

type ToggleSectionId = 'skills' | 'rules' | 'mcp' | 'deploy' | 'github' | 'gitlab' | 'aws' | 'azure' | 'cloudflare' | 'claude'
type SectionId = ToggleSectionId | 'overview' | 'board' | 'tools' | 'conflicts'

/** The desktop's sections that are switches. */
const TOGGLE_SECTIONS = [
  { id: 'skills', icon: Puzzle, kind: 'skill', title: 'projectDetail.skills', empty: 'projectDetail.noSkillsPrefix' },
  { id: 'rules', icon: ScrollText, kind: 'rule', title: 'projectDetail.rules', empty: 'projectDetail.noRulesPrefix' },
  { id: 'mcp', icon: Server, kind: 'mcp', title: 'projectDetail.mcpServers', empty: 'projectDetail.noMcpPrefix' },
  { id: 'deploy', icon: Rocket, kind: 'server', title: 'projectDetail.deployTargets', empty: 'projectDetail.noVpsPrefix' },
  { id: 'github', icon: Github, kind: 'github_account', title: 'projectDetail.githubAccounts', empty: 'projectDetail.noGithubAccounts', hint: 'projectDetail.gitAccountsHint', envVar: 'DEVDY_GIT_ACCOUNT' },
  { id: 'gitlab', icon: Gitlab, kind: 'gitlab_account', title: 'projectDetail.gitlabAccounts', empty: 'projectDetail.noGitlabAccounts', hint: 'projectDetail.gitAccountsHint', envVar: 'DEVDY_GIT_ACCOUNT' },
  { id: 'aws', icon: Cloud, kind: 'aws_account', title: 'projectDetail.awsAccounts', empty: 'projectDetail.noAwsAccounts', hint: 'projectDetail.awsAccountHint', envVar: 'DEVDY_AWS_ACCOUNT' },
  { id: 'azure', icon: CloudCog, kind: 'azure_account', title: 'projectDetail.azureAccounts', empty: 'projectDetail.noAzureAccounts', hint: 'projectDetail.azureAccountHint', envVar: 'DEVDY_AZURE_ACCOUNT' },
  { id: 'cloudflare', icon: CloudLightning, kind: 'cloudflare_account', title: 'projectDetail.cloudflareAccounts', empty: 'projectDetail.noCloudflareAccounts', hint: 'projectDetail.cloudflareAccountHint', envVar: 'DEVDY_CLOUDFLARE_ACCOUNT' },
  { id: 'claude', icon: UserCircle, kind: 'claude_account', title: 'projectDetail.linkedClaudeAccount', empty: 'projectDetail.noClaudeAccounts' },
] as const satisfies readonly {
  id: ToggleSectionId
  icon: unknown
  kind: ToggleKind
  title: string
  empty: string
  hint?: string
  envVar?: string
}[]

/** The nav, in the desktop's order; Overview / board / tool permissions only
 * on a Host that serves them. */
const SECTIONS = computed(() => {
  const nav: { id: SectionId; icon: unknown }[] = []
  if (hasAdmin.value) nav.push({ id: 'overview', icon: Settings })
  for (const s of TOGGLE_SECTIONS) {
    nav.push({ id: s.id, icon: s.icon })
    if (s.id === 'github' && hasAdmin.value) nav.push({ id: 'board', icon: KanbanSquare })
  }
  if (hasAdmin.value) nav.push({ id: 'tools', icon: ShieldCheck })
  return nav
})

const activeTab = ref<SectionId>(hasAdmin.value ? 'overview' : 'skills')
// An older Host (or one that just reconnected without it) has no Overview.
watch(hasAdmin, (on) => {
  if (!on && ['overview', 'board', 'tools', 'conflicts'].includes(activeTab.value)) activeTab.value = 'skills'
})
const section = computed(() => TOGGLE_SECTIONS.find((s) => s.id === activeTab.value) ?? null)

// Fetch this project's switches and settings (again when another project is shown).
watch(
  () => [props.project.id, hasData.value, hasAdmin.value] as const,
  ([id, data, admin]) => {
    if (data && dataStore.state.togglesProjectId !== id) dataStore.loadToggles(id)
    if (admin && (props.admin.state.projectId !== id || !props.admin.state.settings)) props.admin.loadSettings(id)
  },
  { immediate: true },
)

/** The switches, once they are this project's. */
const toggles = computed(() => {
  const tg = dataStore.state.toggles
  return tg && tg.project_id === props.project.id ? tg : null
})

/** The settings, once they are this project's. */
const settings = computed(() => {
  const s = props.admin.state.settings
  return s && s.project_id === props.project.id ? s : null
})

interface Row extends ToggleItem {
  isDefault: boolean
}

/** Rows of the active switch section. The default account is the row the Host
 * marks (git / cloud: the project's default; Claude: the app-wide one). */
const rows = computed<Row[]>(() => {
  const tg = toggles.value
  if (!tg) return []
  const defaults = tg.default_account_ids
  const mark = (items: ToggleItem[], defaultId: string | undefined): Row[] =>
    items.map((i) => ({ ...i, isDefault: !!defaultId && i.id === defaultId }))
  switch (activeTab.value) {
    case 'skills': return mark(tg.skills, undefined)
    case 'rules': return mark(tg.rules, undefined)
    case 'mcp': return mark(tg.mcp_servers, undefined)
    case 'deploy': return mark(tg.servers, undefined)
    case 'github': return mark(tg.github_accounts, defaults.github)
    case 'gitlab': return mark(tg.gitlab_accounts, defaults.gitlab)
    case 'aws': return mark(tg.aws_accounts, defaults.aws)
    case 'azure': return mark(tg.azure_accounts, defaults.azure)
    case 'cloudflare': return mark(tg.cloudflare_accounts ?? [], defaults.cloudflare)
    case 'claude': return tg.claude_accounts.map((a) => ({ ...a, isDefault: a.is_default }))
  }
  return []
})

const enabledCount = computed(() => rows.value.filter((r) => r.enabled).length)

/** Claude: which account applies while none is linked. */
const claudeHint = computed(() => {
  const tg = toggles.value
  if (!tg || tg.claude_accounts.some((a) => a.enabled)) return null
  const def = tg.claude_accounts.find((a) => a.is_default)
  return def
    ? t('controller.projectToggles.claudeFollowDefault', { name: def.name })
    : t('controller.projectToggles.claudeFollowDefaultNone')
})

/** A line above the rows (the accounts' env var, the Claude default). */
const hasHint = computed(() => !!section.value && ('hint' in section.value || (section.value.id === 'claude' && !!claudeHint.value)))

function flip(item: ToggleItem): void {
  if (section.value) dataStore.setToggle(section.value.kind, item.id, !item.enabled)
}

/** Toast a settings write like the desktop: its own success line, or the refusal. */
function report(r: AdminOutcome, success: string): boolean {
  if (r.ok) toast.success(success)
  else toast.error(r.error ?? '')
  return r.ok
}

// ── Overview: name (auto-saved), repositories, worktrees ──────────────────────
const editName = ref(props.project.name)
watch(() => settings.value?.name ?? props.project.name, (n) => { editName.value = n })
let saveTimer: ReturnType<typeof setTimeout> | null = null
watch(editName, (name) => {
  if (saveTimer) clearTimeout(saveTimer)
  const current = settings.value?.name ?? props.project.name
  if (!hasAdmin.value || !name.trim() || name === current) return
  saveTimer = setTimeout(async () => {
    report(await props.admin.rename(name.trim()), t('projectDetail.toastSaved'))
  }, 500)
})

const newRepoUrl = ref('')
const parsedRepo = computed(() => parseRepoUrl(newRepoUrl.value))
const repos = computed<RepoWire[]>(() => settings.value?.repos ?? [])
const isDuplicateRepo = computed(() => {
  const parsed = parsedRepo.value
  if (!parsed) return false
  const key = repoKey(parsed)
  return repos.value.some((r) => repoKey(r) === key)
})
const canAddRepo = computed(() => !!parsedRepo.value && !isDuplicateRepo.value)
const repoUrlInvalid = computed(() => !!newRepoUrl.value.trim() && !parsedRepo.value)
const addingRepo = ref(false)

async function handleAddRepo(): Promise<void> {
  const parsed = parsedRepo.value
  if (!parsed || !canAddRepo.value) {
    if (isDuplicateRepo.value) toast.error(t('projectDetail.toastRepoExists'))
    return
  }
  addingRepo.value = true
  const r = await props.admin.addRepo({
    name: parsed.name,
    provider: parsed.provider,
    github_owner: parsed.provider === 'gitlab' ? null : parsed.github_owner || null,
    github_repo: parsed.provider === 'gitlab' ? null : parsed.github_repo || null,
    gitlab_project_path: parsed.provider === 'gitlab' ? parsed.gitlab_project_path || null : null,
  })
  addingRepo.value = false
  if (report(r, t('projectDetail.toastRepoAdded'))) newRepoUrl.value = ''
}

async function handleRemoveRepo(id: string): Promise<void> {
  if (!(await confirm({
    title: t('projectDetail.confirmRemoveRepoTitle'),
    message: t('projectDetail.confirmRemoveRepoMessage'),
    confirmLabel: t('common.remove'),
  }))) return
  report(await props.admin.removeRepo(id), t('projectDetail.toastRepoRemoved'))
}

function repoCoords(repo: RepoWire): string {
  return repo.provider === 'gitlab'
    ? (repo.gitlab_project_path || '—')
    : ((repo.github_owner && repo.github_repo) ? `${repo.github_owner}/${repo.github_repo}` : '—')
}

const worktreeRows = computed(() =>
  (settings.value?.worktrees ?? []).map((w) => ({ id: w.id, branch: w.branch, baseRef: w.base_ref })),
)

async function saveWorktree(next: { baseBranch: string | null; setupCmd: string | null }): Promise<void> {
  report(await props.admin.saveWorktree(next), t('projectDetail.worktrees.saved'))
}

async function removeWorktree(id: string): Promise<void> {
  const wt = settings.value?.worktrees.find((w) => w.id === id)
  if (!wt) return
  if (!(await confirm({
    title: t('projectDetail.worktrees.removeTitle'),
    message: t('projectDetail.worktrees.removeMessage', { branch: wt.branch }),
    confirmLabel: t('common.delete'),
  }))) return
  const r = await props.admin.removeWorktree(id)
  if (!r.ok) toast.error(r.error ?? '')
}

// ── Skill / rule groups and instruction warnings ──────────────────────────────
const togglingGroupId = ref<string | null>(null)

async function setGroup(kind: 'skill' | 'rule', group: GroupWire, enabled: boolean): Promise<void> {
  if (group.member_count === 0 && enabled) return
  togglingGroupId.value = group.group_id
  const r = await props.admin.setGroup(kind, group.group_id, enabled)
  togglingGroupId.value = null
  report(
    r,
    enabled
      ? t('groups.toastGroupEnabled', { name: group.name, count: group.member_count })
      : t('groups.toastGroupDisabled', { name: group.name, removed: group.applied_count }),
  )
}

const warnings = computed(() => settings.value?.instruction_warnings ?? [])

// ── GitHub board ──────────────────────────────────────────────────────────────
const groupedBoards = computed(() => boardGroups(settings.value?.boards ?? []))
const busyBoard = ref<string | null>(null)

async function toggleBoard(boardId: string, on: boolean): Promise<void> {
  busyBoard.value = boardId
  const r = await props.admin.setBoard(on ? boardId : null)
  busyBoard.value = null
  report(r, t(on ? 'projectDetail.toastBoardEnabled' : 'projectDetail.toastBoardDisabled'))
}

// ── Tool permissions ──────────────────────────────────────────────────────────
const toolPerms = computed(() => settings.value?.tool_perms ?? null)
const allowTools = computed(() => toolPerms.value?.allow ?? [])
const denyTools = computed(() => toolPerms.value?.deny ?? [])
const hasToolPerms = computed(() => allowTools.value.length > 0 || denyTools.value.length > 0)

async function revokeTool(tool: string): Promise<void> {
  report(await props.admin.setToolPerm('reset', tool), t('projectDetail.toastToolRevoked', { tool }))
}

/** Remotely a tool can only lose permission: allowing one is desktop-only. */
async function flipTool(tool: string, to: 'deny'): Promise<void> {
  report(await props.admin.setToolPerm(to, tool), t('projectDetail.toastToolFlipped', { tool, to }))
}

async function resetAllToolPerms(): Promise<void> {
  if (!(await confirm({
    title: t('projectDetail.resetToolPermsTitle'),
    message: t('projectDetail.resetToolPermsMessage'),
    confirmLabel: t('projectDetail.resetAll'),
  }))) return
  report(await props.admin.setToolPerm('reset_all'), t('projectDetail.toastToolPermsReset'))
}

// ── Conflicts ─────────────────────────────────────────────────────────────────
const conflicts = computed(() => settings.value?.conflicts ?? [])
const totalConflicts = computed(() => conflicts.value.length)
watch(totalConflicts, (n) => {
  if (n === 0 && activeTab.value === 'conflicts') activeTab.value = 'overview'
})

async function resolveConflict(kind: 'skill' | 'rule', id: string, overwrite: boolean): Promise<void> {
  const r = await props.admin.resolveConflict(kind, id, overwrite)
  if (!r.ok) toast.error(r.error ?? '')
}

function conflictBadge(c: { kind: 'skill' | 'rule'; engine: string }): string {
  return c.kind === 'skill'
    ? t('projectDetail.conflictSkillBadge', { path: c.engine === 'codex' ? '.codex/skills' : '.claude/skills' })
    : t('projectDetail.conflictRuleBadge', { path: c.engine === 'claude' ? '.claude/rules' : 'AGENTS.md' })
}

/** A settings section waiting for its first frame. */
const settingsLoading = computed(() => hasAdmin.value && !settings.value)
</script>

<template>
  <div class="@container/screen flex flex-col h-full" data-project-settings>
    <!-- Header -->
    <PageHeader :title="settings?.name ?? project.name">
      <template #leading>
        <Button variant="ghost" size="sm" :title="t('projects.title')" @click="emit('back')">
          <ArrowLeft class="h-3.5 w-3.5" :stroke-width="2" />
          {{ t('projects.title') }}
        </Button>
        <span class="text-subtle-foreground">/</span>
      </template>
      <template #meta>
        <span
          class="min-w-0 text-meta text-muted-foreground font-mono truncate hidden @[48rem]/page-header:inline"
          :title="project.path"
        >{{ project.path }}</span>
      </template>
    </PageHeader>

    <div class="flex-1 flex min-h-0">
      <!-- Section nav (icons only in a narrow pane) -->
      <nav class="w-12 shrink-0 border-r border-border/60 p-1.5 overflow-auto @[40rem]/screen:w-48 @[40rem]/screen:p-3">
        <button
          v-for="s in SECTIONS"
          :key="s.id"
          class="w-full flex items-center justify-center gap-2.5 px-0 py-2 mb-0.5 text-xs rounded-md transition-colors cursor-pointer text-left @[40rem]/screen:justify-start @[40rem]/screen:px-2.5"
          :title="t('projectDetail.sections.' + s.id)"
          :aria-label="t('projectDetail.sections.' + s.id)"
          :aria-current="activeTab === s.id ? 'page' : undefined"
          :class="activeTab === s.id
            ? 'bg-accent text-foreground font-medium'
            : 'text-muted-foreground hover:bg-accent/50 hover:text-foreground'"
          @click="activeTab = s.id"
        >
          <component :is="s.icon" class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
          <span class="hidden truncate @[40rem]/screen:block">{{ t('projectDetail.sections.' + s.id) }}</span>
        </button>
        <button
          v-if="totalConflicts > 0"
          class="w-full flex items-center justify-center gap-2.5 px-0 py-2 mb-0.5 text-xs rounded-md transition-colors cursor-pointer text-left @[40rem]/screen:justify-start @[40rem]/screen:px-2.5"
          :title="t('projectDetail.conflictsNav')"
          :aria-label="t('projectDetail.conflictsNav')"
          :aria-current="activeTab === 'conflicts' ? 'page' : undefined"
          :class="activeTab === 'conflicts'
            ? 'bg-warning/15 text-warning font-medium'
            : 'text-warning hover:bg-warning/10'"
          @click="activeTab = 'conflicts'"
        >
          <GitMerge class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
          <span class="hidden truncate @[40rem]/screen:block">{{ t('projectDetail.conflictsNav') }}</span>
          <span class="ml-auto hidden text-2xs tabular-nums @[40rem]/screen:inline">{{ totalConflicts }}</span>
        </button>
      </nav>

      <!-- Active section panel -->
      <div class="flex-1 overflow-auto min-w-0">
        <Banner
          v-if="dataStore.state.error"
          tone="destructive"
          class="mx-3 mt-4 @[40rem]/screen:mx-6"
        >
          {{ dataStore.state.error }}
          <template #actions>
            <button
              type="button"
              class="shrink-0 cursor-pointer text-destructive"
              :title="t('controller.data.dismiss')"
              :aria-label="t('controller.data.dismiss')"
              @click="dataStore.clearError()"
            >
              <X class="h-3.5 w-3.5" :stroke-width="2" />
            </button>
          </template>
        </Banner>

        <!-- Conflict banner -->
        <Banner
          v-if="totalConflicts > 0 && activeTab !== 'conflicts'"
          tone="warning"
          class="mx-3 mt-4 @[40rem]/screen:mx-6"
          data-conflict-banner
        >
          <p class="text-xs font-medium text-warning">{{ t('projectDetail.conflictBannerTitle') }}</p>
          <p class="mt-0.5 text-muted-foreground">
            {{ t('projectDetail.conflictBannerBody', { count: totalConflicts }) }}
          </p>
          <template #actions>
            <button
              class="text-xs font-medium text-warning hover:underline cursor-pointer"
              @click="activeTab = 'conflicts'"
            >
              {{ t('projectDetail.resolve') }}
            </button>
          </template>
        </Banner>

        <div class="p-3 @[40rem]/screen:p-6">
          <!-- Settings frame failed / loading (Overview, board, tool permissions, conflicts) -->
          <div
            v-if="['overview', 'board', 'tools', 'conflicts'].includes(activeTab) && !settings"
            class="max-w-lg"
          >
            <div v-if="admin.state.loadFailed" class="flex flex-col items-center gap-3 px-4 py-6 text-xs text-muted-foreground">
              {{ t('controller.data.loadFailed') }}
              <Button variant="outline" size="sm" @click="admin.loadSettings(project.id)">
                {{ t('controller.data.retry') }}
              </Button>
            </div>
            <div v-else-if="settingsLoading" class="space-y-4" data-loading>
              <div v-for="i in 2" :key="i" class="h-32 rounded-xl border border-border bg-card animate-pulse" />
            </div>
          </div>

          <!-- Overview tab -->
          <div v-else-if="activeTab === 'overview' && settings" class="max-w-lg space-y-4" data-section="overview">
            <Card body-class="p-4 space-y-4">
              <template #header>
                <Settings class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
                <span class="text-xs font-semibold">{{ t('projectDetail.general') }}</span>
              </template>
              <div class="space-y-1.5">
                <label for="web-project-name" class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('projectDetail.projectNameLabel') }}</label>
                <Input id="web-project-name" v-model="editName" size="sm" />
              </div>
              <div class="space-y-1.5">
                <p class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('projectDetail.pathLabel') }}</p>
                <p class="text-meta text-muted-foreground font-mono break-all">{{ settings.path }}</p>
              </div>
            </Card>

            <!-- Repositories card -->
            <Card body-class="p-4 space-y-4">
              <template #header>
                <GitBranch class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
                <span class="text-xs font-semibold">{{ t('projectDetail.repositories') }}</span>
                <span
                  v-if="repos.length"
                  class="flex h-4 min-w-4 items-center justify-center rounded-full bg-muted px-1 text-2xs font-medium text-muted-foreground leading-none"
                >{{ repos.length }}</span>
              </template>

              <!-- Add new repo — paste a URL, no manual fields -->
              <div class="space-y-2">
                <div class="flex gap-2">
                  <div class="relative flex-1">
                    <GitBranch class="absolute left-2.5 top-1/2 -translate-y-1/2 h-3.5 w-3.5 text-muted-foreground pointer-events-none" :stroke-width="1.5" />
                    <Input
                      v-model="newRepoUrl"
                      type="text"
                      size="sm"
                      class="pl-8"
                      :aria-label="t('projectDetail.repoUrlPlaceholder')"
                      :placeholder="t('projectDetail.repoUrlPlaceholder')"
                      @keydown.enter="canAddRepo && handleAddRepo()"
                    />
                  </div>
                  <Button size="sm" :disabled="addingRepo || !canAddRepo" @click="handleAddRepo">
                    <Plus class="h-3.5 w-3.5" :stroke-width="2" />
                    {{ addingRepo ? t('projectDetail.adding') : t('common.add') }}
                  </Button>
                </div>

                <!-- Parsed preview: what will be added -->
                <div v-if="parsedRepo" class="flex items-center gap-1.5 flex-wrap text-meta px-0.5">
                  <Badge :tone="parsedRepo.provider === 'gitlab' ? 'warning' : 'info'" size="xs">
                    <component :is="parsedRepo.provider === 'gitlab' ? Gitlab : Github" class="h-2.5 w-2.5" :stroke-width="2" />
                    {{ parsedRepo.provider === 'gitlab' ? 'GitLab' : 'GitHub' }}
                  </Badge>
                  <span class="font-mono text-muted-foreground truncate">
                    {{ parsedRepo.provider === 'gitlab' ? parsedRepo.gitlab_project_path : `${parsedRepo.github_owner}/${parsedRepo.github_repo}` }}
                  </span>
                  <span v-if="isDuplicateRepo" class="flex items-center gap-1 text-warning font-medium">
                    <AlertTriangle class="h-2.5 w-2.5" :stroke-width="2" />
                    {{ t('projectDetail.alreadyAdded') }}
                  </span>
                </div>

                <!-- Invalid URL hint -->
                <p v-else-if="repoUrlInvalid" class="text-meta text-muted-foreground px-0.5">
                  {{ t('projectDetail.repoUrlHint') }}
                </p>
              </div>

              <!-- Existing repos (read-only list; remove to change) -->
              <div v-if="repos.length" class="border-t border-border/60 pt-3 space-y-1.5">
                <div
                  v-for="repo in repos"
                  :key="repo.id"
                  class="flex items-center gap-2 border border-border rounded-md px-3 py-2"
                  data-repo-row
                >
                  <component
                    :is="repo.provider === 'gitlab' ? Gitlab : Github"
                    class="h-3.5 w-3.5 shrink-0 text-muted-foreground"
                    :stroke-width="1.75"
                  />
                  <div class="min-w-0 flex-1">
                    <a
                      v-if="repoWebUrl(repo)"
                      :href="repoWebUrl(repo) ?? undefined"
                      target="_blank"
                      rel="noopener noreferrer"
                      class="group/repo flex items-center gap-1 max-w-full text-xs font-medium truncate text-left hover:text-primary transition-colors cursor-pointer"
                      :title="t('projectDetail.openRepo', { url: repoWebUrl(repo) })"
                    >
                      <span class="truncate group-hover/repo:underline">{{ repo.name }}</span>
                      <ExternalLink class="h-3 w-3 shrink-0 opacity-0 group-hover/repo:opacity-100 group-focus-within/repo:opacity-100 transition-opacity" :stroke-width="2" />
                    </a>
                    <p v-else class="text-xs font-medium truncate">{{ repo.name }}</p>
                    <p class="text-meta text-muted-foreground font-mono truncate">{{ repoCoords(repo) }}</p>
                  </div>
                  <Button
                    variant="destructive-ghost"
                    size="icon-sm"
                    class="shrink-0"
                    :title="t('projectDetail.removeRepo')"
                    :aria-label="t('projectDetail.removeRepo')"
                    @click="handleRemoveRepo(repo.id)"
                  >
                    <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
                  </Button>
                </div>
              </div>
            </Card>

            <ProjectWorktreeCard
              :base-branch="settings.worktree_base_branch"
              :setup-cmd="settings.worktree_setup_cmd"
              :worktrees="worktreeRows"
              :setup-cmd-readonly-note="t('remoteDesktop.projects.setupCmdOnDesktop')"
              @save="saveWorktree"
              @remove="removeWorktree"
            />
          </div>

          <!-- GitHub Project (V2 board) tab -->
          <div v-else-if="activeTab === 'board' && settings" class="max-w-lg space-y-4" data-section="board">
            <Card>
              <template #header>
                <KanbanSquare class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
                <span class="text-xs font-semibold">{{ t('projectDetail.githubProjectBoard') }}</span>
              </template>
              <p class="px-4 pt-3 text-meta text-muted-foreground leading-relaxed">
                {{ t('projectDetail.boardIntro') }}
              </p>

              <div v-if="groupedBoards.length === 0" class="px-4 py-5 text-center text-xs text-muted-foreground">
                {{ t('projectDetail.noBoards') }} {{ t('remoteDesktop.projects.addOnDesktop') }}
              </div>

              <template v-else>
                <div v-for="group in groupedBoards" :key="group.accountId" class="mt-2 border-t border-border/50">
                  <div class="px-4 pt-2 text-2xs font-medium uppercase tracking-wider text-muted-foreground">
                    {{ group.label }}<span v-if="group.username" class="normal-case font-mono"> · {{ '@' }}{{ group.username }}</span>
                  </div>
                  <div class="divide-y divide-border/50">
                    <div v-for="board in group.boards" :key="board.id" class="flex items-center gap-3 px-4 py-3" data-board-row>
                      <div class="flex-1 min-w-0">
                        <p class="text-xs font-medium truncate">{{ board.title || board.url }}</p>
                        <p class="text-2xs text-muted-foreground font-mono truncate mt-0.5">{{ board.url }}</p>
                      </div>
                      <ToggleSwitch
                        :checked="settings.board_id === board.id"
                        :disabled="busyBoard !== null"
                        :loading="busyBoard === board.id"
                        :label="settings.board_id === board.id ? t('projectDetail.disableForProject') : t('projectDetail.enableForProject')"
                        @toggle="toggleBoard(board.id, settings.board_id !== board.id)"
                      />
                    </div>
                  </div>
                </div>
              </template>
            </Card>
          </div>

          <!-- Tool Permissions tab -->
          <div v-else-if="activeTab === 'tools' && settings" class="max-w-lg space-y-5" data-section="tools">
            <Card body-class="divide-y divide-border/50">
              <template #header>
                <ShieldCheck class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
                <span class="text-xs font-semibold">{{ t('projectDetail.toolPermissions') }}</span>
                <Button
                  v-if="hasToolPerms"
                  variant="destructive-ghost"
                  size="xs"
                  class="ml-auto"
                  @click="resetAllToolPerms"
                >{{ t('projectDetail.resetAll') }}</Button>
              </template>

              <p class="px-4 py-3 text-meta text-muted-foreground leading-relaxed">
                {{ t('projectDetail.toolPermsIntro') }}
              </p>

              <p v-if="!toolPerms" class="px-4 py-3 text-meta text-muted-foreground">
                {{ t('remoteDesktop.projects.errors.desktop_unavailable') }}
              </p>

              <template v-else>
                <!-- Allow always -->
                <div class="px-4 py-3">
                  <div class="flex items-center gap-2 mb-2">
                    <CheckCircle2 class="h-3.5 w-3.5 text-success" :stroke-width="1.75" />
                    <span class="text-meta font-semibold">{{ t('projectDetail.allowAlways') }}</span>
                    <span class="text-2xs text-muted-foreground tabular-nums">{{ allowTools.length }}</span>
                  </div>
                  <div v-if="allowTools.length" class="space-y-1.5">
                    <div
                      v-for="tool in allowTools"
                      :key="'allow-' + tool"
                      class="flex items-center gap-2 rounded-md border border-border px-3 py-2"
                      data-tool-row
                    >
                      <p class="flex-1 min-w-0 text-xs font-mono truncate" :title="tool">{{ tool }}</p>
                      <Badge tone="success" size="xs" class="shrink-0">{{ t('projectDetail.allow') }}</Badge>
                      <Button variant="ghost" size="xs" class="shrink-0" :title="t('projectDetail.flipToDeny')" @click="flipTool(tool, 'deny')">→ {{ t('projectDetail.deny') }}</Button>
                      <Button variant="destructive-ghost" size="icon-sm" class="shrink-0" :title="t('projectDetail.revoke')" :aria-label="t('projectDetail.revoke')" @click="revokeTool(tool)">
                        <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
                      </Button>
                    </div>
                  </div>
                  <p v-else class="text-meta text-muted-foreground">{{ t('projectDetail.noTools') }}</p>
                </div>

                <!-- Deny always -->
                <div class="px-4 py-3">
                  <div class="flex items-center gap-2 mb-2">
                    <XCircle class="h-3.5 w-3.5 text-destructive" :stroke-width="1.75" />
                    <span class="text-meta font-semibold">{{ t('projectDetail.denyAlways') }}</span>
                    <span class="text-2xs text-muted-foreground tabular-nums">{{ denyTools.length }}</span>
                  </div>
                  <div v-if="denyTools.length" class="space-y-1.5">
                    <div
                      v-for="tool in denyTools"
                      :key="'deny-' + tool"
                      class="flex items-center gap-2 rounded-md border border-border px-3 py-2"
                      data-tool-row
                    >
                      <p class="flex-1 min-w-0 text-xs font-mono truncate" :title="tool">{{ tool }}</p>
                      <Badge tone="error" size="xs" class="shrink-0">{{ t('projectDetail.deny') }}</Badge>
                      <Button variant="destructive-ghost" size="icon-sm" class="shrink-0" :title="t('projectDetail.revoke')" :aria-label="t('projectDetail.revoke')" @click="revokeTool(tool)">
                        <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
                      </Button>
                    </div>
                  </div>
                  <p v-else class="text-meta text-muted-foreground">{{ t('projectDetail.noTools') }}</p>
                  <p class="mt-2 text-2xs text-muted-foreground" data-allow-desktop-only>
                    {{ t('remoteDesktop.projects.allowOnDesktop') }}
                  </p>
                </div>
              </template>
            </Card>
          </div>

          <!-- Conflicts tab -->
          <div v-else-if="activeTab === 'conflicts' && settings" class="max-w-lg space-y-3" data-section="conflicts">
            <Card
              v-for="conflict in conflicts"
              :key="conflict.kind + conflict.id"
              class="border-warning/20"
              body-class="p-4"
              data-conflict-row
            >
              <div class="flex items-start gap-3 mb-3">
                <GitMerge class="h-4 w-4 text-warning mt-0.5 shrink-0" :stroke-width="1.75" />
                <div>
                  <div class="flex items-center gap-1.5">
                    <p class="text-sm font-mono font-medium">{{ conflict.name }}</p>
                    <Badge tone="neutral" size="xs" class="uppercase tracking-wide">{{ conflictBadge(conflict) }}</Badge>
                  </div>
                  <p class="text-xs text-muted-foreground mt-0.5">
                    {{ t('projectDetail.localChangesDetected', { date: new Date(conflict.detected_at).toLocaleDateString() }) }}
                  </p>
                </div>
              </div>
              <div class="flex gap-2">
                <Button class="flex-1" @click="resolveConflict(conflict.kind, conflict.id, true)">
                  {{ t('projectDetail.overwriteWithCentral') }}
                </Button>
                <Button variant="outline" class="flex-1" @click="resolveConflict(conflict.kind, conflict.id, false)">
                  {{ t('projectDetail.keepLocal') }}
                </Button>
              </div>
            </Card>
          </div>

          <!-- Switch sections -->
          <div v-else-if="section" class="max-w-lg space-y-4">
            <p v-if="!hasData" class="py-6 text-center text-xs text-muted-foreground">
              {{ t('remoteDesktop.projects.noToggles') }}
            </p>

            <template v-else>
              <!-- Skills / Rules: groups and instruction warnings, as on the desktop -->
              <template v-if="settings && (section.id === 'skills' || section.id === 'rules')">
                <ProjectGroupToggles
                  :kind="section.id === 'skills' ? 'skill' : 'rule'"
                  :groups="section.id === 'skills' ? settings.skill_groups : settings.rule_groups"
                  :toggling="togglingGroupId"
                  :manage-links="false"
                  :empty-hint="t('remoteDesktop.projects.addOnDesktop')"
                  data-group-toggles
                  @toggle="(g) => setGroup(section!.id === 'skills' ? 'skill' : 'rule', g as GroupWire, !g.linked)"
                  @reapply="(g) => setGroup(section!.id === 'skills' ? 'skill' : 'rule', g as GroupWire, true)"
                />
                <Banner v-if="warnings.length > 0" tone="warning" data-instruction-warnings>
                  <p class="font-medium text-warning">{{ t('projectDetail.instructionWarningsTitle') }}</p>
                  <p
                    v-for="(w, i) in warnings"
                    :key="i"
                    class="mt-1 leading-relaxed"
                  >{{ instructionWarningText(w, t) }}</p>
                </Banner>
              </template>

              <Card>
                <template #header>
                  <component :is="section.icon" class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
                  <span class="text-xs font-semibold">{{ t(section.title) }}</span>
                  <span
                    v-if="enabledCount > 0"
                    class="flex h-4 min-w-4 items-center justify-center rounded-full bg-muted px-1 text-2xs font-medium text-muted-foreground leading-none"
                  >{{ enabledCount }}</span>
                </template>

                <p v-if="'hint' in section" class="px-4 pt-3 text-meta text-muted-foreground leading-relaxed">
                  {{ t(section.hint) }}
                  <code class="text-primary">{{ section.envVar }}=&lt;label&gt;</code>.
                </p>
                <p v-else-if="section.id === 'claude' && claudeHint" class="px-4 pt-3 text-meta text-muted-foreground leading-relaxed">
                  {{ claudeHint }}
                </p>

                <!-- Loading -->
                <div v-if="!toggles && dataStore.state.failed.toggles" class="flex flex-col items-center gap-3 px-4 py-6 text-xs text-muted-foreground">
                  {{ t('controller.data.loadFailed') }}
                  <Button variant="outline" size="sm" @click="dataStore.loadToggles(project.id)">
                    {{ t('controller.data.retry') }}
                  </Button>
                </div>
                <div v-else-if="!toggles" class="divide-y divide-border/50" data-loading>
                  <div v-for="i in 2" :key="i" class="flex items-center gap-3 px-4 py-3">
                    <div class="flex-1 space-y-1.5">
                      <div class="h-2.5 w-24 bg-muted animate-pulse rounded" />
                      <div class="h-2 w-36 bg-muted animate-pulse rounded" />
                    </div>
                    <div class="h-6 w-11 rounded-full bg-muted animate-pulse shrink-0" />
                  </div>
                </div>

                <div v-else :class="hasHint ? 'mt-2 divide-y divide-border/50 border-t border-border/50' : 'divide-y divide-border/50'">
                  <!-- The built-in devdy and google servers head the MCP list (app-wide switches). -->
                  <template v-if="section.id === 'mcp'">
                    <div class="flex items-center gap-3 px-4 py-3">
                      <div class="flex-1 min-w-0">
                        <div class="flex items-center gap-1.5 flex-wrap">
                          <p class="text-xs font-medium font-mono truncate">devdy</p>
                          <Badge tone="neutral" size="xs" class="shrink-0">{{ t('projectDetail.builtinMcp') }}</Badge>
                        </div>
                        <p class="text-2xs text-muted-foreground truncate mt-0.5">
                          {{ toggles.builtin_devdy.global ? t('controller.projectToggles.builtinGlobal') : t('controller.projectToggles.builtinHint') }}
                        </p>
                      </div>
                      <ToggleSwitch
                        :checked="toggles.builtin_devdy.enabled"
                        :label="toggles.builtin_devdy.enabled ? t('projectDetail.disableForProject') : t('projectDetail.enableForProject')"
                        @toggle="dataStore.setToggle('builtin_mcp', null, !toggles.builtin_devdy.enabled)"
                      />
                    </div>
                    <div v-if="toggles.builtin_google" class="flex items-center gap-3 px-4 py-3">
                      <div class="flex-1 min-w-0">
                        <div class="flex items-center gap-1.5 flex-wrap">
                          <p class="text-xs font-medium font-mono truncate">google</p>
                          <Badge tone="neutral" size="xs" class="shrink-0">{{ t('projectDetail.builtinMcp') }}</Badge>
                        </div>
                        <p class="text-2xs text-muted-foreground truncate mt-0.5">
                          {{ toggles.builtin_google.global ? t('controller.projectToggles.builtinGlobal') : t('controller.projectToggles.builtinHint') }}
                        </p>
                      </div>
                      <ToggleSwitch
                        :checked="toggles.builtin_google.enabled"
                        :label="toggles.builtin_google.enabled ? t('projectDetail.disableForProject') : t('projectDetail.enableForProject')"
                        @toggle="dataStore.setToggle('builtin_mcp_google', null, !toggles.builtin_google.enabled)"
                      />
                    </div>
                  </template>

                  <div v-for="row in rows" :key="row.id" class="flex items-center gap-3 px-4 py-3" data-toggle-row>
                    <div class="flex-1 min-w-0">
                      <div class="flex items-center gap-1.5 flex-wrap">
                        <p class="text-xs font-medium truncate" :class="{ 'font-mono': section.id === 'skills' || section.id === 'rules' || section.id === 'mcp' }">{{ row.name }}</p>
                        <Badge
                          v-if="row.isDefault"
                          tone="primary"
                          size="xs"
                          class="shrink-0 uppercase tracking-wide"
                        >{{ t('projectDetail.defaultAccount') }}</Badge>
                      </div>
                    </div>
                    <ToggleSwitch
                      :checked="row.enabled"
                      :label="row.enabled ? t('projectDetail.disableForProject') : t('projectDetail.enableForProject')"
                      @toggle="flip(row)"
                    />
                  </div>

                  <!-- Empty (adding one is a desktop thing) -->
                  <p v-if="!rows.length && section.id !== 'mcp'" class="px-4 py-6 text-center text-xs text-muted-foreground">
                    {{ t(section.empty) }} {{ t('remoteDesktop.projects.addOnDesktop') }}
                  </p>
                </div>
              </Card>

              <p v-if="!hasAdmin" class="text-meta text-muted-foreground">{{ t('remoteDesktop.projects.settingsOnDesktop') }}</p>
            </template>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>
