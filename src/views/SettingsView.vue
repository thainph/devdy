<script setup lang="ts">
// Settings: the frame (header, section menu, panel) and the shared loads. Each
// section is its own component (src/components/settings/*Tab.vue and the
// feature settings components), fetched on first use; the app-settings form
// they edit is created here and provided to them (settingsForm.ts).
import { ref, onMounted, onUnmounted, computed, watch, provide, defineAsyncComponent } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { useI18n } from 'vue-i18n'
import { useRoute, useRouter } from 'vue-router'
import { PageHeader } from '@/components/ui'
import SettingsNav from '@/components/settings/SettingsNav.vue'
import { createSettingsForm, SETTINGS_FORM_KEY } from '@/components/settings/settingsForm'
import { useGithubAccountsStore } from '@/stores/githubAccounts'
import { useGithubBoardsStore } from '@/stores/githubBoards'
import { useProjectsStore } from '@/stores/projects'
import { useGitlabAccountsStore } from '@/stores/gitlabAccounts'
import { useAwsAccountsStore } from '@/stores/awsAccounts'
import { DEFAULT_SETTINGS_SECTION, desktopSectionFromQuery, desktopSettingsGroups, type SettingsSectionId } from '@/lib/settingsSections'
import { useAzureAccountsStore } from '@/stores/azureAccounts'
import { useCloudflareAccountsStore } from '@/stores/cloudflareAccounts'
import { useClaudeAccountsStore } from '@/stores/claudeAccounts'
import { useCodexAccountsStore } from '@/stores/codexAccounts'
import { useEnginesStore } from '@/stores/engines'
import { useBudgetStore } from '@/stores/budget'
import { useModelCatalogStore } from '@/stores/modelCatalog'
import { useClaudeConnectorsStore } from '@/stores/claudeConnectors'

const GeneralTab = defineAsyncComponent(() => import('@/components/settings/GeneralTab.vue'))
const WindowTabsSettings = defineAsyncComponent(() => import('@/components/surfaces/WindowTabsSettings.vue'))
const GoogleTab = defineAsyncComponent(() => import('@/components/settings/GoogleTab.vue'))
const GithubTab = defineAsyncComponent(() => import('@/components/settings/GithubTab.vue'))
const GitlabTab = defineAsyncComponent(() => import('@/components/settings/GitlabTab.vue'))
const AwsTab = defineAsyncComponent(() => import('@/components/settings/AwsTab.vue'))
const AzureAccountsSettings = defineAsyncComponent(() => import('@/components/AzureAccountsSettings.vue'))
const CloudflareAccountsSettings = defineAsyncComponent(() => import('@/components/CloudflareAccountsSettings.vue'))
const ClaudeTab = defineAsyncComponent(() => import('@/components/settings/ClaudeTab.vue'))
const CodexTab = defineAsyncComponent(() => import('@/components/settings/CodexTab.vue'))
const EngineTab = defineAsyncComponent(() => import('@/components/settings/EngineTab.vue'))
const AiTab = defineAsyncComponent(() => import('@/components/settings/AiTab.vue'))
const UsageTab = defineAsyncComponent(() => import('@/components/settings/UsageTab.vue'))
const PromptsTab = defineAsyncComponent(() => import('@/components/settings/PromptsTab.vue'))
const DevicesSettings = defineAsyncComponent(() => import('@/components/DevicesSettings.vue'))
const SettingsBackup = defineAsyncComponent(() => import('@/components/SettingsBackup.vue'))
const StorageSettings = defineAsyncComponent(() => import('@/components/settings/StorageSettings.vue'))
const FocusSettings = defineAsyncComponent(() => import('@/components/FocusSettings.vue'))
const InboxApiSettings = defineAsyncComponent(() => import('@/components/InboxApiSettings.vue'))
const SlackSettings = defineAsyncComponent(() => import('@/components/settings/SlackSettings.vue'))
const BrowserSettings = defineAsyncComponent(() => import('@/components/settings/BrowserSettings.vue'))
const DiscordSettings = defineAsyncComponent(() => import('@/components/settings/DiscordSettings.vue'))

const { t } = useI18n()
const budget = useBudgetStore()
const modelCatalog = useModelCatalogStore()
const connectorStore = useClaudeConnectorsStore()
const enginesStore = useEnginesStore()

