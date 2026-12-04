import type { Page } from '@playwright/test'

/** The clock every scenario runs at (fixtures are dated around it). */
export const NOW = new Date('2026-06-01T10:00:00Z')

/** A syntactically valid pairing link for the fake Host (no real endpoint). */
export const LINK = {
  relay_url: 'wss://relay.example.test/ws',
  host_fingerprint: 'ab'.repeat(32),
  rendezvous_code: 'fake-rendezvous',
  run_id: 'run-alpha',
  link_secret: 'cd'.repeat(32),
}

export const PHONE = { width: 390, height: 844 }
export const TABLET = { width: 820, height: 1180 }

/** Freeze time, and optionally store a session token so the app re-attaches. */
export async function prepare(page: Page, opts: { token?: boolean } = {}): Promise<void> {
  await page.clock.setFixedTime(NOW)
  if (opts.token) {
    const token = { ...LINK, token: 'fake-session-token', last_used_at: NOW.getTime() }
    await page.addInitScript((t) => {
      localStorage.setItem('devdy.controller.session.v1', JSON.stringify(t))
    }, token)
  }
}

/** Commands the fake connection recorded. */
export async function sentActions(page: Page): Promise<string[]> {
  return page.evaluate(() =>
    ((window as unknown as { __controllerFake?: { sent: { action: string }[] } }).__controllerFake?.sent ?? []).map(
      (c) => c.action,
    ),
  )
}
