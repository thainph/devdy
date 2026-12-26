// Device sync from the browser (host feature `device_sync`): the Host pulls from another
// online Devdy desktop. Fixture: fixtures/device-sync.json — one device with a remembered key,
// one without. The analysis / apply answers carry the request id the client generated, so the
// tests deliver them through `__controllerFake.emit` after reading the sent command.
import { expect, test, type Page } from '@playwright/test'
import { PHONE, prepare, sentActions } from './helpers'

type Sent = { action: string; request_id?: string; client_msg_id?: string; sync?: Record<string, unknown> }

async function sent(page: Page, action: string): Promise<Sent[]> {
  return page.evaluate(
    (a) => ((window as unknown as { __controllerFake?: { sent: Sent[] } }).__controllerFake?.sent ?? []).filter((c) => c.action === a),
    action,
  )
}

async function emit(page: Page, frame: unknown): Promise<void> {
  await page.evaluate((f) => (window as unknown as { __controllerFake: { emit: (x: unknown) => void } }).__controllerFake.emit(f), frame)
}

const CONFLICT = {
  id: 'notes/n1',
  kind: 'notes',
  category: 'notes',
  key: 'n1',
  label: 'Release checklist',
  reason: 'both_changed',
  a: { fields: { title: 'Release checklist', content: 'step 1\nstep 2 (there)' }, updatedAt: '2026-05-31T09:00:00Z' },
  b: { fields: { title: 'Release checklist', content: 'step 1\nstep 2 (here)' }, updatedAt: '2026-05-31T08:00:00Z' },
  changed: ['content'],
  suggested: 'a',
  secret: false,
  secretDiffers: false,
  impact: [],
}

function plan(projects: unknown[] = []) {
  return {
    planId: 'plan-1',
    sourceDeviceId: 'dev-mini',
    sourceAlias: 'mac-mini',
    firstSync: false,
    categories: [{ category: 'todos', create: 2, take: 1, delete: 0, keep: 0, unchanged: 5, stayDeleted: 0, conflicts: 0 },
      { category: 'notes', create: 0, take: 0, delete: 0, keep: 0, unchanged: 3, stayDeleted: 0, conflicts: 1 }],
    notSent: [],
    conflicts: [CONFLICT],
    projects,
    localProjects: [],
  }
}

async function openPhoneSync(page: Page, query = ''): Promise<void> {
  await prepare(page, { token: true })
  await page.goto(`/controller.html?fixture=device-sync${query}`)
  await expect(page.getByRole('tablist')).toBeVisible({ timeout: 10000 })
  await page.getByRole('tab', { name: 'Setting' }).click()
}

async function analyzeFromMini(page: Page): Promise<string> {
  await page.locator('[data-sync-device="dev-mini"]').click()
  await page.locator('[data-device-sync-analyze]').click()
  await expect.poll(async () => (await sent(page, 'device_sync_analyze')).length).toBe(1)
  return (await sent(page, 'device_sync_analyze'))[0].request_id!
}

