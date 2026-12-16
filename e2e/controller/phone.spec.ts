// Phone layout baselines (<1024px). These screenshots guard the Controller's
// phone screens against any visual change while the app around them is
// refactored (session extraction, the desktop layout switch). Re-baseline only
// for an intended phone change: pnpm test:e2e:controller --update-snapshots
import { expect, test, type Page } from '@playwright/test'
import { LINK, PHONE, TABLET, prepare, sentActions } from './helpers'

const VIEWPORTS = { phone: PHONE, tablet: TABLET }

async function openInbox(page: Page): Promise<void> {
  await prepare(page, { token: true })
  await page.goto('/controller.html?fixture=default')
  await expect(page.getByText('npm test -- --watch=false').first()).toBeVisible()
  await expect(page.getByText('Add pagination to the orders API').first()).toBeVisible()
}

/** Same as openInbox but with the phone-tests fixture (includes respond_permission replies). */
async function openInboxPhoneTests(page: Page): Promise<void> {
  await prepare(page, { token: true })
  await page.goto('/controller.html?fixture=phone-tests')
  await expect(page.getByText('npm test -- --watch=false').first()).toBeVisible()
  await expect(page.getByText('Add pagination to the orders API').first()).toBeVisible()
}

for (const [name, viewport] of Object.entries(VIEWPORTS)) {
  test.describe(`phone layout @ ${name}`, () => {
    test.use({ viewport })

    test('link entry', async ({ page }) => {
      await prepare(page)
      await page.goto('/controller.html?fixture=default')
      await expect(page.locator('#app')).not.toBeEmpty()
      await expect(page).toHaveScreenshot(`${name}-link-entry.png`)
    })

    test('otp entry, then pairing lands on the link run', async ({ page }) => {
      await prepare(page)
      const hash = new URLSearchParams(LINK).toString()
      await page.goto(`/controller.html?fixture=default#${hash}`)
      const otp = page.locator('input').first()
      await expect(otp).toBeVisible()
      await expect(page).toHaveScreenshot(`${name}-otp-entry.png`)
      await otp.fill('123456')
      await page.keyboard.press('Enter')
      await expect(page.getByText('I found the problem').first()).toBeVisible()
      expect(await sentActions(page)).toContain('list_runs')
    })

    test('inbox', async ({ page }) => {
      await openInbox(page)
      await expect(page).toHaveScreenshot(`${name}-inbox.png`)
    })

    test('project tab', async ({ page }) => {
      await openInbox(page)
      await page.getByRole('tab', { name: 'Project' }).click()
      await expect(page.getByText('website').first()).toBeVisible()
      await expect(page).toHaveScreenshot(`${name}-projects.png`)
      await page.locator('[data-project-card]').filter({ hasText: 'website' }).getByRole('button', { name: 'Sessions' }).click()
      await expect(page.getByText('Upgrade the build toolchain').first()).toBeVisible()
      await expect(page).toHaveScreenshot(`${name}-project-sessions.png`)
    })

    test('open session', async ({ page }) => {
      await openInbox(page)
      await page.getByText('Fix the login redirect').first().click()
      await expect(page.getByText('I found the problem').first()).toBeVisible()
      await expect(page).toHaveScreenshot(`${name}-session.png`)
    })

    test('running session: a message can be sent while the run is running', async ({ page }) => {
      await openInboxPhoneTests(page)
      await page.getByText('Fix the login redirect').first().click()
      await expect(page.getByText('I found the problem').first()).toBeVisible()
      // Dismiss the pending permission so the composer becomes visible
      await page.getByRole('button', { name: 'Deny' }).first().click()
      // run-alpha has status:"running": with nothing typed there is only Stop.
      const box = page.locator('textarea').first()
      const stop = page.getByRole('button', { name: 'Stop run' })
      const send = page.getByRole('button', { name: 'Send', exact: true })
      await expect(box).toBeEnabled()
      await expect(stop).toBeVisible()
      await expect(send).toHaveCount(0)
      const before = (await sentActions(page)).length
      const turns = async () =>
        (await sentActions(page)).slice(before).filter((a) => a === 'send_chat_message' || a === 'start_run')

      // Whitespace is nothing to send; with a draft, Send joins Stop.
      await box.fill('   ')
      await expect(send).toHaveCount(0)
      await box.fill('Also cover the logout redirect')
      await expect(send).toBeEnabled()
      await expect(stop).toBeVisible()
      await expect(page.getByRole('button', { name: 'Attach file' })).toBeEnabled()
      await expect(page.getByRole('button', { name: 'Expand' })).toBeEnabled()
      await expect(page).toHaveScreenshot(`${name}-session-running-draft.png`)

      // It goes to the running session once, and the run keeps running.
      await send.click()
      await expect.poll(turns).toEqual(['send_chat_message'])
      await expect(box).toHaveValue('')
      await expect(page.getByText('Also cover the logout redirect')).toBeVisible()
      await expect(stop).toBeVisible()
      await expect(send).toHaveCount(0)

      // And again, without waiting for the turn to end.
      await box.fill('And the signup one')
      await send.click()
      await expect.poll(turns).toEqual(['send_chat_message', 'send_chat_message'])
      await expect(box).toHaveValue('')
    })

    test('stop button: single tap arms', async ({ page }) => {
      await openInboxPhoneTests(page)
      await page.getByText('Fix the login redirect').first().click()
      await expect(page.getByText('I found the problem').first()).toBeVisible()
      // Dismiss the pending permission so the composer becomes visible
      await page.getByRole('button', { name: 'Deny' }).first().click()
      // Initial state: stop button present and unarmed
      const stopBtn = page.getByRole('button', { name: 'Stop run' })
      await expect(stopBtn).toBeVisible()
      await stopBtn.click()
      // After one tap the button is armed (aria-pressed=true, label changes)
      await expect(page.getByRole('button', { name: 'Tap again to stop' })).toHaveAttribute('aria-pressed', 'true')
    })

    test('toolbar has attach/capture/expand buttons', async ({ page }) => {
      await openInboxPhoneTests(page)
      await page.getByText('Fix the login redirect').first().click()
      await expect(page.getByText('I found the problem').first()).toBeVisible()
      // Dismiss the pending permission so the composer becomes visible
      await page.getByRole('button', { name: 'Deny' }).first().click()
      await expect(page.getByRole('button', { name: 'Attach file' })).toBeVisible()
      await expect(page.getByRole('button', { name: 'Insert note, thread or todo' })).toBeVisible()
      await expect(page.getByRole('button', { name: 'Expand' })).toBeVisible()
    })

    test('PR tab', async ({ page }) => {
      await openInbox(page)
      await page.getByRole('tab', { name: 'PRs' }).click()
      await expect(page.getByText('Add dark mode toggle to settings').first()).toBeVisible()
      await expect(page).toHaveScreenshot(`${name}-prs.png`)
    })

    test('setting tab', async ({ page }) => {
      await openInbox(page)
      await page.getByRole('tab', { name: 'Setting' }).click()
      await expect(page.getByText('This device', { exact: true })).toBeVisible()
      await expect(page).toHaveScreenshot(`${name}-settings.png`)
    })

    test('todo tab', async ({ page }) => {
      await openInbox(page)
      await page.getByRole('tab', { name: 'Todo' }).click()
      await expect(page.getByText('Plan the next sprint').first()).toBeVisible()
      await expect(page).toHaveScreenshot(`${name}-todo.png`)
    })
  })
}
