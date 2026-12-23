<script setup lang="ts">
import { ref, computed, onMounted, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { useRoute, RouterLink } from 'vue-router'
import { useProjectsStore, type AppliedSkill, type AppliedRule, type InstructionWarning, type Repo } from '@/stores/projects'
import { useSkillsStore } from '@/stores/skills'
import { useRulesStore } from '@/stores/rules'
import type { GroupKind, ProjectGroupState } from '@/stores/groups'
import { useMcpServersStore, type ProjectBuiltinMcp, type ProjectMcpServer } from '@/stores/mcpServers'
import { useClaudeConnectorsStore } from '@/stores/claudeConnectors'
import { connectorErrorCode, type ConnectorAccess, type ConnectorErrorCode } from '@/lib/claudeConnectors'
import ProjectConnectorsCard from '@/components/projects/ProjectConnectorsCard.vue'
import { useServersStore, type ProjectServer, type VpsServer } from '@/stores/servers'
import { useAppSettingsStore } from '@/stores/appSettings'
import { useGithubAccountsStore } from '@/stores/githubAccounts'
import { useGithubBoardsStore } from '@/stores/githubBoards'
import { useGitlabAccountsStore } from '@/stores/gitlabAccounts'
import { useAwsAccountsStore } from '@/stores/awsAccounts'
import { useAzureAccountsStore } from '@/stores/azureAccounts'
import { useCloudflareAccountsStore } from '@/stores/cloudflareAccounts'
import { useClaudeAccountsStore } from '@/stores/claudeAccounts'
import { useCodexAccountsStore } from '@/stores/codexAccounts'
import { codexPlanLabel } from '@/lib/codexAccounts'
import { useToolPermissionsStore } from '@/stores/toolPermissions'
import { useLiveRunsStore } from '@/stores/liveRuns'
import {
  AlertTriangle, Puzzle, ScrollText, Server, Github, Gitlab, Cloud, CloudCog, CloudLightning,
  GitMerge, CheckCircle2, XCircle, Trash2, Plus, GitBranch, Settings,
  Rocket, ShieldCheck, KanbanSquare, ExternalLink, UserCircle, Globe, Star
} from 'lucide-vue-next'
import { Button, Input, Card, Badge, ToggleSwitch, PageHeader, Banner } from '@/components/ui'
import BackToRunButton from '@/components/BackToRunButton.vue'
import ProjectGroupToggles from '@/components/ProjectGroupToggles.vue'
import ProjectWorktreeSettings from '@/components/ProjectWorktreeSettings.vue'
import ProjectAccountsList, { type AccountRow } from '@/components/ProjectAccountsList.vue'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { parseRepoUrl, repoKey, repoWebUrl } from '@/lib/repoUrl'
import { instructionWarningText as warningText } from '@/lib/instructionWarnings'
import { openUrl } from '@tauri-apps/plugin-opener'

const { t } = useI18n()
const route = useRoute()
const projectStore = useProjectsStore()
const skillsStore = useSkillsStore()
const rulesStore = useRulesStore()
const mcpStore = useMcpServersStore()
const connectorStore = useClaudeConnectorsStore()
const serversStore = useServersStore()
const appSettings = useAppSettingsStore()
const ghStore = useGithubAccountsStore()
const glStore = useGitlabAccountsStore()
const awsStore = useAwsAccountsStore()
const azureStore = useAzureAccountsStore()
const cloudflareStore = useCloudflareAccountsStore()
const claudeStore = useClaudeAccountsStore()
const codexStore = useCodexAccountsStore()
const toolPerms = useToolPermissionsStore()
const live = useLiveRunsStore()
const { confirm } = useConfirm()

const { toast } = useToast()

const projectId = computed(() => route.params.projectId as string)
const project = computed(() => projectStore.projects.find(p => p.id === projectId.value))

const activeTab = ref<'overview' | 'skills' | 'rules' | 'mcp' | 'deploy' | 'github' | 'board' | 'gitlab' | 'aws' | 'azure' | 'cloudflare' | 'claude' | 'codex' | 'tools' | 'conflicts'>('overview')

// ── Tool permissions (allow/deny always) for this project ──────────────────
const allowTools = computed(() => toolPerms.getAllow(projectId.value))
const denyTools = computed(() => toolPerms.getDeny(projectId.value))
const hasToolPerms = computed(() => allowTools.value.length > 0 || denyTools.value.length > 0)

function revokeTool(tool: string) {
  toolPerms.reset(projectId.value, tool)
  live.syncToolPermissions(projectId.value)
  toast.success(t('projectDetail.toastToolRevoked', { tool }))
}

function flipTool(tool: string, to: 'allow' | 'deny') {
  if (to === 'allow') toolPerms.allow(projectId.value, tool)
  else toolPerms.deny(projectId.value, tool)
  live.syncToolPermissions(projectId.value)
  toast.success(t('projectDetail.toastToolFlipped', { tool, to }))
}

async function resetAllToolPerms() {
  if (!(await confirm({
    title: t('projectDetail.resetToolPermsTitle'),
    message: t('projectDetail.resetToolPermsMessage'),
    confirmLabel: t('projectDetail.resetAll'),
  }))) return
  for (const tool of [...allowTools.value, ...denyTools.value]) toolPerms.reset(projectId.value, tool)
  live.syncToolPermissions(projectId.value)
  toast.success(t('projectDetail.toastToolPermsReset'))
}
const SECTIONS = [
  { id: 'overview', icon: Settings },
  { id: 'skills', icon: Puzzle },
  { id: 'rules', icon: ScrollText },
  { id: 'mcp', icon: Server },
  { id: 'deploy', icon: Rocket },
  { id: 'github', icon: Github },
  { id: 'board', icon: KanbanSquare },
  { id: 'gitlab', icon: Gitlab },
  { id: 'aws', icon: Cloud },
  { id: 'azure', icon: CloudCog },
  { id: 'cloudflare', icon: CloudLightning },
  { id: 'claude', icon: UserCircle },
  { id: 'codex', icon: Globe },
  { id: 'tools', icon: ShieldCheck },
] as const
const projectConflicts = computed(() => projectStore.conflicts.filter(c => c.project_id === projectId.value))
const projectRuleConflicts = computed(() => projectStore.ruleConflicts.filter(c => c.project_id === projectId.value))
const totalConflicts = computed(() => projectConflicts.value.length + projectRuleConflicts.value.length)
const appliedSkills = ref<AppliedSkill[]>([])
const loadingSkills = ref(false)

const targetLabel = computed<Record<string, string>>(() => ({
  claude: 'Claude',
  codex: 'Codex',
  both: t('projectDetail.targetBoth'),
}))
const appliedRules = ref<AppliedRule[]>([])
const loadingRules = ref(false)
// How Claude/Codex will load this project's instruction files — warnings only, never auto-fixed.
const instructionWarnings = ref<InstructionWarning[]>([])
async function loadInstructionWarnings() {
  try {
    instructionWarnings.value = await projectStore.getInstructionWarnings(projectId.value)
  } catch {
    instructionWarnings.value = []
  }
}
function instructionWarningText(w: InstructionWarning): string {
  return warningText(w, t)
}
const togglingRuleId = ref<string | null>(null)
// Unified list of every rule with its per-project applied state, mirroring the
// MCP servers tab (single toggleable list instead of add/applied panels).
// `manual` (this switch) and `from_group` are two independent links — either one on its own keeps
// the rule applied, so the switch only ever controls the direct link.
const ruleItems = computed(() =>
  rulesStore.rules.map(r => {
    const applied = appliedRules.value.find(a => a.rule_id === r.id)
    return {
      ...r,
      applied: !!applied,
      manual: applied?.manual ?? false,
      from_group: applied?.from_group ?? false,
      has_claude: applied?.has_claude ?? false,
      has_codex: applied?.has_codex ?? false,
      codex_skill: applied?.codex_skill ?? false,
    }
  })
)

// --- MCP servers (per-project enable/disable) ---
const mcpServers = ref<ProjectMcpServer[]>([])
const loadingMcp = ref(false)
const savingMcp = ref(false)
const togglingMcpId = ref<string | null>(null)
// Warn (not block) when a legacy SSE server is enabled but the default engine is
// Codex, which supports stdio + streamable HTTP MCP.
const defaultIsCodex = computed(() => appSettings.settings?.default_engine === 'codex')

// Built-in servers (devdy, google): on by default, switched off per project.
const builtinMcp = ref<ProjectBuiltinMcp[]>([])
const togglingBuiltin = ref<string | null>(null)

const connectorErrors = ref<Record<string, ConnectorErrorCode | null>>({})

async function handleSetProjectConnector(id: string, access: ConnectorAccess | null) {
  connectorErrors.value[id] = null
  try {
    await connectorStore.setProjectAccess(projectId.value, id, access)
  } catch (e) {
    connectorErrors.value[id] = connectorErrorCode(e)
  }
}

/** The app-wide list is only read for its `strict` flag here. */
function loadProjectConnectors() {
  void connectorStore.fetchProject(projectId.value)
  void connectorStore.fetchConnectors()
}

async function loadProjectMcpServers() {
  loadingMcp.value = true
  loadProjectConnectors()
  try {
    const [servers, builtins] = await Promise.all([
      mcpStore.listForProject(projectId.value),
      mcpStore.listBuiltinForProject(projectId.value),
    ])
    mcpServers.value = servers
    builtinMcp.value = builtins
  } finally {
    loadingMcp.value = false
  }
}

async function handleToggleBuiltinMcp(item: ProjectBuiltinMcp) {
  const next = !item.enabled_for_project
  item.enabled_for_project = next
  togglingBuiltin.value = item.name
  try {
    await mcpStore.setBuiltinForProject(projectId.value, item.name, next)
    toast.success(t('projectDetail.toastSaved'))
  } catch (e) {
    item.enabled_for_project = !next
    toast.error(String(e))
  } finally {
    togglingBuiltin.value = null
  }
}

async function handleToggleMcpServer(server: ProjectMcpServer) {
  const next = !server.enabled_for_project
  server.enabled_for_project = next
  savingMcp.value = true
  togglingMcpId.value = server.id
  try {
    const ids = mcpServers.value.filter(s => s.enabled_for_project).map(s => s.id)
    await mcpStore.setForProject(projectId.value, ids)
    toast.success(t('projectDetail.toastSaved'))
  } catch (e) {
    server.enabled_for_project = !next
    toast.error(String(e))
  } finally {
    savingMcp.value = false
    togglingMcpId.value = null
  }
}

// --- Deploy: per-project VPS enable/disable (simple on/off, no roles) ---
const projectServers = ref<ProjectServer[]>([])
const loadingDeploy = ref(false)
const togglingServerId = ref<string | null>(null)

// Set of VPS ids currently enabled (mapped) for this project.
const enabledServerIds = computed(() => new Set(projectServers.value.map(s => s.id)))

async function loadProjectServers() {
  loadingDeploy.value = true
  try {
    projectServers.value = await serversStore.listForProject(projectId.value)
  } finally {
    loadingDeploy.value = false
  }
}

// Toggle a VPS on/off for this project. Enabling maps it with the default role;
// disabling removes every role mapping the server has for the project.
async function handleToggleDeployServer(server: VpsServer) {
  if (togglingServerId.value) return
  togglingServerId.value = server.id
  const isEnabled = enabledServerIds.value.has(server.id)
  try {
    if (isEnabled) {
      const mappings = projectServers.value.filter(s => s.id === server.id)
      for (const m of mappings) {
        await serversStore.unmap(projectId.value, m.id, m.role)
      }
    } else {
      await serversStore.mapToProject(projectId.value, server.id, '')
    }
    await loadProjectServers()
    toast.success(t('projectDetail.toastSaved'))
  } catch (e) {
    toast.error(String(e))
  } finally {
    togglingServerId.value = null
  }
}

async function loadAppliedRules() {
  loadingRules.value = true
  try {
    appliedRules.value = await projectStore.getAppliedRules(projectId.value)
  } finally {
    loadingRules.value = false
  }
  await loadInstructionWarnings()
}

// Direct link only — see `handleToggleSkill`.
async function handleToggleRule(rule: { id: string; manual: boolean }) {
  togglingRuleId.value = rule.id
  try {
    let folderMissing = false
    if (rule.manual) {
      await projectStore.removeRuleFromProject(projectId.value, rule.id)
    } else {
      folderMissing = (await projectStore.applyRule(projectId.value, rule.id))?.folder_missing ?? false
    }
    await Promise.all([loadAppliedRules(), loadGroupStates('rule')])
    if (folderMissing) toast.info(savedWithoutFolderMessage(), 5000)
    else toast.success(t('projectDetail.toastSaved'))
  } catch (e) {
    toast.error(String(e))
  } finally {
    togglingRuleId.value = null
  }
}

// ── Skill / rule groups: flip a whole bundle on or off for this project ──────
const skillGroupStates = ref<ProjectGroupState[]>([])
const ruleGroupStates = ref<ProjectGroupState[]>([])
const togglingGroupId = ref<string | null>(null)

async function loadGroupStates(kind: GroupKind) {
  const states = await projectStore.getProjectGroups(kind, projectId.value)
  if (kind === 'skill') skillGroupStates.value = states
  else ruleGroupStates.value = states
}

/** Re-read both the group states and the per-item list they just changed. */
async function refreshAfterGroupChange(kind: GroupKind) {
  await loadGroupStates(kind)
  if (kind === 'skill') await loadAppliedSkills()
  else await loadAppliedRules()
}

async function handleToggleGroup(kind: GroupKind, group: ProjectGroupState) {
  if (group.member_count === 0) return
  togglingGroupId.value = group.group_id
  try {
    // The group link is independent of the per-item switches: this toggle only adds or drops that
    // link, so it reads straight off `linked`.
    if (group.linked) {
      const outcome = await projectStore.disableGroup(kind, projectId.value, group.group_id)
      const kept = outcome.kept_manual + outcome.kept_other_group
      toast.success(
        kept > 0
          ? t('groups.toastGroupDisabledKept', { name: group.name, removed: outcome.removed, kept })
          : t('groups.toastGroupDisabled', { name: group.name, removed: outcome.removed }),
      )
    } else {
      const outcome = await projectStore.enableGroup(kind, projectId.value, group.group_id)
      if (outcome.failures.length > 0) {
        const details = outcome.failures.map(f => `• ${f.item_name}: ${f.error}`).join('\n')
        toast.error(t('groups.toastGroupEnabledPartial', { name: group.name, applied: outcome.applied, details }))
      } else if (outcome.folder_missing) {
        toast.info(savedWithoutFolderMessage(), 5000)
      } else {
        toast.success(t('groups.toastGroupEnabled', { name: group.name, count: outcome.applied }))
      }
    }
    await refreshAfterGroupChange(kind)
  } catch (e) {
    toast.error(String(e))
  } finally {
    togglingGroupId.value = null
  }
}

/** A linked group whose members were partly switched off by hand: re-apply the missing ones. */
async function handleReapplyGroup(kind: GroupKind, group: ProjectGroupState) {
  togglingGroupId.value = group.group_id
  try {
    const outcome = await projectStore.enableGroup(kind, projectId.value, group.group_id)
    if (outcome.failures.length > 0) {
      const details = outcome.failures.map(f => `• ${f.item_name}: ${f.error}`).join('\n')
      toast.error(t('groups.toastGroupEnabledPartial', { name: group.name, applied: outcome.applied, details }))
    } else if (outcome.folder_missing) {
      toast.info(savedWithoutFolderMessage(), 5000)
    } else {
      toast.success(t('groups.toastGroupEnabled', { name: group.name, count: outcome.applied }))
    }
    await refreshAfterGroupChange(kind)
  } catch (e) {
    toast.error(String(e))
  } finally {
    togglingGroupId.value = null
  }
}

// --- GitHub / GitLab accounts (several per project, toggled like servers) ---
const githubAccountRows = computed<AccountRow[]>(() => ghStore.accounts.map(a => ({
  id: a.id,
  label: a.label,
  username: a.username,
  detail: a.scopes.length ? a.scopes.join(', ') : null,
})))
const gitlabAccountRows = computed<AccountRow[]>(() => glStore.accounts.map(a => ({
  id: a.id,
  label: a.label,
  username: a.username,
  detail: a.host,
})))
const busyGitAccountId = ref<string | null>(null)

async function handleToggleGitAccount(provider: 'github' | 'gitlab', account: AccountRow, enabled: boolean) {
  if (busyGitAccountId.value) return
  busyGitAccountId.value = account.id
  try {
    await projectStore.setProjectGitAccountEnabled(projectId.value, provider, account.id, enabled)
    toast.success(t(enabled ? 'projectDetail.toastAccountEnabled' : 'projectDetail.toastAccountDisabled', { name: account.label }))
  } catch (e) {
    toast.error(String(e))
  } finally {
    busyGitAccountId.value = null
  }
}

async function handleMakeDefaultGitAccount(provider: 'github' | 'gitlab', account: AccountRow) {
  if (busyGitAccountId.value) return
  busyGitAccountId.value = account.id
  try {
    if (provider === 'github') await projectStore.setProjectAccount(projectId.value, account.id)
    else await projectStore.setProjectGitlabAccount(projectId.value, account.id)
    toast.success(t('projectDetail.toastDefaultAccount', { name: account.label }))
  } catch (e) {
    toast.error(String(e))
  } finally {
    busyGitAccountId.value = null
  }
}

// --- GitHub Project V2 board: boards are configured under GitHub accounts in
// Settings; a project only switches one on (enabling another replaces it). ---
const boardsStore = useGithubBoardsStore()
const busyBoard = ref<string | null>(null)
const boardGroups = computed(() => ghStore.accounts
  .map(account => ({ account, boards: boardsStore.boards.filter(b => b.account_id === account.id) }))
  .filter(g => g.boards.length > 0))

async function toggleBoard(boardId: string, on: boolean) {
  busyBoard.value = boardId
  try {
    await projectStore.setProjectBoard(projectId.value, on ? boardId : null)
    toast.success(t(on ? 'projectDetail.toastBoardEnabled' : 'projectDetail.toastBoardDisabled'))
  } catch (e) {
    toast.error(String(e))
  } finally {
    busyBoard.value = null
  }
}

// --- AWS / Azure / Cloudflare accounts (several per project, toggled like Git accounts) ---
const awsAccountRows = computed<AccountRow[]>(() => awsStore.accounts.map(a => ({
  id: a.id,
  label: a.label,
  username: null,
  detail: [a.auth_method.toUpperCase(), a.region, a.account_id, a.profile_name].filter(Boolean).join(' · '),
})))
const azureAccountRows = computed<AccountRow[]>(() => azureStore.accounts.map(a => ({
  id: a.id,
  label: a.label,
  username: null,
  detail: [a.subscription_name, a.subscription_id].filter(Boolean).join(' · ') || null,
  warning: a.logged_in ? null : t('projectDetail.azureNotSignedIn'),
})))
// The linked Cloudflare account is only the runs' default (a command targeting
// another one asks first), so a missing pick is a warning, not an error.
const cloudflareAccountRows = computed<AccountRow[]>(() => cloudflareStore.accounts.map(a => ({
  id: a.id,
  label: a.label,
  username: null,
  detail: [a.cfAccountName, a.cfAccountId].filter(Boolean).join(' · ') || null,
  warning: !a.loggedIn
    ? t('projectDetail.cloudflareNotSignedIn')
    : a.cfAccountId ? null : t('projectDetail.cloudflareNoCfAccount'),
})))
const busyCloudAccountId = ref<string | null>(null)

async function handleToggleCloudAccount(provider: 'aws' | 'azure' | 'cloudflare', account: AccountRow, enabled: boolean) {
  if (busyCloudAccountId.value) return
  busyCloudAccountId.value = account.id
  try {
    await projectStore.setProjectCloudAccountEnabled(projectId.value, provider, account.id, enabled)
    toast.success(t(enabled ? 'projectDetail.toastAccountEnabled' : 'projectDetail.toastAccountDisabled', { name: account.label }))
  } catch (e) {
    toast.error(String(e))
  } finally {
    busyCloudAccountId.value = null
  }
}

async function handleMakeDefaultCloudAccount(provider: 'aws' | 'azure' | 'cloudflare', account: AccountRow) {
  if (busyCloudAccountId.value) return
  busyCloudAccountId.value = account.id
  try {
    if (provider === 'aws') await projectStore.setProjectAwsAccount(projectId.value, account.id)
    else if (provider === 'azure') await projectStore.setProjectAzureAccount(projectId.value, account.id)
    else await projectStore.setProjectCloudflareAccount(projectId.value, account.id)
    toast.success(t('projectDetail.toastDefaultAccount', { name: account.label }))
  } catch (e) {
    toast.error(String(e))
  } finally {
    busyCloudAccountId.value = null
  }
}

// Claude account is now managed globally in Settings — project-level picker removed.

const editName = ref('')
// Guards auto-save so initial population of the edit fields (from `project`
// and `loadRepos`) doesn't trigger a write.
const overviewReady = ref(false)
let saveTimer: ReturnType<typeof setTimeout> | null = null

const repos = ref<Repo[]>([])
const reposLoading = ref(false)

const newRepoUrl = ref('')
const newRepoName = ref('')
const newRepoProvider = ref<'github' | 'gitlab'>('github')
const newRepoOwner = ref('')
const newRepoRepo = ref('')
const newRepoGitlabPath = ref('')
const newRepoGitlabId = ref('')
const addingRepo = ref(false)

// Live-parse the pasted URL and populate the underlying repo fields. Invalid or
// invalid input clears the derived fields so the preview and Add button always
// reflect exactly what's in the box.
watch(newRepoUrl, (url) => {
  const parsed = parseRepoUrl(url)
  newRepoProvider.value = parsed?.provider ?? 'github'
  newRepoName.value = parsed?.name ?? ''
  newRepoOwner.value = parsed?.github_owner ?? ''
  newRepoRepo.value = parsed?.github_repo ?? ''
  newRepoGitlabPath.value = parsed?.gitlab_project_path ?? ''
  newRepoGitlabId.value = ''
})

// Enough provider-specific coordinates to identify a repo.
const repoFieldsValid = computed(() => {
  if (!newRepoName.value.trim()) return false
  return newRepoProvider.value === 'gitlab'
    ? !!newRepoGitlabPath.value.trim()
    : !!(newRepoOwner.value.trim() && newRepoRepo.value.trim())
})

// The repo being entered already exists in this project.
const isDuplicateRepo = computed(() => {
  if (!repoFieldsValid.value) return false
  const key = repoKey({
    provider: newRepoProvider.value,
    github_owner: newRepoOwner.value,
    github_repo: newRepoRepo.value,
    gitlab_project_path: newRepoGitlabPath.value,
  })
  return repos.value.some(r => repoKey(r) === key)
})

// Ready to add: valid coordinates and not a duplicate.
const canAddRepo = computed(() => repoFieldsValid.value && !isDuplicateRepo.value)

// URL typed but not yet a valid repo link — used to show a gentle hint.
const repoUrlInvalid = computed(() => !!newRepoUrl.value.trim() && !repoFieldsValid.value)

const togglingSkillId = ref<string | null>(null)
// Unified list of every skill with its per-project applied state (see ruleItems).
const skillItems = computed(() =>
  skillsStore.skills.map(s => {
    const applied = appliedSkills.value.find(a => a.skill_id === s.id)
    return {
      ...s,
      applied: !!applied,
      manual: applied?.manual ?? false,
      from_group: applied?.from_group ?? false,
      has_claude: applied?.has_claude ?? false,
      has_codex: applied?.has_codex ?? false,
    }
  })
)

onMounted(async () => {
  if (projectStore.projects.length === 0) {
    await projectStore.fetchProjects()
  }
  if (skillsStore.skills.length === 0) {
    await skillsStore.fetchSkills()
  }
  if (rulesStore.rules.length === 0) {
    await rulesStore.fetchRules()
  }
  if (ghStore.accounts.length === 0) {
    await ghStore.fetch()
  }
  void boardsStore.fetch()
  if (glStore.accounts.length === 0) {
    await glStore.fetch()
  }
  if (awsStore.accounts.length === 0) {
    await awsStore.fetch()
  }
  if (azureStore.accounts.length === 0) {
    await azureStore.fetch()
  }
  if (cloudflareStore.accounts.length === 0) {
    await cloudflareStore.fetch()
  }
  if (claudeStore.accounts.length === 0) {
    await claudeStore.fetch()
  }
  if (codexStore.accounts.length === 0) {
    void codexStore.fetch()
  }
  await appSettings.ensureLoaded()
  await loadAppliedSkills()
  await loadAppliedRules()
  await loadGroupStates('skill')
  await loadGroupStates('rule')
  await loadProjectMcpServers()
  await serversStore.fetchServers()
  await loadProjectServers()
  await projectStore.fetchConflicts()
  await projectStore.fetchRuleConflicts()
  await loadRepos()
  overviewReady.value = true
})

async function loadRepos() {
  reposLoading.value = true
  try {
    repos.value = await projectStore.listRepos(projectId.value)
  } finally {
    reposLoading.value = false
  }
}

watch(project, (p) => {
  if (p) {
    editName.value = p.name
  }
}, { immediate: true })

async function loadAppliedSkills() {
  loadingSkills.value = true
  try {
    appliedSkills.value = await projectStore.getAppliedSkills(projectId.value)
  } finally {
    loadingSkills.value = false
  }
  await loadInstructionWarnings()
}

async function autoSaveProject() {
  if (!project.value) return
  let changed = false
  try {
    if (
      editName.value.trim() &&
      editName.value !== project.value.name
    ) {
      await projectStore.updateProject({
        id: projectId.value,
        name: editName.value,
      })
      changed = true
    }
    if (changed) toast.success(t('projectDetail.toastSaved'))
  } catch (e) {
    toast.error(String(e))
  }
}

function scheduleSave() {
  if (!overviewReady.value) return
  if (saveTimer) clearTimeout(saveTimer)
  saveTimer = setTimeout(autoSaveProject, 500)
}

watch(editName, scheduleSave)

async function handleRemoveRepo(id: string) {
  if (!(await confirm({
    title: t('projectDetail.confirmRemoveRepoTitle'),
    message: t('projectDetail.confirmRemoveRepoMessage'),
    confirmLabel: t('common.remove'),
  }))) return
  try {
    await projectStore.removeRepo(id)
    await loadRepos()
    toast.success(t('projectDetail.toastRepoRemoved'))
  } catch (e) {
    toast.error(String(e))
  }
}

function handleOpenRepo(repo: Repo) {
  const url = repoWebUrl(repo)
  if (!url) return
  openUrl(url).catch(() => { /* opener unavailable */ })
}

async function handleAddRepo() {
  if (!canAddRepo.value) {
    if (isDuplicateRepo.value) toast.error(t('projectDetail.toastRepoExists'))
    return
  }
  addingRepo.value = true
  try {
    const isGitlab = newRepoProvider.value === 'gitlab'
    await projectStore.addRepo({
      project_id: projectId.value,
      name: newRepoName.value.trim(),
      path: project.value?.path ?? '',
      provider: newRepoProvider.value,
      github_owner: isGitlab ? undefined : newRepoOwner.value || undefined,
      github_repo: isGitlab ? undefined : newRepoRepo.value || undefined,
      gitlab_project_path: isGitlab ? newRepoGitlabPath.value || null : null,
      gitlab_project_id: isGitlab && newRepoGitlabId.value.trim()
        ? Number(newRepoGitlabId.value.trim())
        : null,
    })
    newRepoUrl.value = ''
    newRepoName.value = ''
    newRepoProvider.value = 'github'
    newRepoOwner.value = ''
    newRepoRepo.value = ''
    newRepoGitlabPath.value = ''
    newRepoGitlabId.value = ''
    await loadRepos()
    toast.success(t('projectDetail.toastRepoAdded'))
  } catch (e) {
    toast.error(String(e))
  } finally {
    addingRepo.value = false
  }
}

/** Info toast: the link is saved, but this project's folder isn't on this machine yet. */
function savedWithoutFolderMessage() {
  return t('misc.savedWithoutFolder.one', { project: project.value?.name ?? '' })
}

// The switch owns the direct link only: turning it off on a skill a group also provides leaves the
// skill in place (the group still wants it), it just stops being hand-picked.
async function handleToggleSkill(skill: { id: string; manual: boolean }) {
  togglingSkillId.value = skill.id
  try {
    let folderMissing = false
    if (skill.manual) {
      await projectStore.removeSkillFromProject(projectId.value, skill.id)
    } else {
      folderMissing = (await projectStore.applySkill(projectId.value, skill.id))?.folder_missing ?? false
    }
    // One skill can complete or break a group, so the group rows have to follow — in parallel, so
    // the row isn't frozen for two round trips.
    await Promise.all([loadAppliedSkills(), loadGroupStates('skill')])
    if (folderMissing) toast.info(savedWithoutFolderMessage(), 5000)
    else toast.success(t('projectDetail.toastSaved'))
  } catch (e) {
    toast.error(String(e))
  } finally {
    togglingSkillId.value = null
  }
}

</script>

<template>
  <div class="@container/screen flex flex-col h-full">
    <!-- Header -->
    <PageHeader :title="project?.name ?? t('projectDetail.projectFallback')">
      <template #leading>
        <BackToRunButton />
        <span class="text-subtle-foreground">/</span>
      </template>
      <template #meta>
        <span
          v-if="project"
          class="min-w-0 text-meta text-muted-foreground font-mono truncate hidden @[48rem]/page-header:inline"
          :title="project.path"
        >{{ project.path }}</span>
      </template>
    </PageHeader>

    <div v-if="!project" class="flex-1 flex items-center justify-center text-muted-foreground text-sm">
      {{ t('projectDetail.projectNotFound') }}
    </div>

    <div v-else class="flex-1 flex min-h-0">
      <!-- Section nav (icons only in a narrow pane) -->
      <nav class="w-12 shrink-0 border-r border-border/60 p-1.5 overflow-auto @[40rem]/screen:w-48 @[40rem]/screen:p-3">
        <button
          v-for="s in SECTIONS"
          :key="s.id"
          class="w-full flex items-center justify-center gap-2.5 px-0 py-2 mb-0.5 text-xs rounded-md transition-colors cursor-pointer text-left @[40rem]/screen:justify-start @[40rem]/screen:px-2.5"
          :title="t('projectDetail.sections.' + s.id)"
          :aria-label="t('projectDetail.sections.' + s.id)"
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
        <!-- Conflict banner -->
        <Banner
          v-if="totalConflicts > 0 && activeTab !== 'conflicts'"
          tone="warning"
          class="mx-3 mt-4 @[40rem]/screen:mx-6"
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

        <!-- Overview tab -->
        <div v-if="activeTab === 'overview'" class="max-w-lg space-y-4">
          <!-- General card -->
          <Card body-class="p-4 space-y-4">
            <template #header>
              <Settings class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
              <span class="text-xs font-semibold">{{ t('projectDetail.general') }}</span>
            </template>
            <div class="space-y-1.5">
              <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('projectDetail.projectNameLabel') }}</label>
              <Input v-model="editName" size="sm" />
            </div>
            <div class="space-y-1.5">
              <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('projectDetail.pathLabel') }}</label>
              <p class="text-meta text-muted-foreground font-mono break-all">{{ project.path }}</p>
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
                    :placeholder="t('projectDetail.repoUrlPlaceholder')"
                    @keydown.enter="canAddRepo && handleAddRepo()"
                  />
                </div>
                <Button
                  size="sm"
                  :disabled="addingRepo || !canAddRepo"
                  @click="handleAddRepo"
                >
                  <Plus class="h-3.5 w-3.5" :stroke-width="2" />
                  {{ addingRepo ? t('projectDetail.adding') : t('common.add') }}
                </Button>
              </div>

              <!-- Parsed preview: what will be added -->
              <div
                v-if="repoFieldsValid"
                class="flex items-center gap-1.5 flex-wrap text-meta px-0.5"
              >
                <Badge :tone="newRepoProvider === 'gitlab' ? 'warning' : 'info'" size="xs">
                  <component :is="newRepoProvider === 'gitlab' ? Gitlab : Github" class="h-2.5 w-2.5" :stroke-width="2" />
                  {{ newRepoProvider === 'gitlab' ? 'GitLab' : 'GitHub' }}
                </Badge>
                <span class="font-mono text-muted-foreground truncate">
                  {{ newRepoProvider === 'gitlab' ? newRepoGitlabPath : `${newRepoOwner}/${newRepoRepo}` }}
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
            <div v-if="reposLoading" class="space-y-2 border-t border-border/60 pt-3">
              <div v-for="i in 2" :key="i" class="h-12 rounded-md bg-muted animate-pulse" />
            </div>

            <div v-else-if="repos.length" class="border-t border-border/60 pt-3 space-y-1.5">
              <div
                v-for="repo in repos"
                :key="repo.id"
                class="flex items-center gap-2 border border-border rounded-md px-3 py-2"
              >
                <component
                  :is="(repo.provider ?? 'github') === 'gitlab' ? Gitlab : Github"
                  class="h-3.5 w-3.5 shrink-0 text-muted-foreground"
                  :stroke-width="1.75"
                />
                <div class="min-w-0 flex-1">
                  <button
                    v-if="repoWebUrl(repo)"
                    type="button"
                    class="group/repo flex items-center gap-1 max-w-full text-xs font-medium truncate text-left hover:text-primary transition-colors cursor-pointer"
                    :title="t('projectDetail.openRepo', { url: repoWebUrl(repo) })"
                    @click="handleOpenRepo(repo)"
                  >
                    <span class="truncate group-hover/repo:underline">{{ repo.name }}</span>
                    <ExternalLink class="h-3 w-3 shrink-0 opacity-0 group-hover/repo:opacity-100 group-focus-within/repo:opacity-100 transition-opacity" :stroke-width="2" />
                  </button>
                  <p v-else class="text-xs font-medium truncate">{{ repo.name }}</p>
                  <p class="text-meta text-muted-foreground font-mono truncate">
                    {{ (repo.provider ?? 'github') === 'gitlab'
                      ? (repo.gitlab_project_path || '—')
                      : ((repo.github_owner && repo.github_repo) ? `${repo.github_owner}/${repo.github_repo}` : '—') }}
                  </p>
                </div>
                <Button
                  variant="destructive-ghost"
                  size="icon-sm"
                  class="shrink-0"
                  :title="t('projectDetail.removeRepo')"
                  @click="handleRemoveRepo(repo.id)"
                >
                  <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
                </Button>
              </div>
            </div>
          </Card>

          <ProjectWorktreeSettings :project-id="project.id" />
        </div>

        <!-- Skills tab -->
        <div v-if="activeTab === 'skills'" class="max-w-lg space-y-5">
          <ProjectGroupToggles
            kind="skill"
            :groups="skillGroupStates"
            :toggling="togglingGroupId"
            @toggle="handleToggleGroup('skill', $event)"
            @reapply="handleReapplyGroup('skill', $event)"
          />
          <Banner v-if="instructionWarnings.length > 0" tone="warning">
            <p class="font-medium text-warning">{{ t('projectDetail.instructionWarningsTitle') }}</p>
            <p
              v-for="(w, i) in instructionWarnings"
              :key="i"
              class="mt-1 leading-relaxed"
            >{{ instructionWarningText(w) }}</p>
          </Banner>
          <Card>
            <template #header>
              <Puzzle class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
              <span class="text-xs font-semibold">{{ t('projectDetail.skills') }}</span>
              <span
                v-if="appliedSkills.length > 0"
                class="flex h-4 min-w-4 items-center justify-center rounded-full bg-muted px-1 text-2xs font-medium text-muted-foreground leading-none"
              >{{ appliedSkills.length }}</span>
              <RouterLink to="/skills" class="ml-auto text-meta text-primary hover:underline">{{ t('projectDetail.manage') }}</RouterLink>
            </template>

            <!-- Loading -->
            <div v-if="loadingSkills" class="divide-y divide-border/50">
              <div v-for="i in 2" :key="i" class="flex items-center gap-3 px-4 py-3">
                <div class="flex-1 space-y-1.5">
                  <div class="h-2.5 w-24 bg-muted animate-pulse rounded" />
                  <div class="h-2 w-36 bg-muted animate-pulse rounded" />
                </div>
                <div class="h-6 w-11 rounded-full bg-muted animate-pulse shrink-0" />
              </div>
            </div>

            <!-- Empty -->
            <div
              v-else-if="skillItems.length === 0"
              class="px-4 py-6 text-center text-xs text-muted-foreground"
            >
              {{ t('projectDetail.noSkillsPrefix') }}
              <RouterLink to="/skills" class="text-primary hover:underline">{{ t('projectDetail.createOne') }}</RouterLink>
              {{ t('projectDetail.toEnableHere') }}
            </div>

            <!-- Skill list with on/off toggles -->
            <div v-else class="divide-y divide-border/50">
              <div
                v-for="skill in skillItems"
                :key="skill.id"
                class="flex items-center gap-3 px-4 py-3"
              >
                <div class="flex-1 min-w-0">
                  <div class="flex items-center gap-1.5 flex-wrap">
                    <p class="text-xs font-medium font-mono truncate">{{ skill.name }}</p>
                    <Badge tone="neutral" size="xs" class="shrink-0 uppercase tracking-wide">
                      {{ targetLabel[skill.target] }}
                    </Badge>
                    <Badge v-if="skill.from_group" tone="info" size="xs" class="shrink-0">{{ t('groups.viaGroup') }}</Badge>
                    <Badge v-if="skill.has_claude" tone="primary" size="xs" class="shrink-0">.claude/skills</Badge>
                    <Badge v-if="skill.has_codex" tone="neutral" size="xs" class="shrink-0">.agents/skills</Badge>
                  </div>
                  <p v-if="skill.description" class="text-2xs text-muted-foreground truncate mt-0.5">{{ skill.description }}</p>
                </div>
                <!-- Controls the direct link; a skill a group provides stays applied either way. -->
                <ToggleSwitch
                  :checked="skill.manual ? true : skill.from_group ? 'mixed' : false"
                  :disabled="togglingSkillId === skill.id"
                  :loading="togglingSkillId === skill.id"
                  :label="skill.manual
                    ? t('projectDetail.disableForProject')
                    : skill.from_group ? t('groups.viaGroupHint') : t('projectDetail.enableForProject')"
                  @toggle="handleToggleSkill(skill)"
                />
              </div>
            </div>
          </Card>
        </div>

        <!-- Rules tab -->
        <div v-if="activeTab === 'rules'" class="max-w-lg space-y-5">
          <ProjectGroupToggles
            kind="rule"
            :groups="ruleGroupStates"
            :toggling="togglingGroupId"
            @toggle="handleToggleGroup('rule', $event)"
            @reapply="handleReapplyGroup('rule', $event)"
          />
          <Banner v-if="instructionWarnings.length > 0" tone="warning">
            <p class="font-medium text-warning">{{ t('projectDetail.instructionWarningsTitle') }}</p>
            <p
              v-for="(w, i) in instructionWarnings"
              :key="i"
              class="mt-1 leading-relaxed"
            >{{ instructionWarningText(w) }}</p>
          </Banner>
          <Card>
            <template #header>
              <ScrollText class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
              <span class="text-xs font-semibold">{{ t('projectDetail.rules') }}</span>
              <span
                v-if="appliedRules.length > 0"
                class="flex h-4 min-w-4 items-center justify-center rounded-full bg-muted px-1 text-2xs font-medium text-muted-foreground leading-none"
              >{{ appliedRules.length }}</span>
              <RouterLink to="/rules" class="ml-auto text-meta text-primary hover:underline">{{ t('projectDetail.manage') }}</RouterLink>
            </template>

            <!-- Loading -->
            <div v-if="loadingRules" class="divide-y divide-border/50">
              <div v-for="i in 2" :key="i" class="flex items-center gap-3 px-4 py-3">
                <div class="flex-1 space-y-1.5">
                  <div class="h-2.5 w-24 bg-muted animate-pulse rounded" />
                  <div class="h-2 w-36 bg-muted animate-pulse rounded" />
                </div>
                <div class="h-6 w-11 rounded-full bg-muted animate-pulse shrink-0" />
              </div>
            </div>

            <!-- Empty -->
            <div
              v-else-if="ruleItems.length === 0"
              class="px-4 py-6 text-center text-xs text-muted-foreground"
            >
              {{ t('projectDetail.noRulesPrefix') }}
              <RouterLink to="/rules" class="text-primary hover:underline">{{ t('projectDetail.createOne') }}</RouterLink>
              {{ t('projectDetail.toEnableHere') }}
            </div>

            <!-- Rule list with on/off toggles -->
            <div v-else class="divide-y divide-border/50">
              <div
                v-for="rule in ruleItems"
                :key="rule.id"
                class="flex items-center gap-3 px-4 py-3"
              >
                <div class="flex-1 min-w-0">
                  <div class="flex items-center gap-1.5 flex-wrap">
                    <p class="text-xs font-medium font-mono truncate">{{ rule.name }}</p>
                    <Badge tone="neutral" size="xs" class="shrink-0 uppercase tracking-wide">
                      {{ targetLabel[rule.target] }}
                    </Badge>
                    <Badge v-if="rule.from_group" tone="info" size="xs" class="shrink-0">{{ t('groups.viaGroup') }}</Badge>
                    <Badge v-if="rule.has_claude" tone="primary" size="xs" class="shrink-0">.claude/rules</Badge>
                    <Badge v-if="rule.has_codex" tone="neutral" size="xs" class="shrink-0">{{ rule.codex_skill ? '.agents/skills' : 'AGENTS.md' }}</Badge>
                  </div>
                  <p v-if="rule.description" class="text-2xs text-muted-foreground truncate mt-0.5">{{ rule.description }}</p>
                </div>
                <!-- Controls the direct link; a rule a group provides stays applied either way. -->
                <ToggleSwitch
                  :checked="rule.manual ? true : rule.from_group ? 'mixed' : false"
                  :disabled="togglingRuleId === rule.id"
                  :loading="togglingRuleId === rule.id"
                  :label="rule.manual
                    ? t('projectDetail.disableForProject')
                    : rule.from_group ? t('groups.viaGroupHint') : t('projectDetail.enableForProject')"
                  @toggle="handleToggleRule(rule)"
                />
              </div>
            </div>
          </Card>
        </div>

        <!-- MCP Servers tab -->
        <div v-if="activeTab === 'mcp'" class="max-w-lg space-y-5">
          <Card>
            <template #header>
              <Server class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
              <span class="text-xs font-semibold">{{ t('projectDetail.mcpServers') }}</span>
              <span
                v-if="mcpServers.filter(s => s.enabled_for_project).length > 0"
                class="flex h-4 min-w-4 items-center justify-center rounded-full bg-muted px-1 text-2xs font-medium text-muted-foreground leading-none"
              >{{ mcpServers.filter(s => s.enabled_for_project).length }}</span>
              <RouterLink to="/mcp" class="ml-auto text-meta text-primary hover:underline">{{ t('projectDetail.manage') }}</RouterLink>
            </template>

            <!-- Codex warning banner -->
            <Banner
              v-if="defaultIsCodex && mcpServers.some(s => s.transport === 'sse' && s.enabled_for_project)"
              tone="warning"
              class="mx-4 mt-4 leading-relaxed"
            >
              {{ t('projectDetail.codexWarning') }}
            </Banner>

            <!-- Built-in servers (on by default; off per project) -->
            <div v-if="!loadingMcp && builtinMcp.length" class="divide-y divide-border/50 border-b border-border/50">
              <div
                v-for="item in builtinMcp"
                :key="item.name"
                class="flex items-center gap-3 px-4 py-3"
              >
                <div class="flex-1 min-w-0">
                  <div class="flex items-center gap-1.5 flex-wrap">
                    <p class="text-xs font-medium font-mono truncate">{{ item.name }}</p>
                    <Badge tone="neutral" size="xs" class="shrink-0 uppercase tracking-wide">{{ t('projectDetail.builtinMcp') }}</Badge>
                    <Badge
                      v-if="!item.enabled_globally"
                      tone="neutral"
                      size="xs"
                      class="shrink-0"
                      :title="t('projectDetail.builtinMcpOffGloballyTitle')"
                    >{{ t('projectDetail.disabled') }}</Badge>
                  </div>
                  <p class="text-2xs text-muted-foreground truncate mt-0.5">mcp__{{ item.name }}__*</p>
                </div>
                <ToggleSwitch
                  :checked="item.enabled_for_project"
                  :disabled="togglingBuiltin !== null"
                  :loading="togglingBuiltin === item.name"
                  :label="item.enabled_for_project ? t('projectDetail.disableForProject') : t('projectDetail.enableForProject')"
                  @toggle="handleToggleBuiltinMcp(item)"
                />
              </div>
            </div>

            <!-- Loading -->
            <div v-if="loadingMcp" class="divide-y divide-border/50">
              <div v-for="i in 2" :key="i" class="flex items-center gap-3 px-4 py-3">
                <div class="flex-1 space-y-1.5">
                  <div class="h-2.5 w-24 bg-muted animate-pulse rounded" />
                  <div class="h-2 w-36 bg-muted animate-pulse rounded" />
                </div>
                <div class="h-6 w-11 rounded-full bg-muted animate-pulse shrink-0" />
              </div>
            </div>

            <!-- Empty -->
            <div
              v-else-if="mcpServers.length === 0"
              class="px-4 py-6 text-center text-xs text-muted-foreground"
            >
              {{ t('projectDetail.noMcpPrefix') }}
              <RouterLink to="/mcp" class="text-primary hover:underline">{{ t('projectDetail.createOne') }}</RouterLink>
              {{ t('projectDetail.toEnableHere') }}
            </div>

            <!-- Server list with on/off toggles -->
            <div v-else class="divide-y divide-border/50">
              <div
                v-for="server in mcpServers"
                :key="server.id"
                class="flex items-center gap-3 px-4 py-3"
              >
                <div class="flex-1 min-w-0">
                  <div class="flex items-center gap-1.5 flex-wrap">
                    <p class="text-xs font-medium font-mono truncate">{{ server.name }}</p>
                    <Badge tone="neutral" size="xs" class="shrink-0 uppercase tracking-wide">{{ server.transport }}</Badge>
                    <Badge v-if="!server.enabled" tone="neutral" size="xs" class="shrink-0">{{ t('projectDetail.disabled') }}</Badge>
                    <Badge
                      v-if="server.transport === 'sse' && defaultIsCodex"
                      tone="warning"
                      size="xs"
                      class="shrink-0"
                      :title="t('projectDetail.claudeOnlyTitle')"
                    >{{ t('projectDetail.claudeOnly') }}</Badge>
                  </div>
                  <p v-if="server.description" class="text-2xs text-muted-foreground truncate mt-0.5">{{ server.description }}</p>
                </div>
                <ToggleSwitch
                  :checked="server.enabled_for_project"
                  :disabled="savingMcp"
                  :loading="togglingMcpId === server.id"
                  :label="server.enabled_for_project ? t('projectDetail.disableForProject') : t('projectDetail.enableForProject')"
                  @toggle="handleToggleMcpServer(server)"
                />
              </div>
            </div>
          </Card>

          <ProjectConnectorsCard
            :connectors="connectorStore.byProject[projectId] ?? null"
            :error="connectorStore.projectErrors[projectId] ?? null"
            :access-errors="connectorErrors"
            :strict="connectorStore.list?.strict ?? true"
            @set-access="handleSetProjectConnector"
            @reload="loadProjectConnectors"
          />
        </div>

        <!-- Deploy tab (per-project VPS enable/disable) -->
        <div v-if="activeTab === 'deploy'" class="max-w-lg space-y-5">
          <Card>
            <template #header>
              <Rocket class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
              <span class="text-xs font-semibold">{{ t('projectDetail.deployTargets') }}</span>
              <span
                v-if="projectServers.length > 0"
                class="flex h-4 min-w-4 items-center justify-center rounded-full bg-muted px-1 text-2xs font-medium text-muted-foreground leading-none"
              >{{ projectServers.length }}</span>
              <RouterLink to="/servers" class="ml-auto text-meta text-primary hover:underline">{{ t('projectDetail.manage') }}</RouterLink>
            </template>

            <!-- Loading -->
            <div v-if="loadingDeploy" class="divide-y divide-border/50">
              <div v-for="i in 2" :key="i" class="flex items-center gap-3 px-4 py-3">
                <div class="flex-1 space-y-1.5">
                  <div class="h-2.5 w-24 bg-muted animate-pulse rounded" />
                  <div class="h-2 w-36 bg-muted animate-pulse rounded" />
                </div>
                <div class="h-6 w-11 rounded-full bg-muted animate-pulse shrink-0" />
              </div>
            </div>

            <!-- No VPS defined -->
            <div
              v-else-if="serversStore.items.length === 0"
              class="px-4 py-6 text-center text-xs text-muted-foreground"
            >
              {{ t('projectDetail.noVpsPrefix') }}
              <RouterLink to="/servers" class="text-primary hover:underline">{{ t('projectDetail.addOne') }}</RouterLink>
              {{ t('projectDetail.toEnableDeployments') }}
            </div>

            <!-- VPS list with on/off toggles -->
            <div v-else class="divide-y divide-border/50">
              <div
                v-for="server in serversStore.items"
                :key="server.id"
                class="flex items-center gap-3 px-4 py-3"
              >
                <div class="flex-1 min-w-0">
                  <div class="flex items-center gap-1.5 flex-wrap">
                    <p class="text-xs font-medium truncate">{{ server.label }}</p>
                    <Badge
                      v-if="enabledServerIds.has(server.id)"
                      tone="primary"
                      size="xs"
                      class="shrink-0 uppercase tracking-wide"
                    >{{ t('projectDetail.enabled') }}</Badge>
                    <Badge v-if="server.has_passphrase" tone="neutral" size="xs" class="shrink-0">{{ t('projectDetail.passphrase') }}</Badge>
                  </div>
                  <p class="text-2xs text-muted-foreground font-mono truncate mt-0.5">
                    {{ server.username }}@{{ server.host }}:{{ server.port }}
                  </p>
                </div>
                <ToggleSwitch
                  :checked="enabledServerIds.has(server.id)"
                  :disabled="togglingServerId !== null"
                  :loading="togglingServerId === server.id"
                  :label="enabledServerIds.has(server.id) ? t('projectDetail.disableForProject') : t('projectDetail.enableForProject')"
                  @toggle="handleToggleDeployServer(server)"
                />
              </div>
            </div>
          </Card>
        </div>

        <!-- GitHub tab -->
        <div v-if="activeTab === 'github'" class="max-w-lg space-y-4">
          <ProjectAccountsList
            provider="github"
            :accounts="githubAccountRows"
            :enabled-ids="project?.github_account_ids ?? []"
            :default-id="project?.github_account_id ?? null"
            :busy="busyGitAccountId"
            @toggle="(a, on) => handleToggleGitAccount('github', a, on)"
            @make-default="(a) => handleMakeDefaultGitAccount('github', a)"
          />
        </div>

        <!-- GitHub Project (V2 board) tab -->
        <div v-if="activeTab === 'board'" class="max-w-lg space-y-4">
          <Card>
            <template #header>
              <KanbanSquare class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
              <span class="text-xs font-semibold">{{ t('projectDetail.githubProjectBoard') }}</span>
              <RouterLink to="/settings?section=github" class="ml-auto text-meta text-primary hover:underline">{{ t('projectDetail.manage') }}</RouterLink>
            </template>
            <p class="px-4 pt-3 text-meta text-muted-foreground leading-relaxed">
              {{ t('projectDetail.boardIntro') }}
            </p>

            <div v-if="boardGroups.length === 0" class="px-4 py-5 text-center text-xs text-muted-foreground">
              {{ t('projectDetail.noBoards') }}
              <RouterLink to="/settings?section=github" class="text-primary hover:underline">{{ t('projectDetail.addInSettings') }}</RouterLink>
              {{ t('projectDetail.toLinkHere') }}
            </div>

            <template v-else>
            <div v-for="group in boardGroups" :key="group.account.id" class="mt-2 border-t border-border/50">
              <div class="px-4 pt-2 text-2xs font-medium uppercase tracking-wider text-muted-foreground">
                {{ group.account.label }}<span v-if="group.account.username" class="normal-case font-mono"> · @{{ group.account.username }}</span>
              </div>
              <div class="divide-y divide-border/50">
                <div v-for="board in group.boards" :key="board.id" class="flex items-center gap-3 px-4 py-3">
                  <div class="flex-1 min-w-0">
                    <p class="text-xs font-medium truncate">{{ board.title || board.url }}</p>
                    <p class="text-2xs text-muted-foreground font-mono truncate mt-0.5">{{ board.url }}</p>
                  </div>
                  <ToggleSwitch
                    :checked="project?.github_board_id === board.id"
                    :disabled="busyBoard !== null"
                    :loading="busyBoard === board.id"
                    :label="project?.github_board_id === board.id ? t('projectDetail.disableForProject') : t('projectDetail.enableForProject')"
                    @toggle="toggleBoard(board.id, project?.github_board_id !== board.id)"
                  />
                </div>
              </div>
            </div>
            </template>
          </Card>
        </div>

        <!-- GitLab tab -->
        <div v-if="activeTab === 'gitlab'" class="max-w-lg space-y-4">
          <ProjectAccountsList
            provider="gitlab"
            :accounts="gitlabAccountRows"
            :enabled-ids="project?.gitlab_account_ids ?? []"
            :default-id="project?.gitlab_account_id ?? null"
            :busy="busyGitAccountId"
            @toggle="(a, on) => handleToggleGitAccount('gitlab', a, on)"
            @make-default="(a) => handleMakeDefaultGitAccount('gitlab', a)"
          />
        </div>

        <!-- AWS tab -->
        <div v-if="activeTab === 'aws'" class="max-w-lg space-y-4">
          <ProjectAccountsList
            provider="aws"
            :accounts="awsAccountRows"
            :enabled-ids="project?.aws_account_ids ?? []"
            :default-id="project?.aws_account_id ?? null"
            :busy="busyCloudAccountId"
            @toggle="(a, on) => handleToggleCloudAccount('aws', a, on)"
            @make-default="(a) => handleMakeDefaultCloudAccount('aws', a)"
          />
        </div>

        <!-- Azure tab -->
        <div v-if="activeTab === 'azure'" class="max-w-lg space-y-4">
          <ProjectAccountsList
            provider="azure"
            :accounts="azureAccountRows"
            :enabled-ids="project?.azure_account_ids ?? []"
            :default-id="project?.azure_account_id ?? null"
            :busy="busyCloudAccountId"
            @toggle="(a, on) => handleToggleCloudAccount('azure', a, on)"
            @make-default="(a) => handleMakeDefaultCloudAccount('azure', a)"
          />
        </div>

        <!-- Cloudflare tab -->
        <div v-if="activeTab === 'cloudflare'" class="max-w-lg space-y-4">
          <ProjectAccountsList
            provider="cloudflare"
            :accounts="cloudflareAccountRows"
            :enabled-ids="project?.cloudflare_account_ids ?? []"
            :default-id="project?.cloudflare_account_id ?? null"
            :busy="busyCloudAccountId"
            @toggle="(a, on) => handleToggleCloudAccount('cloudflare', a, on)"
            @make-default="(a) => handleMakeDefaultCloudAccount('cloudflare', a)"
          />
        </div>

        <!-- Claude account tab: account is now managed globally in Settings -->
        <div v-if="activeTab === 'claude'" class="max-w-lg space-y-4">
          <Card body-class="p-4 space-y-4">
            <template #header>
              <UserCircle class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
              <span class="text-xs font-semibold">{{ t('projectDetail.linkedClaudeAccount') }}</span>
            </template>
            <p class="text-meta text-muted-foreground leading-relaxed">
              {{ t('projectDetail.claudeAccountHint') }}
              <RouterLink to="/settings?section=claude" class="text-primary hover:underline">{{ t('projectDetail.settings') }}</RouterLink>.
            </p>
          </Card>
        </div>

        <!-- Codex account tab: account is managed globally in Settings -->
        <div v-if="activeTab === 'codex'" class="max-w-lg space-y-4">
          <Card body-class="p-4 space-y-4">
            <template #header>
              <Globe class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
              <span class="text-xs font-semibold">{{ t('projectDetail.codexAccountGlobal') }}</span>
            </template>
            <Banner tone="info">
              <div class="space-y-1">
                <div>
                  {{ t('projectDetail.codexAccountHint') }}
                  <template v-if="codexStore.accounts.length">
                    <strong>{{ codexStore.accounts.find(a => a.is_default)?.label ?? '—' }}</strong>
                    <span v-if="codexStore.accounts.find(a => a.is_default)?.email" class="text-muted-foreground"> · {{ codexStore.accounts.find(a => a.is_default)?.email }}</span>
                    <span v-if="codexStore.accounts.find(a => a.is_default)?.plan_type" class="text-muted-foreground"> · {{ codexPlanLabel(codexStore.accounts.find(a => a.is_default)?.plan_type) }}</span>
                  </template>
                  {{ t('projectDetail.codexAccountHintSuffix') }}
                </div>
                <RouterLink to="/settings?section=codex" class="text-primary hover:underline text-xs">{{ t('projectDetail.openCodexSettings') }}</RouterLink>
              </div>
            </Banner>
            <template v-if="codexStore.accounts.length">
              <div
                class="flex items-center justify-between gap-2 rounded-md border border-border p-2.5"
                v-for="acc in codexStore.accounts.filter(a => a.is_default)"
                :key="acc.id"
              >
                <div>
                  <div class="text-sm font-semibold">
                    {{ acc.label }}
                    <span class="inline-flex items-center gap-0.5 text-2xs text-primary font-medium ml-1">
                      <Star class="h-2.5 w-2.5" fill="currentColor" :stroke-width="2" />
                      {{ t('projectDetail.settings') }}
                    </span>
                    <Badge v-if="acc.plan_type" size="sm" tone="primary" class="ml-1">{{ codexPlanLabel(acc.plan_type) }}</Badge>
                  </div>
                  <div class="text-meta text-muted-foreground">{{ acc.email }}</div>
                </div>
                <Badge size="sm" :tone="acc.status === 'ready' ? 'success' : acc.status === 'needs_login' ? 'warning' : 'neutral'">
                  {{ t(`settings.codex.status.${acc.status}`) }}
                </Badge>
              </div>
            </template>
            <p v-else class="text-meta text-muted-foreground">{{ t('projectDetail.codexAccountNoAccounts') }}</p>
          </Card>
        </div>

        <!-- Tool Permissions tab -->
        <div v-if="activeTab === 'tools'" class="max-w-lg space-y-5">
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
                >
                  <p class="flex-1 min-w-0 text-xs font-mono truncate" :title="tool">{{ tool }}</p>
                  <Badge tone="success" size="xs" class="shrink-0">{{ t('projectDetail.allow') }}</Badge>
                  <Button variant="ghost" size="xs" class="shrink-0" :title="t('projectDetail.flipToDeny')" @click="flipTool(tool, 'deny')">→ {{ t('projectDetail.deny') }}</Button>
                  <Button variant="destructive-ghost" size="icon-sm" class="shrink-0" :title="t('projectDetail.revoke')" @click="revokeTool(tool)">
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
                >
                  <p class="flex-1 min-w-0 text-xs font-mono truncate" :title="tool">{{ tool }}</p>
                  <Badge tone="error" size="xs" class="shrink-0">{{ t('projectDetail.deny') }}</Badge>
                  <Button variant="ghost" size="xs" class="shrink-0" :title="t('projectDetail.flipToAllow')" @click="flipTool(tool, 'allow')">→ {{ t('projectDetail.allow') }}</Button>
                  <Button variant="destructive-ghost" size="icon-sm" class="shrink-0" :title="t('projectDetail.revoke')" @click="revokeTool(tool)">
                    <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
                  </Button>
                </div>
              </div>
              <p v-else class="text-meta text-muted-foreground">{{ t('projectDetail.noTools') }}</p>
            </div>
          </Card>
        </div>

        <!-- Conflicts tab -->
        <div v-if="activeTab === 'conflicts'" class="max-w-lg space-y-3">
          <!-- Skill conflicts -->
          <Card
            v-for="conflict in projectConflicts"
            :key="conflict.id"
            class="border-warning/20"
            bodyClass="p-4"
          >
            <div class="flex items-start gap-3 mb-3">
              <GitMerge class="h-4 w-4 text-warning mt-0.5 shrink-0" :stroke-width="1.75" />
              <div>
                <div class="flex items-center gap-1.5">
                  <p class="text-sm font-mono font-medium">{{ conflict.skill_name }}</p>
                  <Badge tone="neutral" size="xs" class="uppercase tracking-wide">
                    {{ t('projectDetail.conflictSkillBadge', { path: conflict.engine === 'codex' ? '.codex/skills' : '.claude/skills' }) }}
                  </Badge>
                </div>
                <p class="text-xs text-muted-foreground mt-0.5">
                  {{ t('projectDetail.localChangesDetected', { date: new Date(conflict.detected_at).toLocaleDateString() }) }}
                </p>
              </div>
            </div>
            <div class="flex gap-2">
              <Button
                class="flex-1"
                @click="projectStore.resolveConflict(conflict.id, true); projectStore.fetchConflicts()"
              >
                {{ t('projectDetail.overwriteWithCentral') }}
              </Button>
              <Button
                variant="outline"
                class="flex-1"
                @click="projectStore.resolveConflict(conflict.id, false); projectStore.fetchConflicts()"
              >
                {{ t('projectDetail.keepLocal') }}
              </Button>
            </div>
          </Card>

          <!-- Rule conflicts -->
          <Card
            v-for="conflict in projectRuleConflicts"
            :key="conflict.id"
            class="border-warning/20"
            bodyClass="p-4"
          >
            <div class="flex items-start gap-3 mb-3">
              <GitMerge class="h-4 w-4 text-warning mt-0.5 shrink-0" :stroke-width="1.75" />
              <div>
                <div class="flex items-center gap-1.5">
                  <p class="text-sm font-mono font-medium">{{ conflict.rule_name }}</p>
                  <Badge tone="neutral" size="xs" class="uppercase tracking-wide">
                    {{ t('projectDetail.conflictRuleBadge', { path: conflict.engine === 'claude' ? '.claude/rules' : 'AGENTS.md' }) }}
                  </Badge>
                </div>
                <p class="text-xs text-muted-foreground mt-0.5">
                  {{ t('projectDetail.localChangesDetected', { date: new Date(conflict.detected_at).toLocaleDateString() }) }}
                </p>
              </div>
            </div>
            <div class="flex gap-2">
              <Button
                class="flex-1"
                @click="projectStore.resolveRuleConflict(conflict.id, true)"
              >
                {{ t('projectDetail.overwriteWithCentral') }}
              </Button>
              <Button
                variant="outline"
                class="flex-1"
                @click="projectStore.resolveRuleConflict(conflict.id, false)"
              >
                {{ t('projectDetail.keepLocal') }}
              </Button>
            </div>
          </Card>
        </div>

        </div>
      </div>
    </div>
  </div>
</template>
