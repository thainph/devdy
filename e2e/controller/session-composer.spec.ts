// The desktop layout's session pane, composer track: what the desktop RunView
// has around its composer (quota, budget preflight, saved prompts, the
// Slack / note / todo picker, engine switch, Edit & resend, attachments), its
// header and shortcuts. Fixture: fixtures/session.json (the default Host plus
// this track's features).
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

const RUN = '/controller.html?fixture=session&layout=desktop#/p/proj-demo/run/run-alpha'
const VIEWPORT = { width: 1440, height: 900 }

type Sent = { action: string; run_id?: string; text?: string; override_budget?: boolean; [k: string]: unknown }
async function sent(page: Page): Promise<Sent[]> {
  return page.evaluate(() => (window as unknown as { __controllerFake?: { sent: Sent[] } }).__controllerFake?.sent ?? [])
}
async function emit(page: Page, frame: unknown): Promise<void> {
  await page.evaluate((f) => (window as unknown as { __controllerFake: { emit: (f: unknown) => void } }).__controllerFake.emit(f), frame)
}
/** The page's Mod key (⌘ when it believes it is on a Mac, else Ctrl). */
async function mod(page: Page): Promise<'Meta' | 'Control'> {
  return page.evaluate(() => {
    const nav = navigator as Navigator & { userAgentData?: { platform?: string } }
    return /mac|iphone|ipad|ipod/i.test(nav.userAgentData?.platform || navigator.platform || navigator.userAgent) ? 'Meta' : 'Control'
  })
}
const pane = (page: Page) => page.locator('[data-pane="left"] [data-pane-key="run"]')

async function open(page: Page, url = RUN): Promise<ReturnType<typeof pane>> {
  await prepare(page, { token: true })
  await page.goto(url)
  const run = pane(page)
  await expect(run.getByText('I found the problem').first()).toBeVisible()
  return run
}

/** The run's account over its 5-hour limit. */
const OVER_BUDGET = {
  kind: 'plan_usage',
  claude: null,
  codex: null,
  claude_account: 'acct-1',
  claude_accounts: [
    {
      id: 'acct-1',
      label: 'Personal',
      active: true,
      budget: null,
      windows: {
        five_hour: { percent: 104, is_warning: true, is_over: true, reset: '2026-06-01T12:00:00Z', captured_at: '2026-06-01T09:55:00Z' },
        week: null,
        plan: 'max',
      },
    },
  ],
  claude_windows: null,
  codex_windows: null,
}

test.use({ viewport: VIEWPORT })

test.describe('composer: quota', () => {
  test('the quota chip shows full account names and opens the quota sheet', async ({ page }) => {
    const run = await open(page)
    // The new chip uses BudgetBadgeView: full account label "Personal" is visible
    // in the chip, and the accessible name contains the account name too.
    const chip = run.locator('.run-composer').getByRole('button', { name: /Quota.*Personal/ })
    await expect(chip).toBeVisible()
    await expect(chip).toContainText('Personal')
    await expect(chip).toContainText('42')
    await chip.click()
    await expect(page.getByRole('dialog').getByText('Personal').first()).toBeVisible()
  })

  test('over budget: the send asks first, and goes with the override', async ({ page }) => {
    const run = await open(page)
    await emit(page, OVER_BUDGET)
    const input = run.locator('.run-composer textarea')
    await input.fill('One more thing')
    await input.press('Enter')
    const dialog = page.getByRole('dialog').filter({ hasText: 'Budget exceeded' })
    await expect(dialog).toBeVisible()
    await dialog.getByRole('button', { name: 'Cancel' }).click()
    await expect(dialog).toHaveCount(0)
    await page.waitForTimeout(100)
    expect((await sent(page)).some((c) => c.text === 'One more thing')).toBe(false)
    await expect(input).toHaveValue('One more thing')

    await input.press('Enter')
    await dialog.getByRole('button', { name: 'Continue' }).click()
    await expect.poll(async () => (await sent(page)).find((c) => c.text === 'One more thing')?.override_budget).toBe(true)
  })

  test('an older Host without the override: no question, the Host decides', async ({ page }) => {
    const run = await open(page, RUN.replace('&layout', '&dropFeatures=budget_override&layout'))
    await emit(page, OVER_BUDGET)
    const input = run.locator('.run-composer textarea')
    await input.fill('Go on')
    await input.press('Enter')
    await expect.poll(async () => (await sent(page)).find((c) => c.text === 'Go on')?.action).toBeTruthy()
    expect((await sent(page)).find((c) => c.text === 'Go on')?.override_budget).toBeUndefined()
  })
})