test.describe('device sync @ phone', () => {
  test.use({ viewport: PHONE })

  test('an older Host without device_sync shows no entry', async ({ page }) => {
    await openPhoneSync(page, '&dropFeatures=device_sync')
    await expect(page.locator('[data-settings-row="language"]')).toBeVisible()
    await expect(page.locator('[data-settings-row="sync"]')).toHaveCount(0)
  })

  test('devices: only the one with a remembered key is pickable; desktop-only categories are disabled', async ({ page }) => {
    await openPhoneSync(page)
    await page.locator('[data-settings-row="sync"]').click()
    await expect(page.locator('[data-device-sync-last]')).toContainText('mac-mini')
    await expect(page.locator('[data-sync-device="dev-air"]')).toBeDisabled()
    await expect(page.locator('[data-sync-device="dev-air"] [data-sync-device-no-key]')).toBeVisible()
    await page.locator('[data-sync-device="dev-mini"]').click()
    for (const k of ['settings', 'mcpServers', 'vpsServers', 'accounts', 'secretNotes']) {
      await expect(page.locator(`[data-sync-category="${k}"]`)).toBeDisabled()
    }
    // Untick Projects: the analysis sends only the ticked web categories, never a password.
    await page.locator('[data-sync-category="projects"]').click()
    await page.locator('[data-device-sync-analyze]').click()
    await expect.poll(async () => (await sent(page, 'device_sync_analyze')).length).toBe(1)
    const cmd = (await sent(page, 'device_sync_analyze'))[0]
    expect(cmd.sync).toEqual({ device_id: 'dev-mini', alias: 'mac-mini', categories: ['todos', 'notes', 'slackThreads', 'skillsRules'] })
    await expect(page.locator('[data-device-sync-running]')).toBeVisible()
  })

  test('analyze → review a conflict → apply → report', async ({ page }) => {
    await openPhoneSync(page)
    await page.locator('[data-settings-row="sync"]').click()
    const rid = await analyzeFromMini(page)
    await emit(page, { kind: 'device_sync_progress', request_id: rid, phase: 'downloading', received: 5, total: 10 })
    await expect(page.locator('[data-device-sync-running]')).toContainText('Downloading')
    await emit(page, { kind: 'device_sync_result', request_id: rid, op: 'analyze', ok: true, plan: plan() })
    const review = page.locator('[data-device-sync-review]')
    await expect(review).toContainText('Release checklist')
    await review.locator('[data-sync-conflict="notes/n1"]').getByRole('button', { name: /Keep this machine/ }).click()
    await page.locator('[data-device-sync-apply]').click()
    await expect.poll(async () => (await sent(page, 'device_sync_apply')).length).toBe(1)
    const apply = (await sent(page, 'device_sync_apply'))[0]
    expect(apply.sync).toEqual({ plan_id: 'plan-1', choices: { 'notes/n1': 'b' } })
    expect(apply.client_msg_id).toBeTruthy()
    await emit(page, {
      kind: 'device_sync_result', request_id: apply.request_id, op: 'apply', ok: true,
      report: { counts: { todos: { created: 2, updated: 1 }, notes: { resolvedB: 1 } }, warnings: [
        { code: 'item_failed', params: { section: 'todos', name: 'Ship it', error: '' } },
      ] },
    })
    const report = page.locator('[data-device-sync-report]')
    await expect(report).toContainText('2 new')
    await expect(report).toContainText('details in the desktop app')
  })

  test('a plan with an unresolved project cannot be applied here; Cancel discards it', async ({ page }) => {
    await openPhoneSync(page)
    await page.locator('[data-settings-row="sync"]').click()
    const rid = await analyzeFromMini(page)
    await emit(page, {
      kind: 'device_sync_result', request_id: rid, op: 'analyze', ok: true,
      plan: plan([{ sourceKey: 's1', sourceName: 'shop', repoKeys: [], status: 'ambiguous', candidates: [], remembered: false, items: 2 }]),
    })
    await expect(page.locator('[data-device-sync-blocked]')).toContainText('desktop app')
    await expect(page.locator('[data-device-sync-apply]')).toBeDisabled()
    await page.locator('[data-device-sync-cancel]').click()
    await expect.poll(async () => (await sent(page, 'device_sync_discard')).map((c) => c.sync)).toEqual([{ plan_id: 'plan-1' }])
  })

  test('a rejected saved key shows the short-code message', async ({ page }) => {
    await openPhoneSync(page)
    await page.locator('[data-settings-row="sync"]').click()
    const rid = await analyzeFromMini(page)
    await emit(page, { kind: 'device_sync_result', request_id: rid, op: 'analyze', ok: false, error: 'saved_password_rejected' })
    await expect(page.locator('[data-device-sync-error]')).toContainText('no longer works')
    await expect(page.locator('[data-device-sync-analyze]')).toBeVisible()
  })
})

test.describe('device sync @ desktop layout', () => {
  test.use({ viewport: { width: 1440, height: 900 } })

  test('Settings → Devices: the card shows the last pull and opens the sync dialog', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=device-sync&layout=desktop#/settings')
    await page.locator('[data-settings-section="devices"]').click()
    const card = page.locator('[data-settings-card="device-sync"]')
    await expect(card).toContainText('mac-mini')
    await card.locator('[data-device-sync-open]').click()
    await expect(page.locator('[data-sync-device="dev-mini"]')).toBeVisible()
    await expect(page.locator('[data-sync-device="dev-air"]')).toBeDisabled()
    expect(await sentActions(page)).toContain('device_sync_devices')
  })
})
