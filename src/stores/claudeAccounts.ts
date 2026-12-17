import { defineStore } from 'pinia'
import { invoke } from '@/lib/tauri'
import { ref } from 'vue'

export interface ClaudeAccount {
  id: string
  label: string
  config_dir: string
  email: string | null
  auth_method: string | null
  api_provider: string | null
  status: string
  is_default: boolean
  last_checked_at: string | null
  created_at: string
}

export interface ClaudeValidation {
  logged_in: boolean
  status: string
  email: string | null
  auth_method: string | null
  api_provider: string | null
}

export interface AccountBudget {
  source: 'plan' | 'disabled'
  period: string
  percent: number
  is_warning: boolean
  is_over: boolean
  reset: string | null
  captured_at: string | null
  is_stale: boolean
  status: 'allowed' | 'warning' | 'blocked' | null
  rolled_over: boolean
}

/** One plan window as the balancer sees it. */
export interface WindowSurplus {
  percent: number
  /** null: not started yet (full). */
  reset: string | null
  /** Share of quota left over share of time left; 1 = on pace. */
  surplus: number
  exhausted: boolean
}

export interface AccountLoad {
  id: string
  label: string
  /** The tighter window's surplus; the highest score should be default. */
  score: number
  five_hour: WindowSurplus | null
  week: WindowSurplus | null
  captured_at: string | null
  eligible: boolean
}

export interface BalanceRecommendation {
  enabled: boolean
  current_default_id: string | null
  recommended_id: string | null
  should_swap: boolean
  urgent: boolean
  threshold_pct: number
  min_swap_minutes: number
  last_swap_at: string | null
  accounts: AccountLoad[]
}

export const useClaudeAccountsStore = defineStore('claudeAccounts', () => {
  const accounts = ref<ClaudeAccount[]>([])
  // Latest auto-balance verdict (which account should be default + the spread).
  const balance = ref<BalanceRecommendation | null>(null)
  const loading = ref(false)
  const error = ref<string | null>(null)
  // Per-account plan-usage verdict, keyed by account id (populated lazily).
  const budgets = ref<Record<string, AccountBudget>>({})
  // Per-account live-probe state for the usage badge refresh button.
  const refreshingUsage = ref<Record<string, boolean>>({})
  const usageErrors = ref<Record<string, string | null>>({})

  async function fetch() {
    loading.value = true
    error.value = null
    try {
      accounts.value = await invoke<ClaudeAccount[]>('list_claude_accounts')
      await Promise.all(accounts.value.map(a => fetchBudget(a.id)))
      await fetchBalance()
    } catch (e) {
      error.value = String(e)
    } finally {
      loading.value = false
    }
  }

  // Read-only balance verdict (best account + whether a swap is suggested).
  async function fetchBalance() {
    try {
      balance.value = await invoke<BalanceRecommendation>('get_claude_balance')
    } catch {
      // Best-effort; leave any prior value.
    }
  }

  async function fetchBudget(id: string) {
    try {
      budgets.value[id] = await invoke<AccountBudget>('get_claude_account_budget', { accountId: id })
    } catch {
      // Best-effort; leave any prior value.
    }
  }

  async function create(label: string): Promise<ClaudeAccount> {
    const account = await invoke<ClaudeAccount>('create_claude_account', { label })
    await fetch()
    return account
  }

  async function rename(id: string, label: string): Promise<ClaudeAccount> {
    const account = await invoke<ClaudeAccount>('rename_claude_account', { id, label })
    await fetch()
    return account
  }

  async function remove(id: string): Promise<void> {
    await invoke('delete_claude_account', { id })
    await fetch()
  }

  // Live-probe /usage for one account, then re-read its snapshot. Backs the
  // per-account refresh button on the usage badge.
  async function refreshUsage(id: string): Promise<void> {
    if (refreshingUsage.value[id]) return
    refreshingUsage.value[id] = true
    usageErrors.value[id] = null
    try {
      await invoke('refresh_plan_usage', { accountId: id })
    } catch (e) {
      usageErrors.value[id] = String(e)
      // Probe is best-effort; fall back to the latest stored snapshot below.
    } finally {
      refreshingUsage.value[id] = false
      await fetchBudget(id)
    }
  }

  async function setDefault(id: string): Promise<void> {
    await invoke('set_default_claude_account', { id })
    await fetch()
  }

  // Runs `claude auth login` in the background; resolves once the browser
  // flow finishes (or rejects on cancel/timeout/failure).
  async function login(id: string): Promise<ClaudeValidation> {
    try {
      return await invoke<ClaudeValidation>('login_claude_account', { id })
    } finally {
      await fetch()
    }
  }

  async function submitLoginCode(id: string, code: string): Promise<void> {
    await invoke('submit_claude_login_code', { id, code })
  }

  async function cancelLogin(id: string): Promise<void> {
    await invoke('cancel_claude_account_login', { id })
  }

  async function validate(id: string): Promise<ClaudeValidation> {
    const result = await invoke<ClaudeValidation>('validate_claude_account', { id })
    await fetch()
    return result
  }

  return { accounts, balance, loading, error, budgets, refreshingUsage, usageErrors, fetch, fetchBudget, fetchBalance, refreshUsage, create, rename, remove, setDefault, login, submitLoginCode, cancelLogin, validate }
})
