<script setup lang="ts">
/**
 * A project's settings (web), in the desktop's project-settings frame
 * (views/ProjectDetailView.vue: header with the path, section nav, a card per
 * section) but holding only what the Host serves: the per-project switches
 * (`project_toggles_get` / `project_toggle_set`) — skills, rules, MCP servers,
 * VPS servers and the git / cloud / Claude accounts. Names and on/off only;
 * the desktop's Overview (name, repositories, worktrees), GitHub board, tool
 * permissions, groups, conflicts and every "Manage" link stay desktop-only.
 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  ArrowLeft, Cloud, CloudCog, Github, Gitlab, Puzzle, Rocket, ScrollText, Server, UserCircle, X,
} from 'lucide-vue-next'
import { Badge, Banner, Button, Card, PageHeader, ToggleSwitch } from '@/components/ui'
import { hostHas, type ProjectInfo, type ToggleItem, type ToggleKind } from '../../protocol'
import { useControllerSession } from '../../session'

const props = defineProps<{ project: ProjectInfo }>()
const emit = defineEmits<{ back: [] }>()

const { t } = useI18n()
const session = useControllerSession()
const { dataStore } = session
const hasData = computed(() => hostHas(session.hostFeatures.value, 'data'))

type SectionId = 'skills' | 'rules' | 'mcp' | 'deploy' | 'github' | 'gitlab' | 'aws' | 'azure' | 'claude'

/** The desktop's sections that are switches, in its order. */
const SECTIONS = [
  { id: 'skills', icon: Puzzle, kind: 'skill', title: 'projectDetail.skills', empty: 'projectDetail.noSkillsPrefix' },
  { id: 'rules', icon: ScrollText, kind: 'rule', title: 'projectDetail.rules', empty: 'projectDetail.noRulesPrefix' },
  { id: 'mcp', icon: Server, kind: 'mcp', title: 'projectDetail.mcpServers', empty: 'projectDetail.noMcpPrefix' },
  { id: 'deploy', icon: Rocket, kind: 'server', title: 'projectDetail.deployTargets', empty: 'projectDetail.noVpsPrefix' },
  { id: 'github', icon: Github, kind: 'github_account', title: 'projectDetail.githubAccounts', empty: 'projectDetail.noGithubAccounts', hint: 'projectDetail.gitAccountsHint', envVar: 'DEVDY_GIT_ACCOUNT' },
  { id: 'gitlab', icon: Gitlab, kind: 'gitlab_account', title: 'projectDetail.gitlabAccounts', empty: 'projectDetail.noGitlabAccounts', hint: 'projectDetail.gitAccountsHint', envVar: 'DEVDY_GIT_ACCOUNT' },
  { id: 'aws', icon: Cloud, kind: 'aws_account', title: 'projectDetail.awsAccounts', empty: 'projectDetail.noAwsAccounts', hint: 'projectDetail.awsAccountHint', envVar: 'DEVDY_AWS_ACCOUNT' },
  { id: 'azure', icon: CloudCog, kind: 'azure_account', title: 'projectDetail.azureAccounts', empty: 'projectDetail.noAzureAccounts', hint: 'projectDetail.azureAccountHint', envVar: 'DEVDY_AZURE_ACCOUNT' },
  { id: 'claude', icon: UserCircle, kind: 'claude_account', title: 'projectDetail.linkedClaudeAccount', empty: 'projectDetail.noClaudeAccounts' },
] as const satisfies readonly {
  id: SectionId
  icon: unknown
  kind: ToggleKind
  title: string
  empty: string
  hint?: string
  envVar?: string
}[]

const activeTab = ref<SectionId>('skills')
const section = computed(() => SECTIONS.find((s) => s.id === activeTab.value) ?? SECTIONS[0])

// Fetch this project's switches (again when another project is shown).
watch(
  () => [props.project.id, hasData.value] as const,
  ([id, data]) => {
    if (data && dataStore.state.togglesProjectId !== id) dataStore.loadToggles(id)
  },
  { immediate: true },
)

/** The switches, once they are this project's. */
const toggles = computed(() => {
  const tg = dataStore.state.toggles
  return tg && tg.project_id === props.project.id ? tg : null
})

interface Row extends ToggleItem {
  isDefault: boolean
}

/** Rows of the active section. The default account is the row the Host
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
const hasHint = computed(() => 'hint' in section.value || (section.value.id === 'claude' && !!claudeHint.value))

function flip(item: ToggleItem): void {
  dataStore.setToggle(section.value.kind, item.id, !item.enabled)
}
</script>

<template>
  <div class="@container/screen flex flex-col h-full" data-project-settings>
    <!-- Header -->
    <PageHeader :title="project.name">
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

        <div class="p-3 @[40rem]/screen:p-6">
          <div class="max-w-lg space-y-4">
            <p v-if="!hasData" class="py-6 text-center text-xs text-muted-foreground">
              {{ t('remoteDesktop.projects.noToggles') }}
            </p>

            <Card v-else>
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
                <!-- The built-in devdy server heads the MCP list (an app-wide switch). -->
                <div v-if="section.id === 'mcp'" class="flex items-center gap-3 px-4 py-3">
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

            <p class="text-meta text-muted-foreground">{{ t('remoteDesktop.projects.settingsOnDesktop') }}</p>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>