test.describe('composer: saved prompts', () => {
  test('search, arrows and Enter insert the prompt on its own line, unsent', async ({ page }) => {
    const run = await open(page)
    const input = run.locator('.run-composer textarea')
    await input.fill('Context first')
    await run.getByRole('button', { name: 'Insert a saved prompt' }).click()
    const search = page.getByPlaceholder('Search prompts…')
    await expect(search).toBeFocused()
    // Keyboard only: a row under a resting pointer would take the highlight.
    await page.mouse.move(0, 0)
    await search.fill('unit')
    await expect(page.getByRole('button', { name: /Review checklist/ })).toHaveCount(0)
    await search.fill('')
    // The cleared search has re-rendered (and reset the highlight) before moving it.
    await expect(page.getByRole('button', { name: /Review checklist/ })).toBeVisible()
    await search.press('ArrowDown')
    await search.press('Enter')
    await expect(input).toHaveValue('Context first\nAdd unit tests for the change.')
    expect((await sent(page)).some((c) => c.text?.includes('Add unit tests'))).toBe(false)
  })
})

test.describe('composer: Slack / note / todo picker', () => {
  test('the kind filter narrows, Enter inserts the reference and links it to the run', async ({ page }) => {
    const run = await open(page)
    const input = run.locator('.run-composer textarea')
    await run.getByRole('button', { name: 'Insert a Slack / Discord thread, note or todo' }).click()
    const search = page.getByPlaceholder('Search…')
    await expect(search).toBeFocused()
    // All kinds, this project's first.
    await expect(page.getByRole('button', { name: /Prod login loop/ })).toBeVisible()
    await expect(page.getByRole('button', { name: /Write release notes/ })).toBeVisible()
    // Done todos only on request.
    await expect(page.getByRole('button', { name: /Rotate staging credentials/ })).toHaveCount(0)
    await page.getByRole('button', { name: 'Show done' }).click()
    await expect(page.getByRole('button', { name: /Rotate staging credentials/ })).toBeVisible()
    await page.getByRole('radio', { name: 'Note' }).or(page.getByRole('button', { name: 'Note', exact: true })).first().click()
    await expect(page.getByRole('button', { name: /Prod login loop/ })).toHaveCount(0)
    await search.fill('login')
    await search.press('Enter')
    await expect(input).toHaveValue(/\[Note\] Login flow notes \(id: note-1\)/)
    await expect
      .poll(async () => (await sent(page)).find((c) => c.action === 'linked_run_link'))
      .toMatchObject({ link_kind: 'note', item_id: 'note-1', run_id: 'run-alpha' })
    // The notes list was asked without a filter (the Notes screen's own is left alone).
    expect((await sent(page)).some((c) => c.action === 'note_list' && !c.project_id)).toBe(true)
  })

  test('an older Host without run links: the reference goes in, nothing is linked', async ({ page }) => {
    const run = await open(page, RUN.replace('&layout', '&dropFeatures=run_links&layout'))
    await run.getByRole('button', { name: 'Insert a Slack / Discord thread, note or todo' }).click()
    await page.getByPlaceholder('Search…').fill('release')
    await page.getByPlaceholder('Search…').press('Enter')
    await expect(run.locator('.run-composer textarea')).toHaveValue(/\[Todo\] \(id: todo-1\)/)
    await page.waitForTimeout(100)
    expect((await sent(page)).some((c) => c.action === 'linked_run_link')).toBe(false)
  })
})

