// The run header's account chips: the git accounts (GitHub / GitLab), VPS
// servers and cloud accounts (AWS / Azure / Cloudflare) a session of this
// project is wired to. Labels only — no secret ever reaches this view.
import { computed, ref, type Ref } from 'vue'
import { Github, Gitlab } from 'lucide-vue-next'
import { invoke } from '@/lib/tauri'
import type { Project } from '@/stores/projects'
import { useGithubAccountsStore } from '@/stores/githubAccounts'
import { useGitlabAccountsStore } from '@/stores/gitlabAccounts'
import { useServersStore, type ProjectServer } from '@/stores/servers'
import { useAwsAccountsStore } from '@/stores/awsAccounts'
import { useAzureAccountsStore } from '@/stores/azureAccounts'
import { useCloudflareAccountsStore } from '@/stores/cloudflareAccounts'
import { useClaudeAccountsStore } from '@/stores/claudeAccounts'
import { useCodexAccountsStore } from '@/stores/codexAccounts'
import type { RunCloudflareChip } from '@/components/run/types'

export function useRunAccountChips(deps: {
  projectId: Readonly<Ref<string>>
  project: Readonly<Ref<Project | undefined>>
  currentRunId: Readonly<Ref<string | null>>
}) {
  const { projectId, project, currentRunId } = deps
  const ghStore = useGithubAccountsStore()
  const glStore = useGitlabAccountsStore()
  const serversStore = useServersStore()
  const awsStore = useAwsAccountsStore()
  const azureStore = useAzureAccountsStore()
  const cloudflareStore = useCloudflareAccountsStore()
  const claudeStore = useClaudeAccountsStore()
  const codexAccounts = useCodexAccountsStore()

  // GĐ6 (AC3): the project's active git account(s). Shows one badge per linked
  // provider (GitHub first, then GitLab) so both attached accounts are visible.
  // GitHub accounts the open session uses: `default` for commands that name no
  // account (a pinned PR-inbox review differs from the project default) and every
  // `enabled` account the agent may pick. Null until resolved.
  interface RunGithubAccounts { default: string | null; pinned: boolean; enabled: string[] }
  const runGithubAccounts = ref<RunGithubAccounts | null>(null)
  let runGithubAccountsSeq = 0
  async function loadRunGithubAccounts() {
    // Drop late replies so a fast session/project switch never shows the old
    // session's account.
    const seq = ++runGithubAccountsSeq
    let next: RunGithubAccounts | null = null
    try {
      next = await invoke<RunGithubAccounts>('get_run_github_accounts', {
        projectId: projectId.value,
        runId: currentRunId.value,
      })
    } catch {
      next = null
    }
    if (seq === runGithubAccountsSeq) runGithubAccounts.value = next
  }

  const activeAccounts = computed(() => {
    // Tone per provider is kept in sync with the Projects list: GitHub=info,
    // GitLab=warning (server chips use status tones, AWS uses primary).
    const badges: { key: string; icon: typeof Github; tone: 'info' | 'warning'; username: string; title: string; tag?: string; count: number }[] = []
    // One chip per provider: the default account of this session. Other enabled
    // accounts (the agent may pick them per command) show as "+N" and in the tooltip.
    const ghLabel = (id: string | null | undefined) => {
      const acc = id ? ghStore.accounts.find(a => a.id === id) : undefined
      return acc ? (acc.username ? `@${acc.username}` : acc.label) : null
    }
    const ghId = runGithubAccounts.value?.default ?? project.value?.github_account_id
    const ghName = ghLabel(ghId)
    if (ghId && ghName) {
      const others = (runGithubAccounts.value?.enabled ?? project.value?.github_account_ids ?? [])
        .filter(id => id !== ghId)
        .map(ghLabel)
        .filter((n): n is string => !!n)
      const lines = [runGithubAccounts.value?.pinned ? `Review session — GitHub runs as ${ghName}` : `GitHub account: ${ghName} (default)`]
      if (others.length) lines.push(`Also enabled: ${others.join(', ')}`)
      badges.push({
        key: 'github',
        icon: Github,
        tone: 'info',
        username: ghName,
        title: lines.join('\n'),
        tag: runGithubAccounts.value?.pinned ? 'review' : others.length ? `+${others.length}` : undefined,
        count: 1 + others.length,
      })
    }
    const glId = project.value?.gitlab_account_id
    if (glId) {
      const acc = glStore.accounts.find(a => a.id === glId)
      if (acc) {
        const others = (project.value?.gitlab_account_ids ?? [])
          .filter(id => id !== glId)
          .map(id => glStore.accounts.find(a => a.id === id))
          .filter((a): a is NonNullable<typeof a> => !!a)
          .map(a => (a.username ? `@${a.username}` : a.label))
        const lines = [`GitLab account: ${acc.label}${acc.username ? ` (@${acc.username})` : ''}${acc.host ? ` on ${acc.host}` : ''} (default)`]
        if (others.length) lines.push(`Also enabled: ${others.join(', ')}`)
        badges.push({
          key: 'gitlab',
          icon: Gitlab,
          tone: 'warning',
          username: acc.username ? `@${acc.username}` : acc.label,
          title: lines.join('\n'),
          tag: others.length ? `+${others.length}` : undefined,
          count: 1 + others.length,
        })
      }
    }
    return badges
  })

  // VPS servers mapped to this project — pre-wired for transparent SSH on each run.
  // Loaded per-project (list_project_servers); the header surfaces which hosts the
  // AI can reach, mirroring the git-account badges above.
  const projectServers = ref<ProjectServer[]>([])
  async function loadProjectServers() {
    try {
      projectServers.value = await serversStore.listForProject(projectId.value)
    } catch {
      projectServers.value = []
    }
  }

  // Tone follows connection status (the dot beside the VPS count and the menu icons).
  type ServerTone = 'success' | 'error' | 'neutral'
  type ServerChip = { key: string; label: string; tone: ServerTone; title: string; host: string }
  const serverChips = computed<ServerChip[]>(() =>
    projectServers.value.map((s) => {
      const tone: ServerTone = s.status === 'online' ? 'success' : s.status === 'offline' ? 'error' : 'neutral'
      const auth = s.auth_method === 'key' ? 'key' : 'ssh-agent'
      const status = s.status ? ` · ${s.status}` : ''
      return {
        key: `${s.id}-${s.role}`,
        label: s.label,
        tone,
        title: `${s.role}: ${s.username}@${s.host}:${s.port} · auth ${auth}${status}`,
        host: s.host,
      }
    }),
  )
  // One status for the VPS group: any server offline → error, all online → success.
  const serversTone = computed<ServerTone>(() => {
    const chips = serverChips.value
    if (chips.some((c) => c.tone === 'error')) return 'error'
    return chips.length && chips.every((c) => c.tone === 'success') ? 'success' : 'neutral'
  })
  const serversTitle = computed(() => serverChips.value.map((c) => `${c.label} — ${c.title}`).join('\n'))

  // Labels of the enabled cloud accounts other than the default, for the "+N" tag
  // and the "Also enabled" tooltip line (like the GitHub / GitLab chips).
  function otherCloudLabels(ids: string[] | undefined, defaultId: string, accounts: { id: string; label: string }[]) {
    return (ids ?? [])
      .filter((id) => id !== defaultId)
      .map((id) => accounts.find((a) => a.id === id)?.label)
      .filter((l): l is string => !!l)
  }

  // The project's default AWS account (credentials brokered per run). Label + region
  // on the chip; account id + ARN and other enabled accounts in the tooltip.
  const awsChip = computed(() => {
    const id = project.value?.aws_account_id
    if (!id) return null
    const acc = awsStore.accounts.find((a) => a.id === id)
    if (!acc) return null
    const parts = [`AWS: ${acc.label} (default)`]
    if (acc.account_id) parts.push(`account ${acc.account_id}`)
    parts.push(`region ${acc.region}`)
    const others = otherCloudLabels(project.value?.aws_account_ids, id, awsStore.accounts)
    const title = parts.join(' · ') + (acc.arn ? `\n${acc.arn}` : '')
      + (others.length ? `\nAlso enabled: ${others.join(', ')}` : '')
    return { label: acc.label, region: acc.region, title, tag: others.length ? `+${others.length}` : undefined, count: 1 + others.length }
  })

  // The project's default Azure account (isolated az login per account). Label +
  // subscription name on the chip; subscription/tenant ids + user and other
  // enabled accounts in the tooltip.
  const azureChip = computed(() => {
    const id = project.value?.azure_account_id
    if (!id) return null
    const acc = azureStore.accounts.find((a) => a.id === id)
    if (!acc) return null
    const parts = [`Azure: ${acc.label} (default)`]
    if (acc.subscription_name) parts.push(`subscription ${acc.subscription_name}`)
    if (acc.subscription_id) parts.push(acc.subscription_id)
    if (acc.tenant_id) parts.push(`tenant ${acc.tenant_id}`)
    const others = otherCloudLabels(project.value?.azure_account_ids, id, azureStore.accounts)
    const title = parts.join(' · ') + (acc.user_name ? `\n${acc.user_name}` : '')
      + (others.length ? `\nAlso enabled: ${others.join(', ')}` : '')
    return { label: acc.label, subscription: acc.subscription_name ?? '', title, tag: others.length ? `+${others.length}` : undefined, count: 1 + others.length }
  })

  // The project's default Cloudflare account (isolated wrangler login per account).
  // Label + Cloudflare account name on the chip; account id, user and other
  // enabled accounts in the tooltip.
  const cloudflareChip = computed<RunCloudflareChip | null>(() => {
    const id = project.value?.cloudflare_account_id
    if (!id) return null
    const acc = cloudflareStore.accounts.find((a) => a.id === id)
    if (!acc) return null
    const parts = [`Cloudflare: ${acc.label} (default)`]
    if (acc.cfAccountName) parts.push(`account ${acc.cfAccountName}`)
    if (acc.cfAccountId) parts.push(acc.cfAccountId)
    if (!acc.loggedIn) parts.push('not signed in')
    const others = otherCloudLabels(project.value?.cloudflare_account_ids, id, cloudflareStore.accounts)
    const title = parts.join(' · ') + (acc.userEmail ? `\n${acc.userEmail}` : '')
      + (others.length ? `\nAlso enabled: ${others.join(', ')}` : '')
    return { label: acc.label, cfAccount: acc.cfAccountName ?? acc.cfAccountId ?? '', title, tag: others.length ? `+${others.length}` : undefined, count: 1 + others.length }
  })

  // The header shows the accounts / servers / cloud accounts above as bare icons
  // with a count (one per kind); a click opens a menu listing them by group.
  const accountCount = computed(() =>
    activeAccounts.value.length + serverChips.value.length + (awsChip.value ? 1 : 0) + (azureChip.value ? 1 : 0) + (cloudflareChip.value ? 1 : 0),
  )

  // The account stores the header badge and the engine banners read; each is
  // fetched once if not loaded yet (on mount).
  function ensureAccountStores() {
    // GĐ6 (AC3): ensure account metadata is available for the header badge.
    if (ghStore.accounts.length === 0) ghStore.fetch().catch(() => {})
    if (glStore.accounts.length === 0) glStore.fetch().catch(() => {})
    if (claudeStore.accounts.length === 0) claudeStore.fetch().catch(() => {})
    // Codex accounts needed for the not-logged-in banner (status per account).
    if (codexAccounts.accounts.length === 0) codexAccounts.fetch().catch(() => {})
    // Header chips: which VPS servers + AWS account this project is wired to.
    if (awsStore.accounts.length === 0) awsStore.fetch().catch(() => {})
    if (azureStore.accounts.length === 0) azureStore.fetch().catch(() => {})
    if (cloudflareStore.accounts.length === 0) cloudflareStore.fetch().catch(() => {})
  }

  return {
    activeAccounts,
    serverChips,
    serversTone,
    serversTitle,
    awsChip,
    azureChip,
    cloudflareChip,
    accountCount,
    loadRunGithubAccounts,
    loadProjectServers,
    ensureAccountStores,
  }
}
