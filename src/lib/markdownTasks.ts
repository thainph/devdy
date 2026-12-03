// Read-only Markdown on the phone (todo / note detail). Pure so node:test can
// run it; the input is markdown-it output with raw HTML off, so the only tags
// are the renderer's own and attribute values are already escaped.

// Checklists: markdown-it (without a plugin) leaves `- [ ] item` as the text
// "[ ] item". Turn the marker at the start of a list item into a disabled
// checkbox.

const MARKER = /<li>(<p>)?\[([ xX])\]\s/g

export function withTaskBoxes(html: string): string {
  return html.replace(MARKER, (_m, p: string | undefined, mark: string) => {
    const checked = mark !== ' ' ? ' checked' : ''
    return `<li class="md-task">${p ?? ''}<input type="checkbox" disabled${checked} aria-hidden="true"> `
  })
}

const IMAGE = /<img src="([^"]*)" alt="([^"]*)"(?: title="[^"]*")?>/g

/** Images become links (their alt text, else the address): the phone never
 * fetches a remote image a note or todo points at. */
export function withImagesAsLinks(html: string): string {
  return html
    .replace(IMAGE, (_m, src: string, alt: string) => `<a href="${src}">${alt || src}</a>`)
    .replace(/<img\b[^>]*>/g, '')
}

/** Only an https link may be opened from a rendered body. */
export function isOpenableLink(href: string | null | undefined): href is string {
  return !!href && /^https:\/\//i.test(href)
}