test.describe('composer: model pin (settings-driven)', () => {
  const BETA = RUN.replace('run/run-alpha', 'run/run-beta')

  test('model picker on a Codex run shows only Codex models; selecting one pins it', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(BETA)
    const run = pane(page)
    await expect(run.getByText('Pagination is in').first()).toBeVisible()
    // Open the settings popover (chip-based model section is immediately visible)
    await run.getByRole('button', { name: /Run options/ }).click()
    const dialog = page.getByRole('dialog', { name: 'Run options' })
    // Only Codex model chips — no Claude model chips
    await expect(dialog.getByRole('radio', { name: /Codex 5\.3/ })).toBeVisible()
    await expect(dialog.getByRole('radio', { name: /Opus/ })).not.toBeVisible()
    // Picking a Codex model chip pins it via set_run_model_pin — no engine-switch modal
    await dialog.getByRole('radio', { name: /Codex 5\.3/ }).click()
    await expect
      .poll(async () => (await sent(page)).find((c) => c.action === 'set_run_model_pin'))
      .toMatchObject({ run_id: 'run-beta', model: 'gpt-5.3-codex' })
    // The handoff modal (run.switchTo + run.handoffIntro) must not appear.
    await expect(page.getByRole('dialog').filter({ hasText: /Would you like to continue/ })).not.toBeVisible()
  })

  test('model picker on a Claude run shows only Claude models; selecting one pins it', async ({ page }) => {
    // Use run-beta but emit a run_meta with engine=claude to test the Claude picker.
    await prepare(page, { token: true })
    await page.goto(BETA)
    const run = pane(page)
    await expect(run.getByText('Pagination is in').first()).toBeVisible()
    // Push a run_meta that switches the engine to Claude
    await emit(page, { kind: 'run_meta', run_id: 'run-beta', engine: 'claude', model: 'claude-sonnet-4-6', model_pin: '' })
    // Open the settings popover
    await run.getByRole('button', { name: /Run options/ }).click()
    const dialog = page.getByRole('dialog', { name: 'Run options' })
    // Only Claude model chips — no Codex model chips
    await expect(dialog.getByRole('radio', { name: /Opus 5\.5/ }).first()).toBeVisible()
    await expect(dialog.getByRole('radio', { name: /Codex 5\.3/ })).not.toBeVisible()
    // Picking an Opus chip pins it via set_run_model_pin
    await dialog.getByRole('radio', { name: /Opus 5\.5/ }).first().click()
    await expect
      .poll(async () => (await sent(page)).find((c) => c.action === 'set_run_model_pin'))
      .toMatchObject({ run_id: 'run-beta', model: 'claude-opus-5-5' })
  })
})

test.describe('composer: Edit & resend', () => {
  test('asks before replacing a draft and brings the images back', async ({ page }) => {
    const run = await open(page)
    const input = run.locator('.run-composer textarea')
    // Send a message with an image (dropped), echoed once the Host took it.
    await page.evaluate(() => {
      const dt = new DataTransfer()
      const png = Uint8Array.from(atob('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII='), (c) => c.charCodeAt(0))
      dt.items.add(new File([png], 'shot.png', { type: 'image/png' }))
      const el = document.querySelector('[data-pane-key="run"] .run-composer textarea')!
      for (const t of ['dragenter', 'drop']) el.dispatchEvent(new DragEvent(t, { bubbles: true, cancelable: true, dataTransfer: dt }))
    })
    await expect(run.locator('.run-composer img[src^="data:image/png"]')).toHaveCount(1)
    await input.fill('Look at this screenshot')
    await input.press('Enter')
    await expect(input).toHaveValue('')
    await expect(run.locator('.run-composer img[src^="data:image/png"]')).toHaveCount(0)

    await input.fill('half-written draft')
    const msg = run.locator('.run-conversation, [class*="stream"]').getByText('Look at this screenshot').last()
    await msg.hover()
    await run.getByRole('button', { name: 'Edit & resend' }).last().click()
    const dialog = page.getByRole('dialog').filter({ hasText: 'Replace the current draft?' })
    await expect(dialog).toBeVisible()
    await dialog.getByRole('button', { name: 'Cancel' }).click()
    await expect(input).toHaveValue('half-written draft')

    await msg.hover()
    await run.getByRole('button', { name: 'Edit & resend' }).last().click()
    await dialog.getByRole('button', { name: 'Replace' }).click()
    await expect(input).toHaveValue('Look at this screenshot')
    await expect(run.locator('.run-composer img[src^="data:image/png"]')).toHaveCount(1)
  })
})

