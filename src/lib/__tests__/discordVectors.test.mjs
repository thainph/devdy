// The Discord → mrkdwn vectors of the Rust converter, run through the real
// renderer: every link goes where the vector says, and no other markup appears.
//   node --test src/lib/__tests__/discordVectors.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { mrkdwnToHtml } from '../slackMrkdwnCore.ts'
import * as threadUtils from '../slackThreadUtils.ts'

const dir = new URL('../../../src-tauri/src/slack_threads/discord/', import.meta.url)
const load = (name) => JSON.parse(readFileSync(new URL(name, dir), 'utf8'))

const ctx = { users: {}, channels: {}, workspaceDomain: 'discord.com' }
const TAG =
  /^<(?:\/?(?:strong|em|del)|pre class="slack-code-block"|code(?: class="slack-code")?|blockquote class="slack-quote"|span class="slack-mention"|a class="slack-link" href="[^"<>]*"|\/(?:pre|code|blockquote|span|a))>$/
const unescape = (s) =>
  s.replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&amp;/g, '&')

test('markdown vectors render only the expected links and tags', () => {
  const vectors = load('markdown_vectors.json')
  assert.ok(vectors.length > 100)
  for (const { discord, mrkdwn, hrefs = [] } of vectors) {
    const html = mrkdwnToHtml(mrkdwn, ctx)
    const got = [...html.matchAll(/href="([^"]*)"/g)].map((m) => unescape(m[1]))
    assert.deepEqual(got, hrefs, discord)
    for (const [tag] of html.matchAll(/<[^>]*>?/g)) assert.match(tag, TAG, discord)
    const mentions = (html.match(/class="slack-mention"/g) ?? []).length
    assert.equal(mentions, (mrkdwn.match(/<@U\d+>/g) ?? []).length, discord)
  }
})

const { checkDiscordLink } = threadUtils
test(
  'link vectors match the client-side check',
  { skip: checkDiscordLink ? false : 'no Discord link check in this tree' },
  () => {
    for (const { input, error } of load('link_vectors.json')) {
      assert.equal(checkDiscordLink(input), error ?? 'ok', input)
    }
  },
)
