// Delivery Radar hides finished milestones until the toggle shows them, on both
// web layouts. Reuses `shellradar` / `phone-tabbar`, finishing one milestone by
// rewriting the fixture's radar reply from the test; no screenshots.
import { readFileSync } from 'node:fs'
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

type Radar = { snapshots: { board: { milestones: { title: string; closedAt?: string }[] } }[] }

async function finishMilestone(page: Page, fixture: string): Promise<void> {
  const data = JSON.parse(readFileSync(new URL(`./fixtures/${fixture}.json`, import.meta.url), 'utf8')) as {
    replies: Record<string, unknown[]>
  }
  const frame = structuredClone((data.replies.radar_refresh ?? data.replies.radar_list)[0]) as Radar
  for (const s of frame.snapshots) {
    for (const m of s.board.milestones) if (m.title.startsWith('v1.3')) m.closedAt = '2026-06-01T00:00:00Z'
  }
  await page.evaluate(
    (f) => (window as unknown as { __controllerFake: { emit: (f: unknown) => void } }).__controllerFake.emit(f),
    frame,
  )
}

test('desktop: finished milestones are hidden by default and the choice is kept', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  await prepare(page, { token: true })
  const pane = page.locator('[data-pane-key="radar"]')
  const open = async () => {
    await page.goto('/controller.html?fixture=shellradar&layout=desktop#/radar')
    await pane.getByRole('button', { name: 'Milestone', exact: true }).or(pane.getByRole('button', { name: 'Milestones', exact: true })).first().click()
    await expect(pane.getByText('v1.2 – Auth refactor')).toBeVisible()
    await finishMilestone(page, 'shellradar')
  }
  await open()
  const toggle = pane.getByRole('button', { name: 'Show finished (1)' })
  await expect(toggle).toHaveAttribute('aria-pressed', 'false')
  await expect(pane.getByText('v1.3 – Dashboard')).toHaveCount(0)
  await toggle.click()
  await expect(pane.getByText('v1.3 – Dashboard')).toBeVisible()
  expect(await page.evaluate(() => localStorage.getItem('devdy:radarShowDoneMilestones'))).toBe('1')
})

test('phone: finished milestones are hidden until the toggle shows them', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await prepare(page, { token: true })
  await page.goto('/controller.html?fixture=phone-tabbar')
  await page.getByRole('tab', { name: 'Radar' }).click()
  await expect(page.getByText('v1.3 – Dashboard')).toBeVisible()
  await expect(page.getByRole('button', { name: /Show finished/ })).toHaveCount(0)
  await finishMilestone(page, 'phone-tabbar')
  const toggle = page.getByRole('button', { name: 'Show finished (1)' })
  await expect(toggle).toHaveAttribute('aria-pressed', 'false')
  await expect(page.getByText('v1.3 – Dashboard')).toHaveCount(0)
  await toggle.click()
  await expect(page.getByText('v1.3 – Dashboard')).toBeVisible()
})