test.describe('composer: file attachments', () => {
  async function dropPdf(page: Page): Promise<void> {
    await page.evaluate(() => {
      const dt = new DataTransfer()
      dt.items.add(new File(['%PDF-1.4'], 'report.pdf', { type: 'application/pdf' }))
      const el = document.querySelector('[data-pane-key="run"] .run-composer textarea')!
      for (const t of ['dragenter', 'drop']) el.dispatchEvent(new DragEvent(t, { bubbles: true, cancelable: true, dataTransfer: dt }))
    })
  }

  test('a non-image file is uploaded to the Host and goes in by its path', async ({ page }) => {
    const run = await open(page)
    await dropPdf(page)
    await expect(run.locator('.run-composer').getByText('report.pdf')).toBeVisible()
    const upload = (await sent(page)).find((c) => c.action === 'run_upload_file')
    expect(upload).toMatchObject({ run_id: 'run-alpha', file_name: 'report.pdf', data_base64: btoa('%PDF-1.4') })
    expect(typeof upload?.client_msg_id).toBe('string')
    const input = run.locator('.run-composer textarea')
    await input.fill('Summarise the report')
    await input.press('Enter')
    await expect
      .poll(async () => (await sent(page)).find((c) => c.text?.startsWith('Summarise the report'))?.text)
      .toBe('Summarise the report\n\nAttached files:\n- `/work/demo-app/.devdy/uploads/abc/report.pdf`')
    await expect(run.locator('.run-composer').getByText('report.pdf')).toHaveCount(0)
  })

  test('an older Host without uploads: images only, as before', async ({ page }) => {
    const run = await open(page, RUN.replace('&layout', '&dropFeatures=file_upload&layout'))
    await dropPdf(page)
    await expect(page.getByText(/report\.pdf is not an image/)).toBeVisible()
    expect((await sent(page)).some((c) => c.action === 'run_upload_file')).toBe(false)
    await expect(run.locator('.run-composer').getByText('report.pdf')).toHaveCount(0)
  })
})

test.describe('header', () => {
  const ISSUE = RUN.replace('run/run-alpha', 'run/run-issue')

  test('an issue run: #ref in the title bar, + Todo files it under the run', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(ISSUE)
    const run = pane(page)
    await expect(run.getByText('The cookie is SameSite=Strict.')).toBeVisible()
    await expect(run.locator('.run-titlebar')).toContainText('#123')
    await run.locator('.run-header').getByRole('button', { name: 'New todo' }).first().click()
    const modal = page.getByRole('dialog').filter({ has: page.getByRole('button', { name: 'Add todo' }) })
    await expect(modal.locator('textarea')).toHaveValue('Login loops on Safari')
    await modal.getByRole('button', { name: 'Add todo' }).click()
    await expect
      .poll(async () => (await sent(page)).find((c) => c.action === 'todo_add'))
      .toMatchObject({ text: 'Login loops on Safari', project_id: 'proj-demo', source_url: 'https://github.com/acme/demo-app/issues/123' })
    await expect
      .poll(async () => (await sent(page)).find((c) => c.action === 'linked_run_link'))
      .toMatchObject({ link_kind: 'todo', item_id: 'todo-new', run_id: 'run-issue', link_source: 'captured' })
  })

  test('a plain session has no ref and no + Todo', async ({ page }) => {
    const run = await open(page)
    await expect(run.locator('.run-titlebar')).not.toContainText('#')
    await expect(run.locator('.run-header').getByRole('button', { name: 'New todo' })).toHaveCount(0)
  })

  test('⌘B and the list buttons hide and show History', async ({ page }) => {
    const run = await open(page)
    const history = run.locator('.run-history')
    await expect(history).toBeVisible()
    // As on the desktop, "Hide the list" sits in the head's split-button menu.
    await history.getByRole('button', { name: 'More options' }).click()
    await page.getByRole('menuitem', { name: /Hide the list/i }).click()
    await expect(history).toHaveCount(0)
    // Shown again from the header.
    await run.locator('.run-header').getByRole('button', { name: /Show the list/i }).click()
    await expect(history).toBeVisible()
    await run.locator('.run-titlebar').click()
    await page.keyboard.press(`${await mod(page)}+b`)
    await expect(history).toHaveCount(0)
    // The title bar's toggle peeks at it, floating.
    await run.locator('.run-titlebar').getByRole('button').first().click()
    await expect(history).toBeVisible()
    await expect(history).toHaveClass(/is-floating/)
    await page.keyboard.press(`${await mod(page)}+b`)
    await expect(history).not.toHaveClass(/is-floating/)
  })
})

