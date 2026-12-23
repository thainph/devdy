import { defineStore } from 'pinia'
import { invoke } from '@/lib/tauri'
import { ref } from 'vue'
import {
  cloudflareUpdateArgs,
  normalizeCloudflareAccount,
  normalizeManagedWranglerStatus,
  type CloudflareAccount,
  type CloudflareAccountUpdate,
  type CloudflareScopePreset,
  type CloudflareValidation,
  type ManagedWranglerStatus,
} from '@/lib/cloudflareAccounts'

export {
  CLOUDFLARE_LOGIN_REQUIRED,
  CLOUDFLARE_WRANGLER_MISSING,
  CLOUDFLARE_SCOPE_PRESETS,
  isCloudflareLoginRequired,
  isCloudflareWranglerMissing,
  cloudflareAccountDisplay,
  type CloudflareAccount,
  type CloudflareScopePreset,
  type CloudflareValidation,
  type ManagedWranglerStatus,
} from '@/lib/cloudflareAccounts'

export type { CloudflareAccountUpdate as CloudflareAccountUpdatePayload } from '@/lib/cloudflareAccounts'

export const useCloudflareAccountsStore = defineStore('cloudflareAccounts', () => {
  const accounts = ref<CloudflareAccount[]>([])
  const loading = ref(false)
  const error = ref<string | null>(null)
  const wrangler = ref<ManagedWranglerStatus | null>(null)

  async function fetch() {
    loading.value = true
    error.value = null
    try {
      const raw = await invoke<unknown[]>('list_cloudflare_accounts')
      accounts.value = (raw ?? []).map(normalizeCloudflareAccount)
    } catch (e) {
      error.value = String(e)
    } finally {
      loading.value = false
    }
  }

  /** Creates the account row only; sign-in is a separate `login` call with a scope preset. */
  async function create(label: string, tags?: string): Promise<CloudflareAccount> {
    try {
      return normalizeCloudflareAccount(
        await invoke<unknown>('create_cloudflare_account', { label, tags: tags || undefined }),
      )
    } finally {
      await fetch()
    }
  }

  async function update(id: string, payload: CloudflareAccountUpdate): Promise<CloudflareAccount> {
    // The command clears any field it does not receive: send the current values too.
    let current = accounts.value.find((a) => a.id === id)
    if (!current) {
      await fetch()
      current = accounts.value.find((a) => a.id === id)
    }
    if (!current) throw new Error(`Cloudflare account ${id} not found`)
    const account = normalizeCloudflareAccount(
      await invoke<unknown>('update_cloudflare_account', cloudflareUpdateArgs(current, payload)),
    )
    await fetch()
    return account
  }

  async function remove(id: string): Promise<void> {
    await invoke('delete_cloudflare_account', { id })
    await fetch()
  }

  /** Runs `wrangler login` (browser OAuth) with the chosen scope preset; long-running. */
  async function login(id: string, scopePreset: CloudflareScopePreset): Promise<CloudflareAccount> {
    try {
      return normalizeCloudflareAccount(
        await invoke<unknown>('cloudflare_login', { id, scopePreset }),
      )
    } finally {
      await fetch()
    }
  }

  async function logout(id: string): Promise<void> {
    try {
      await invoke('cloudflare_logout', { id })
    } finally {
      await fetch()
    }
  }

  /** Checks the sign-in and lists the Cloudflare accounts the identity can use. */
  async function validate(id: string): Promise<CloudflareValidation> {
    try {
      const raw = await invoke<{ account: unknown; cfAccounts?: unknown; cf_accounts?: unknown }>(
        'validate_cloudflare_account', { id },
      )
      const list = (raw.cfAccounts ?? raw.cf_accounts ?? []) as { id: string; name: string }[]
      return {
        account: normalizeCloudflareAccount(raw.account),
        cfAccounts: list.map((a) => ({ id: String(a.id), name: String(a.name ?? a.id) })),
      }
    } finally {
      // Keeps lastValidatedAt / loggedIn / user in sync.
      await fetch()
    }
  }

  async function fetchWranglerStatus(): Promise<ManagedWranglerStatus | null> {
    try {
      wrangler.value = normalizeManagedWranglerStatus(await invoke<unknown>('managed_wrangler_status'))
    } catch {
      wrangler.value = null
    }
    return wrangler.value
  }

  async function installWrangler(): Promise<ManagedWranglerStatus> {
    const status = normalizeManagedWranglerStatus(await invoke<unknown>('install_managed_wrangler'))
    wrangler.value = status
    return status
  }

  return {
    accounts,
    loading,
    error,
    wrangler,
    fetch,
    create,
    update,
    remove,
    login,
    logout,
    validate,
    fetchWranglerStatus,
    installWrangler,
  }
})
