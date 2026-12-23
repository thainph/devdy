// Pure helpers for Cloudflare (wrangler OAuth) accounts: the account shape the
// backend returns, scope presets shown before sign-in, and error sentinels.
// Kept free of Vue/Tauri imports so `node --test` can load it directly.

/** Error prefix from the Cloudflare commands when the account's wrangler login
 * is missing or expired and the user must sign in again (`cloudflare_login`). */
export const CLOUDFLARE_LOGIN_REQUIRED = 'CLOUDFLARE_LOGIN_REQUIRED'
/** Error prefix when Devdy's managed wrangler is not installed yet. */
export const CLOUDFLARE_WRANGLER_MISSING = 'CLOUDFLARE_WRANGLER_MISSING'

export function isCloudflareLoginRequired(error: unknown): boolean {
  return String(error).includes(CLOUDFLARE_LOGIN_REQUIRED)
}

export function isCloudflareWranglerMissing(error: unknown): boolean {
  return String(error).includes(CLOUDFLARE_WRANGLER_MISSING)
}

export type CloudflareScopePreset = 'read' | 'deploy' | 'full'

export interface CloudflareScopePresetInfo {
  id: CloudflareScopePreset
  /** OAuth scopes passed to `wrangler login --scopes`; empty = wrangler's default set. */
  scopes: string[]
}

const READ_SCOPES = ['account:read', 'user:read', 'workers:read', 'zone:read', 'offline_access']

/** Presets in the order the picker shows them (narrowest first). */
export const CLOUDFLARE_SCOPE_PRESETS: readonly CloudflareScopePresetInfo[] = [
  { id: 'read', scopes: READ_SCOPES },
  {
    id: 'deploy',
    scopes: [
      ...READ_SCOPES,
      'workers:write', 'workers_scripts:write', 'workers_kv:write', 'workers_routes:write', 'd1:write', 'pages:write',
    ],
  },
  { id: 'full', scopes: [] },
]

export interface CloudflareAccount {
  id: string
  label: string
  authMethod: 'oauth'
  /** Cloudflare account the runs default to (picked from the last validation). */
  cfAccountId: string | null
  cfAccountName: string | null
  userEmail: string | null
  /** OAuth scopes granted at the last sign-in. */
  scopes: string[]
  wranglerVersion: string | null
  tags: string | null
  lastValidatedAt: string | null
  createdAt: string
  loggedIn: boolean
}

export interface CloudflareAccountRef {
  id: string
  name: string
}

export interface CloudflareValidation {
  account: CloudflareAccount
  cfAccounts: CloudflareAccountRef[]
}

export interface ManagedWranglerStatus {
  installed: boolean
  version: string | null
  pinnedVersion: string
  supported: boolean
}

type Raw = Record<string, unknown>

function pick(raw: Raw, camel: string, snake: string): unknown {
  return raw[camel] !== undefined ? raw[camel] : raw[snake]
}

function str(v: unknown): string | null {
  return typeof v === 'string' && v !== '' ? v : null
}

/** Accepts the contract's camelCase shape and tolerates snake_case (the other
 * cloud account commands serialize that way). */
export function normalizeCloudflareAccount(input: unknown): CloudflareAccount {
  const raw = (input ?? {}) as Raw
  const scopes = pick(raw, 'scopes', 'scopes')
  return {
    id: String(raw.id ?? ''),
    label: String(raw.label ?? ''),
    authMethod: 'oauth',
    cfAccountId: str(pick(raw, 'cfAccountId', 'cf_account_id')),
    cfAccountName: str(pick(raw, 'cfAccountName', 'cf_account_name')),
    userEmail: str(pick(raw, 'userEmail', 'user_email')),
    scopes: Array.isArray(scopes) ? scopes.map(String) : [],
    wranglerVersion: str(pick(raw, 'wranglerVersion', 'wrangler_version')),
    tags: str(raw.tags),
    lastValidatedAt: str(pick(raw, 'lastValidatedAt', 'last_validated_at')),
    createdAt: String(pick(raw, 'createdAt', 'created_at') ?? ''),
    loggedIn: pick(raw, 'loggedIn', 'logged_in') === true,
  }
}

export function normalizeManagedWranglerStatus(input: unknown): ManagedWranglerStatus {
  const raw = (input ?? {}) as Raw
  return {
    installed: raw.installed === true,
    version: str(raw.version),
    pinnedVersion: String(pick(raw, 'pinnedVersion', 'pinned_version') ?? ''),
    supported: raw.supported === true,
  }
}

/** Which preset a granted scope list matches (`full` when no scopes were narrowed),
 * or `null` when it matches none of them. */
export function scopePresetOf(scopes: readonly string[]): CloudflareScopePreset | null {
  if (scopes.length === 0) return null
  const set = new Set(scopes)
  for (const p of CLOUDFLARE_SCOPE_PRESETS) {
    if (p.scopes.length === set.size && p.scopes.every((s) => set.has(s))) return p.id
  }
  return null
}

/** One-line description of the Cloudflare account a Devdy account defaults to. */
export function cloudflareAccountDisplay(acc: Pick<CloudflareAccount, 'cfAccountId' | 'cfAccountName'>): string | null {
  return acc.cfAccountName ?? acc.cfAccountId ?? null
}

/** Fills a project's Cloudflare link fields: snake_case like the other account
 * fields, camelCase as the contract spells them, or empty from an older backend. */
export function withCloudflareLinks<T extends object>(project: T): T & {
  cloudflare_account_id: string | null
  cloudflare_account_ids: string[]
} {
  const raw = project as Raw
  const id = pick(raw, 'cloudflare_account_id', 'cloudflareAccountId')
  const ids = pick(raw, 'cloudflare_account_ids', 'cloudflareAccountIds')
  return {
    ...project,
    cloudflare_account_id: str(id),
    cloudflare_account_ids: Array.isArray(ids) ? ids.map(String) : [],
  }
}

export interface CloudflareAccountUpdate {
  label?: string
  tags?: string | null
  /** Must be one of the ids from the last validation; `null` clears the pin. */
  cfAccountId?: string | null
}

/**
 * Full argument set for `update_cloudflare_account`. The command treats a
 * missing or null `tags` / `cfAccountId` as "clear", so every call carries the
 * current value of the fields the caller is not changing.
 */
export function cloudflareUpdateArgs(
  current: Pick<CloudflareAccount, 'id' | 'label' | 'tags' | 'cfAccountId'>,
  change: CloudflareAccountUpdate,
): { id: string; label: string; tags: string | null; cfAccountId: string | null } {
  return {
    id: current.id,
    label: change.label !== undefined && change.label.trim() !== '' ? change.label : current.label,
    tags: change.tags !== undefined ? change.tags : current.tags,
    cfAccountId: change.cfAccountId !== undefined ? change.cfAccountId : current.cfAccountId,
  }
}