test.describe('shortcuts', () => {
  test('⌘⇧. stops the running turn; ⌘F focuses the History search', async ({ page }) => {
    const run = await open(page)
    await run.locator('.run-titlebar').click()
    await page.keyboard.press(`${await mod(page)}+Shift+Period`)
    await expect.poll(async () => (await sent(page)).filter((c) => c.action === 'cancel_run' && c.run_id === 'run-alpha').length).toBe(1)
    await page.keyboard.press(`${await mod(page)}+f`)
    await expect(run.getByRole('textbox', { name: 'Search sessions…' })).toBeFocused()
  })

  test('⌘⇧. on a finished session sends nothing', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(RUN.replace('run/run-alpha', 'run/run-beta'))
    const run = pane(page)
    await expect(run.getByText('Pagination is in').first()).toBeVisible()
    await page.keyboard.press(`${await mod(page)}+Shift+Period`)
    await page.waitForTimeout(100)
    expect((await sent(page)).some((c) => c.action === 'cancel_run')).toBe(false)
  })
})

test.describe('header: linked items', () => {
  test('the todo / note menus list what the run is linked to; a row opens it', async ({ page }) => {
    const run = await open(page)
    expect((await sent(page)).some((c) => c.action === 'run_links_list' && c.run_id === 'run-alpha')).toBe(true)
    const header = run.locator('.run-header')
    // No linked thread: no Slack menu.
    await expect(header.getByRole('button', { name: /linked threads?/i })).toHaveCount(0)
    await expect(header.getByRole('button', { name: 'Notes of this session — none linked yet' })).toBeVisible()
    const todos = header.getByRole('button', { name: '1 linked todo' })
    await todos.click()
    const menu = page.locator('[role="menu"], .ui-popover').filter({ hasText: 'Write release notes' }).first()
    await expect(menu).toBeVisible()
    await menu.getByText('Write release notes').click()
    await expect(page.locator('[data-pane-key="todos"], [data-pane-key="items"]').first()).toBeVisible()
  })

  test('+ New todo of the menu: the dialog files it under the run', async ({ page }) => {
    const run = await open(page)
    const header = run.locator('.run-header')
    await header.getByRole('button', { name: '1 linked todo' }).click()
    await page.getByRole('menuitem', { name: 'New Todo' }).click()
    const modal = page.getByRole('dialog').filter({ has: page.getByRole('button', { name: 'Add todo' }) })
    await modal.locator('textarea').fill('Check the Safari cookie')
    await modal.getByRole('button', { name: 'Add todo' }).click()
    await expect
      .poll(async () => (await sent(page)).find((c) => c.action === 'todo_add'))
      .toMatchObject({ text: 'Check the Safari cookie', project_id: 'proj-demo' })
    await expect
      .poll(async () => (await sent(page)).find((c) => c.action === 'linked_run_link'))
      .toMatchObject({ link_kind: 'todo', item_id: 'todo-new', run_id: 'run-alpha', link_source: 'captured' })
  })
})

test.describe('History list header', () => {
  test('status filter, density and reset view, client side', async ({ page }) => {
    const run = await open(page)
    const rail = run.locator('.run-history-list')
    await expect(rail.getByText('Add pagination to the orders API')).toBeVisible()
    const history = run.locator('.run-history')
    // The "1 waiting" badge filters to the sessions waiting for you.
    await history.getByRole('button', { name: '1 waiting' }).click()
    await expect(rail.getByText('Add pagination to the orders API')).toHaveCount(0)
    await expect(rail.getByText('Fix the login redirect')).toBeVisible()
    await expect(history.getByText('Clear filters')).toBeVisible()
    await history.getByText('Clear filters').click()
    await expect(rail.getByText('Add pagination to the orders API')).toBeVisible()
    // The sliders menu: Unread, then the dense rows, then back to defaults.
    await history.getByRole('button', { name: /Filter|Sort/i }).click()
    await page.getByRole('menuitemradio', { name: /Unread/ }).or(page.getByText('Unread', { exact: true })).first().click()
    await expect(rail.getByText('Fix the login redirect')).toHaveCount(0)
    await expect(rail.getByText('Add pagination to the orders API')).toBeVisible()
    await page.getByText('Dense', { exact: true }).click()
    await page.getByText('Reset to defaults').click()
    await expect(rail.getByText('Fix the login redirect')).toBeVisible()
    expect((await sent(page)).filter((c) => c.action === 'list_runs').length).toBeLessThan(3)
  })
})

