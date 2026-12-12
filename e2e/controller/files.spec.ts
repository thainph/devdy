// Web-controller desktop layout — file tree parity (git status + file ops).
// Fixture: `files.json` — host flags: file_read, file_git_status, file_ops.
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

const RUN_QUERY = '/controller.html?fixture=files&layout=desktop'
const RUN_HASH = '#/p/proj-demo/run/run-alpha'
const RUN = `${RUN_QUERY}${RUN_HASH}`
const WIDE = { width: 1440, height: 900 }

/** Navigate to the Files tab in the left rail. */
async function openFilesTab(page: Page) {
  await page.click('button:has-text("Files")')
}

/** Sent commands captured by the fake connection. */
async function sent(page: Page): Promise<{ action: string; path?: string; from?: string; to?: string }[]> {
  return page.evaluate(
    () =>
      (
        (
          window as unknown as {
            __controllerFake?: { sent: { action: string; path?: string; from?: string; to?: string }[] }
          }
        ).__controllerFake?.sent ?? []
      ),
  )
}

test.use({ viewport: WIDE })

test('git-status badges: M=yellow, A=green, D=red, ?=grey appear on files', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)

  await openFilesTab(page)
  // Expand the src/auth directory
  await page.click('[role="treeitem"][aria-label="src"]')
  await page.click('[role="treeitem"][aria-label="auth"]')

  // Modified (M) — yellow
  const loginRow = page.locator('[role="treeitem"][data-tree-path="src/auth/login.ts"]')
  await expect(loginRow).toBeVisible()
  await expect(loginRow.locator('span[aria-label="M"]')).toBeVisible()

  // Added (A) — green
  const sessionRow = page.locator('[role="treeitem"][data-tree-path="src/auth/session.ts"]')
  await expect(sessionRow.locator('span[aria-label="A"]')).toBeVisible()

  // Deleted (D) — red
  const logoutRow = page.locator('[role="treeitem"][data-tree-path="src/auth/logout.ts"]')
  await expect(logoutRow.locator('span[aria-label="D"]')).toBeVisible()

  // Untracked (?) — grey
  const pkgRow = page.locator('[role="treeitem"][data-tree-path="package.json"]')
  await expect(pkgRow.locator('span[aria-label="?"]')).toBeVisible()

  // No badge — clean file
  const readmeRow = page.locator('[role="treeitem"][data-tree-path="README.md"]')
  await expect(readmeRow.locator('span[aria-label]')).toHaveCount(0)
})

test('git-status badge absent when host lacks file_git_status flag', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(`${RUN_QUERY}&dropFeatures=file_git_status${RUN_HASH}`)

  await openFilesTab(page)
  await page.click('[role="treeitem"][aria-label="src"]')
  await page.click('[role="treeitem"][aria-label="auth"]')

  // No status badges at all
  await expect(page.locator('[role="treeitem"] span[aria-label="M"]')).toHaveCount(0)
})

test('new-file / new-folder toolbar buttons appear only when file_ops flag is set', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)
  await openFilesTab(page)
  await expect(page.getByRole('button', { name: 'New file' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'New folder' })).toBeVisible()
})

test('new-file / new-folder buttons absent when file_ops flag missing', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(`${RUN_QUERY}&dropFeatures=file_ops${RUN_HASH}`)
  await openFilesTab(page)
  await expect(page.getByRole('button', { name: 'New file' })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'New folder' })).toHaveCount(0)
})

test('new file: input appears, Enter sends fs_create_file', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)
  await openFilesTab(page)

  await page.getByRole('button', { name: 'New file' }).click()
  const input = page.getByPlaceholder('file-name.txt')
  await expect(input).toBeVisible()

  await input.fill('new-feature.ts')
  await input.press('Enter')

  const cmds = await sent(page)
  expect(cmds.some((c) => c.action === 'fs_create_file' && c.path === 'new-feature.ts')).toBe(true)
  // Each operation carries its own client_msg_id (applied once on a re-send).
  const created = cmds.find((c) => c.action === 'fs_create_file')
  expect(typeof created?.client_msg_id === 'string' && created.client_msg_id.length > 0).toBe(true)
})

