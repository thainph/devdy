// Bulk add of local ~/.aws profiles as Devdy AWS accounts.
//
// Profiles are grouped by SSO session so one browser login covers a whole group:
// static-key profiles are added straight away (in parallel with the SSO groups),
// SSO groups run one after another so only one browser login is open at a time.
// Within a group the first profile is tried alone; if its token is missing or
// expired, the group logs in once, then the rest are added `concurrency` at a time.

export interface BulkProfile {
  name: string
  ssoSession: string | null
}

export interface BulkGroup<P extends BulkProfile> {
  /** SSO session name; `null` for static-key profiles. */
  session: string | null
  profiles: P[]
}

export type BulkStatus = 'queued' | 'login' | 'adding' | 'added' | 'failed'

export interface BulkDeps<P extends BulkProfile> {
  /** Create the Devdy account for one profile. Throws on failure. */
  add: (p: P) => Promise<void>
  /** Run `aws sso login` for the session of this profile. Throws on failure. */
  ssoLogin: (p: P) => Promise<void>
  isSsoLoginRequired: (error: unknown) => boolean
  onStatus: (name: string, status: BulkStatus, error?: string) => void
  concurrency?: number
}

export interface BulkResult {
  added: string[]
  failed: string[]
}

/** Static-key profiles first, then one group per SSO session in first-seen order. */
export function groupBySsoSession<P extends BulkProfile>(profiles: P[]): BulkGroup<P>[] {
  const groups = new Map<string | null, P[]>()
  groups.set(null, [])
  for (const p of profiles) {
    const key = p.ssoSession ?? null
    if (!groups.has(key)) groups.set(key, [])
    groups.get(key)!.push(p)
  }
  return [...groups.entries()]
    .filter(([, list]) => list.length > 0)
    .map(([session, list]) => ({ session, profiles: list }))
}

async function pool<T>(items: T[], size: number, fn: (item: T) => Promise<void>): Promise<void> {
  const queue = items.slice()
  const workers = Array.from({ length: Math.max(1, Math.min(size, queue.length)) }, async () => {
    while (queue.length) await fn(queue.shift()!)
  })
  await Promise.all(workers)
}

export async function runBulkAdd<P extends BulkProfile>(
  profiles: P[],
  deps: BulkDeps<P>,
): Promise<BulkResult> {
  const concurrency = deps.concurrency ?? 3
  const added: string[] = []
  const failed: string[] = []

  const fail = (p: P, error: unknown) => {
    failed.push(p.name)
    deps.onStatus(p.name, 'failed', String(error))
  }

  // Add one profile; SSO-required errors are returned (not reported) so the
  // caller can log in and retry.
  const tryAdd = async (p: P): Promise<unknown | null> => {
    deps.onStatus(p.name, 'adding')
    try {
      await deps.add(p)
      added.push(p.name)
      deps.onStatus(p.name, 'added')
      return null
    } catch (e) {
      if (deps.isSsoLoginRequired(e)) return e
      fail(p, e)
      return null
    }
  }
  const addOrFail = async (p: P) => {
    const ssoError = await tryAdd(p)
    if (ssoError) fail(p, ssoError)
  }

  for (const p of profiles) deps.onStatus(p.name, 'queued')
  const groups = groupBySsoSession(profiles)

  const staticGroup = groups.find((g) => g.session === null)
  const staticRun = staticGroup ? pool(staticGroup.profiles, concurrency, addOrFail) : Promise.resolve()

  for (const group of groups) {
    if (group.session === null) continue
    // Probe one profile at a time until one is added or asks for a login; a probe
    // that fails for another reason (e.g. role not assigned) moves to the next.
    const pending = group.profiles.slice()
    let loginFailed = false
    while (pending.length) {
      const probe = pending.shift()!
      const ssoError = await tryAdd(probe)
      if (!ssoError) {
        if (added.includes(probe.name)) break
        continue
      }
      for (const p of [probe, ...pending]) deps.onStatus(p.name, 'login')
      try {
        await deps.ssoLogin(probe)
      } catch (e) {
        for (const p of [probe, ...pending]) fail(p, e)
        loginFailed = true
        break
      }
      await addOrFail(probe)
      break
    }
    if (!loginFailed) await pool(pending, concurrency, addOrFail)
  }

  await staticRun
  return { added, failed }
}