// The app-settings form every section edits; the sections render once it has loaded.
const form = createSettingsForm()
provide(SETTINGS_FORM_KEY, form)
const { loading } = form

// The detailed subscription plan-usage breakdown now lives in the Stats view.
// Settings keeps the `plan_usage_updated` listener only to keep the budget badge
// (which derives from the same /usage data) in sync.
let unlistenPlanUsage: UnlistenFn | null = null
let unlistenBudgetStatus: UnlistenFn | null = null
let unlistenDefaultChanged: UnlistenFn | null = null
let unlistenCodexDefaultChanged: UnlistenFn | null = null

const SETTINGS_GROUPS = desktopSettingsGroups()
const activeSection = ref<SettingsSectionId>(DEFAULT_SETTINGS_SECTION)

// Allow deep-linking to a specific section via `/settings?section=google` (used
// by the "Google settings" button on the MCP Servers screen's built-in row).
const route = useRoute()
const router = useRouter()
watch(activeSection, (id) => { if (id === 'ai') void connectorStore.fetchConnectors() })
const sectionFromRoute = () => desktopSectionFromQuery(route.query.section)
function applySectionFromRoute() {
  activeSection.value = sectionFromRoute() ?? activeSection.value
}
applySectionFromRoute()
watch(() => route.query.section, applySectionFromRoute)
// Keep a deep link in step with the section picked since: otherwise following the
// same link again is a navigation to where we already are, and does nothing.
watch(activeSection, (id) => {
  const linked = sectionFromRoute()
  if (linked && linked !== id) router.replace({ query: { ...route.query, section: id } }).catch(() => {})
})

// Account stores: loaded here (before the sections show) and counted in the menu.
const ghStore = useGithubAccountsStore()
const ghBoardsStore = useGithubBoardsStore()
const projectsStore = useProjectsStore()
const glStore = useGitlabAccountsStore()
const awsStore = useAwsAccountsStore()
const claudeStore = useClaudeAccountsStore()
const codexStore = useCodexAccountsStore()

const ghCount = computed(() => ghStore.accounts.length)
const glCount = computed(() => glStore.accounts.length)
const awsCount = computed(() => awsStore.accounts.length)
// The Azure section component owns its own fetch; the store is shared for the badge.
const azureStore = useAzureAccountsStore()
const azureCount = computed(() => azureStore.accounts.length)
const cloudflareStore = useCloudflareAccountsStore()
const cloudflareCount = computed(() => cloudflareStore.accounts.length)

onMounted(async () => {
  try {
    await form.load()
    await ghStore.fetch()
    // Boards list under each account; projects give the "used by N" counts.
    void ghBoardsStore.fetch()
    void projectsStore.fetchProjects()
    await glStore.fetch()
    await awsStore.fetch()
    await claudeStore.fetch()
    budget.refresh()
    unlistenPlanUsage = await listen<{ provider?: string; account_id?: string }>('plan_usage_updated', (e) => {
      if (e.payload?.provider === 'codex') {
        if (e.payload.account_id) void codexStore.fetchBudget(e.payload.account_id)
        void codexStore.fetchBalance()
      } else {
        void claudeStore.fetchBalance()
        if (!budget.refreshingPlan) budget.refresh()
      }
    })
    unlistenBudgetStatus = await listen('budget_status_updated', () => budget.refresh())
    // Auto-balancer swapped the default account → refresh the list + star + badge.
    unlistenDefaultChanged = await listen('claude_default_changed', () => claudeStore.fetch())
    // Codex accounts
    await codexStore.fetch()
    unlistenCodexDefaultChanged = await listen('codex_default_changed', () => codexStore.fetch())
    // Hydrate the persisted model caches (no discovery — refresh is manual).
    modelCatalog.ensureLoaded().catch(() => {})
    // Load engine status and disk usage for the Engines settings section.
    await enginesStore.fetchStatus()
    enginesStore.fetchDiskUsage().catch(() => {})
  } finally {
    loading.value = false
  }
})

onUnmounted(() => {
  if (unlistenPlanUsage) unlistenPlanUsage()
  if (unlistenBudgetStatus) unlistenBudgetStatus()
  if (unlistenDefaultChanged) unlistenDefaultChanged()
  if (unlistenCodexDefaultChanged) unlistenCodexDefaultChanged()
})
</script>

