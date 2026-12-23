// A project's card footer on the Remote Control wire (`project_list.links`,
// Host `ProjectLinks`): default accounts and mapped servers, labels only — the
// Host never sends a login, host, port, region or subscription. Sent only to a
// Controller that negotiated the data screens; absent from an older Host.
//
// Pure logic only — no Vue / Tauri imports — so it is unit-tested directly
// (src/lib/__tests__/projectCards.test.mjs).
import { serverChipTitle, type ProjectChipInput } from '../projectCards.ts'

export interface AccountLinkWire {
  /** Absent when the default points at a deleted account. */
  label?: string
  /** Accounts of this kind the project enables. */
  count: number
}

export interface ServerLinkWire {
  id: string
  label: string
  role: string
  status?: string
}

export interface ProjectLinksWire {
  github?: AccountLinkWire
  gitlab?: AccountLinkWire
  aws?: AccountLinkWire
  azure?: AccountLinkWire
  cloudflare?: AccountLinkWire
  servers?: ServerLinkWire[]
}

function obj(v: unknown): Record<string, unknown> | null {
  return v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : null
}

function account(v: unknown): AccountLinkWire | undefined {
  const o = obj(v)
  if (!o || typeof o.count !== 'number' || !Number.isFinite(o.count)) return undefined
  // Label + count only: an account id never leaves the Host on this list.
  const out: AccountLinkWire = { count: Math.max(0, Math.floor(o.count)) }
  if (typeof o.label === 'string') out.label = o.label
  return out
}

function server(v: unknown): ServerLinkWire | null {
  const o = obj(v)
  if (!o || typeof o.id !== 'string' || typeof o.label !== 'string' || typeof o.role !== 'string') return null
  const out: ServerLinkWire = { id: o.id, label: o.label, role: o.role }
  if (typeof o.status === 'string') out.status = o.status
  return out
}

/** Narrow `links` from the wire, keeping only the known fields (undefined
 * when it is not an object). */
export function parseProjectLinks(v: unknown): ProjectLinksWire | undefined {
  const o = obj(v)
  if (!o) return undefined
  const out: ProjectLinksWire = {}
  for (const k of ['github', 'gitlab', 'aws', 'azure', 'cloudflare'] as const) {
    const a = account(o[k])
    if (a) out[k] = a
  }
  if (Array.isArray(o.servers)) {
    out.servers = o.servers.map(server).filter((s): s is ServerLinkWire => s !== null)
  }
  return out
}

/** The card chips' input for a project's wire links. A cloud default without
 * a label (an older Host) is dropped, as the desktop drops a missing one. */
export function chipInputFromLinks(links: ProjectLinksWire | undefined): ProjectChipInput {
  if (!links) return {}
  const git = (a: AccountLinkWire | undefined) => (a ? { label: a.label ?? null, count: a.count } : null)
  const cloud = (a: AccountLinkWire | undefined) => (a?.label ? { label: a.label, count: a.count, title: a.label } : null)
  return {
    github: git(links.github),
    gitlab: git(links.gitlab),
    servers: (links.servers ?? []).map((s) => ({
      key: `${s.id}-${s.role}`,
      label: s.label,
      status: s.status ?? null,
      title: serverChipTitle(s.role, s.status ?? null),
    })),
    aws: cloud(links.aws),
    azure: cloud(links.azure),
    cloudflare: cloud(links.cloudflare),
  }
}