test.describe('transcript', () => {
  test('each run keeps its reading position', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(RUN.replace('run/run-alpha', 'run/run-beta'))
    const run = pane(page)
    await expect(run.getByText('Pagination is in').first()).toBeVisible()
    // Read from step 10: its prompt at the top of the transcript's scroller,
    // and the scroll event handled before anything else happens. No wait for
    // the debounced capture — leaving the run must capture it on its own.
    const atTop = await page.evaluate(() => {
      const step = [...document.querySelectorAll('[data-pane-key="run"] [data-user-turn]')].find((n) => n.textContent?.includes('Step 10:')) as HTMLElement
      const el = step.closest('.overflow-auto') as HTMLElement
      // A reader's scroll starts with an input; without one it is a layout shift,
      // which following the latest output undoes.
      el.dispatchEvent(new WheelEvent('wheel', { deltaY: -100 }))
      el.scrollTop += step.getBoundingClientRect().top - el.getBoundingClientRect().top
      el.dispatchEvent(new Event('scroll'))
      return Math.abs(step.getBoundingClientRect().top - el.getBoundingClientRect().top) < 2
    })
    expect(atTop).toBe(true)
    // Away and back.
    await run.locator('.run-history-list').getByText('Fix the login redirect').click()
    await expect(run.getByText('I found the problem').first()).toBeVisible()
    await run.locator('.run-history-list').getByText('Add pagination to the orders API').click()
    await expect(run.getByText('Step 10: check the orders endpoint')).toBeInViewport()
    await expect(run.getByText('Pagination is in')).not.toBeInViewport()
  })
})

test.describe('transcript: selection', () => {
  test('a selection in the conversation becomes a todo filed under the run', async ({ page }) => {
    const run = await open(page)
    await expect(run.getByText('I found the problem').first()).toBeVisible()
    // Select the start of the assistant's answer, as a drag would.
    await page.evaluate(() => {
      const walker = document.createTreeWalker(document.querySelector('[data-pane-key="run"] .run-column')!, NodeFilter.SHOW_TEXT)
      let node: Node | null
      while ((node = walker.nextNode()) && !node.textContent?.includes('I found the problem'));
      const range = document.createRange()
      range.setStart(node!, node!.textContent!.indexOf('I found'))
      range.setEnd(node!, node!.textContent!.indexOf('I found') + 'I found the problem'.length)
      const sel = window.getSelection()!
      sel.removeAllRanges()
      sel.addRange(range)
      window.dispatchEvent(new MouseEvent('mouseup'))
    })
    const bar = page.getByRole('button', { name: 'Todo', exact: true })
    await expect(bar).toBeVisible()
    await bar.click()
    const modal = page.getByRole('dialog').filter({ has: page.getByRole('button', { name: 'Add todo' }) })
    await expect(modal.locator('textarea')).toHaveValue(/^I found the problem/)
    await modal.getByRole('button', { name: 'Add todo' }).click()
    await expect
      .poll(async () => (await sent(page)).find((c) => c.action === 'linked_run_link'))
      .toMatchObject({ link_kind: 'todo', item_id: 'todo-new', run_id: 'run-alpha', link_source: 'captured' })
  })
})

test.describe('side panels: Bash', () => {
  test('Show in chat scrolls to the call; a cut result loads its full output', async ({ page }) => {
    const run = await open(page)
    await run.getByRole('button', { name: /Open Bash/ }).click()
    const panel = run.locator('.side-pane')
    await expect(panel).toBeVisible()
    await panel.getByRole('button', { name: 'npm run build' }).click()
    await panel.getByRole('button', { name: 'Output truncated — load full output' }).click()
    await expect(panel.getByText('built 3/3 FULL')).toBeVisible()
    expect((await sent(page)).find((c) => c.action === 'run_tool_result')).toMatchObject({ run_id: 'run-alpha', item_id: 'tu-bash' })
    await panel.getByRole('button', { name: 'Show in chat' }).first().click()
    await expect(run.locator('[data-tool-id="tu-bash"]')).toBeInViewport()
  })

  test('an older Host: no full-output link', async ({ page }) => {
    const run = await open(page, RUN.replace('&layout', '&dropFeatures=tool_result&layout'))
    await run.getByRole('button', { name: /Open Bash/ }).click()
    await run.locator('.side-pane').getByRole('button', { name: 'npm run build' }).click()
    await expect(run.locator('.side-pane').getByText('built 1/3')).toBeVisible()
    await expect(run.getByRole('button', { name: 'Output truncated — load full output' })).toHaveCount(0)
  })
})