<template>
  <div class="@container/screen flex flex-col h-full">
    <!-- Header -->
    <PageHeader :title="t('settings.title')" />

    <!-- Content -->
    <div class="flex-1 flex min-h-0">
      <SettingsNav
        :groups="SETTINGS_GROUPS"
        :active="activeSection"
        :counts="{ github: ghCount, gitlab: glCount, aws: awsCount, azure: azureCount, cloudflare: cloudflareCount }"
        @pick="activeSection = $event"
      />

      <!-- Active section panel -->
      <div class="@container/panel flex-1 overflow-auto p-3 min-w-0 @[40rem]/screen:p-6">
        <!-- Loading skeleton -->
        <div v-if="loading" class="max-w-lg space-y-4">
          <div v-for="i in 3" :key="i" class="h-28 bg-card rounded-lg border border-border animate-pulse" />
        </div>

        <div v-else class="max-w-lg">

        <!-- General section -->
        <GeneralTab v-show="activeSection === 'general'" />

        <!-- Windows & tabs (surfaces): saves its own keys -->
        <WindowTabsSettings v-show="activeSection === 'general'" class="mt-4" />

        <!-- Google Account section (Drive + Gmail) -->
        <GoogleTab v-show="activeSection === 'google'" />

        <!-- GitHub Accounts section -->
        <GithubTab v-show="activeSection === 'github'" />

        <!-- GitLab Accounts section -->
        <GitlabTab v-show="activeSection === 'gitlab'" />

        <!-- AWS Accounts section -->
        <AwsTab v-show="activeSection === 'aws'" />

        <!-- Azure Accounts section -->
        <AzureAccountsSettings v-show="activeSection === 'azure'" />

        <!-- Cloudflare Accounts section -->
        <CloudflareAccountsSettings v-show="activeSection === 'cloudflare'" />

        <!-- Claude Accounts section -->
        <ClaudeTab v-show="activeSection === 'claude'" />

        <!-- Codex accounts section -->
        <CodexTab v-show="activeSection === 'codex'" />

        <!-- Engines section (replaces Engine Paths; path fields removed per spec §6.3) -->
        <EngineTab v-show="activeSection === 'engine'" />

        <!-- AI & Models section — run defaults + translation, grouped together -->
        <AiTab v-show="activeSection === 'ai'" />

        <!-- Usage & Budget section -->
        <UsageTab v-show="activeSection === 'usage'" />

        <!-- Prompt Templates section -->
        <PromptsTab v-show="activeSection === 'prompts'" />

        </div>

        <!-- Remote Control under its relay / device name / master password
             (wider than the max-w-lg forms to fit the audit table) -->
        <div v-if="!loading && activeSection === 'devices'" class="max-w-3xl">
          <DevicesSettings />
        </div>

        <!-- Backup: export / import the whole Devdy configuration as a file -->
        <div v-if="!loading && activeSection === 'backup'" class="max-w-3xl">
          <SettingsBackup @open-devices="activeSection = 'devices'" />
        </div>

        <!-- Storage: disk usage by group and cleanups. Mounted only while shown (it measures on open). -->
        <div v-if="!loading && activeSection === 'storage'" class="max-w-2xl">
          <StorageSettings />
        </div>

        <!-- Focus board: working hours. Mounted only while shown so it reads the live settings. -->
        <div v-if="!loading && activeSection === 'focus'" class="max-w-lg">
          <FocusSettings />
        </div>

        <!-- Inbox API for the Chrome extension (Slack thread links + translation). Mounted only while
             shown, so opening the section always reads the live port / status. -->
        <div v-if="!loading && activeSection === 'inbox'" class="max-w-lg">
          <InboxApiSettings />
        </div>

        <!-- Slack workspaces, auto-translation and customers. Mounted only while shown. -->
        <div v-if="!loading && activeSection === 'slack'" class="max-w-lg">
          <SlackSettings />
        </div>

        <!-- Devdy Browser: opt-in, live status and behavior. Mounted only while shown. -->
        <div v-if="!loading && activeSection === 'browser'" class="max-w-lg">
          <BrowserSettings />
        </div>

        <!-- Discord bot token and settings. Mounted only while shown. -->
        <div v-if="!loading && activeSection === 'discord'" class="max-w-lg">
          <DiscordSettings />
        </div>
      </div>
    </div>
  </div>
</template>
