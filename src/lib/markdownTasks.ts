// Read-only checklists for rendered Markdown: markdown-it (without a plugin)
// leaves `- [ ] item` as the text "[ ] item". Turn the marker at the start of
// a list item into a disabled checkbox. Pure so node:test can run it; the
// input is markdown-it output with raw HTML off, so the markers are plain text.

const MARKER = /<li>(<p>)?\[([ xX])\]\s/g

export function withTaskBoxes(html: string): string {
  return html.replace(MARKER, (_m, p: string | undefined, mark: string) => {
    const checked = mark !== ' ' ? ' checked' : ''
    return `<li class="md-task">${p ?? ''}<input type="checkbox" disabled${checked} aria-hidden="true"> `
  })
}