test('new folder: input appears, Enter sends fs_create_dir', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)
  await openFilesTab(page)

  await page.getByRole('button', { name: 'New folder' }).click()
  const input = page.getByPlaceholder('folder-name')
  await expect(input).toBeVisible()

  await input.fill('utils')
  await input.press('Enter')

  const cmds = await sent(page)
  expect(cmds.some((c) => c.action === 'fs_create_dir' && c.path === 'utils')).toBe(true)
})

test('new item: Escape cancels without sending a command', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)
  await openFilesTab(page)

  await page.getByRole('button', { name: 'New file' }).click()
  await expect(page.getByPlaceholder('file-name.txt')).toBeVisible()

  await page.keyboard.press('Escape')
  await expect(page.getByPlaceholder('file-name.txt')).toHaveCount(0)

  const cmds = await sent(page)
  expect(cmds.some((c) => c.action === 'fs_create_file')).toBe(false)
})

test('rename: Pencil button sends fs_rename', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)
  await openFilesTab(page)

  const readmeRow = page.locator('[role="treeitem"][data-tree-path="README.md"]')
  await expect(readmeRow).toBeVisible()
  await readmeRow.hover()

  const renameBtn = readmeRow.getByRole('button', { name: 'Rename README.md' })
  await expect(renameBtn).toBeVisible()
  await renameBtn.click()

  // Rename input appears with current name pre-filled
  const renameInput = readmeRow.locator('input[type="text"]')
  await expect(renameInput).toBeVisible()
  await expect(renameInput).toHaveValue('README.md')

  await renameInput.fill('CONTRIBUTING.md')
  await renameInput.press('Enter')

  const cmds = await sent(page)
  expect(cmds.some((c) => c.action === 'fs_rename' && c.from === 'README.md' && c.to === 'CONTRIBUTING.md')).toBe(true)
})

test('delete: Trash button sends fs_delete after confirm', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)
  await openFilesTab(page)

  const readmeRow = page.locator('[role="treeitem"][data-tree-path="README.md"]')
  await readmeRow.hover()
  await readmeRow.getByRole('button', { name: 'Delete README.md' }).click()

  // ConfirmModal should appear — click the destructive confirm button
  await page.getByRole('button', { name: 'Delete' }).last().click()

  const cmds = await sent(page)
  expect(cmds.some((c) => c.action === 'fs_delete' && c.path === 'README.md')).toBe(true)
})

test('delete: dismissed confirm sends no command', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)
  await openFilesTab(page)

  const readmeRow = page.locator('[role="treeitem"][data-tree-path="README.md"]')
  await readmeRow.hover()
  await readmeRow.getByRole('button', { name: 'Delete README.md' }).click()

  // ConfirmModal should appear — click Cancel to dismiss
  await page.getByRole('button', { name: 'Cancel' }).click()

  const cmds = await sent(page)
  expect(cmds.some((c) => c.action === 'fs_delete')).toBe(false)
})

test('dirs: empty directory from dirs field appears in tree', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)
  await openFilesTab(page)

  // Expand src to reach src/empty-dir
  await page.click('[role="treeitem"][aria-label="src"]')

  // The empty dir must be visible (it has no files, only exists via dirs field)
  await expect(page.locator('[role="treeitem"][data-tree-path="src/empty-dir"]')).toBeVisible()
})

test('new file: created inside selected dir when a dir is expanded', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)
  await openFilesTab(page)

  // Click on src/auth dir to select it as context
  await page.click('[role="treeitem"][aria-label="src"]')
  await page.click('[role="treeitem"][aria-label="auth"]')

  // Now create a new file — it should go inside src/auth/
  await page.getByRole('button', { name: 'New file' }).click()
  await page.getByPlaceholder('file-name.txt').fill('types.ts')
  await page.getByPlaceholder('file-name.txt').press('Enter')

  const cmds = await sent(page)
  expect(cmds.some((c) => c.action === 'fs_create_file' && c.path === 'src/auth/types.ts')).toBe(true)
})
