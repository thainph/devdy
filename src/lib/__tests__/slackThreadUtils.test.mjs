// Unit tests for lib/slackThreadUtils.ts (message grouping, sidebar tree,
// initials, link check). Run: node --test src/lib/__tests__/
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  checkThreadLink,
  checkDiscordLink,
  checkAddLink,
  checkLinkWithProvider,
  missingTokenProvider,
  reactionText,
  createSeenGuard,
  groupMessages,
  groupThreads,
  initials,
  matchesActivity,
} from '../slackThreadUtils.ts'

const T0 = Date.parse('2026-10-08T09:00:00Z')

function msg(seq, userId, minutes, extra = {}) {
  return {
    ts: String(seq),
    seq,
    userId,
    botId: null,
    authorName: userId ?? 'bot',
    avatarPath: null,
    subtype: null,
    textRaw: 'x',
    textVi: null,
    translateStatus: 'pending',
    translateError: null,
    editedTs: null,
    postedAt: new Date(T0 + minutes * 60_000).toISOString(),
    reactions: [],
    fileIds: [],
    ...extra,
  }
}

test('parent never groups; first reply never groups with parent', () => {
  const rows = groupMessages([msg(0, 'U1', 0), msg(1, 'U1', 1), msg(2, 'U1', 2)])
  assert.deepEqual(
    rows.map((r) => [r.isParent, r.continued]),
    [
      [true, false],
      [false, false],
      [false, true],
    ],
  )
})

test('same sender within 5 minutes groups; gap > 5 min or other sender breaks', () => {
  const rows = groupMessages([
    msg(0, 'U1', 0),
    msg(1, 'U2', 1),
    msg(2, 'U2', 6), // exactly 5 min later → grouped
    msg(3, 'U2', 12), // 6 min later → new group
    msg(4, 'U1', 13), // other sender
    msg(5, null, 13, { botId: 'B1' }),
    msg(6, null, 14, { botId: 'B1' }), // same bot → grouped
  ])
  assert.deepEqual(
    rows.map((r) => r.continued),
    [false, false, true, false, false, false, true],
  )
})

test('rows are ordered by seq', () => {
  const rows = groupMessages([msg(2, 'U1', 2), msg(0, 'U1', 0), msg(1, 'U2', 1)])
  assert.deepEqual(rows.map((r) => r.message.seq), [0, 1, 2])
})

function thread(id, position, workspace, channel, extra = {}) {
  return { id, position, workspace, workspaceDomain: null, channel, channelId: null, ...extra }
}

test('sidebar groups workspace → channel ordered by min(position)', () => {
  const groups = groupThreads([
    thread('a', 5, 'malme', 'dev'),
    thread('b', 1, 'malme', 'ops'),
    thread('c', 3, 'malme', 'dev'),
    thread('d', 2, null, null, { workspaceDomain: 'x.slack.com', channelId: 'C9' }),
    thread('e', 9, null, null),
  ])
  assert.deepEqual(
    groups.map((g) => [g.label, g.channels.map((c) => [c.label, c.threads.map((t) => t.id)])]),
    [
      ['malme', [['#ops', ['b']], ['#dev', ['c', 'a']]]],
      ['x.slack.com', [['#C9', ['d']]]],
      [null, [[null, ['e']]]],
    ],
  )
})

test('initials', () => {
  assert.equal(initials('Nguyen Thai'), 'NT')
  assert.equal(initials('ken'), 'KE')
  assert.equal(initials('thai.nph'), 'TN')
  assert.equal(initials('  '), '?')
})

test('thread link check mirrors spec §4', () => {
  assert.equal(checkThreadLink('https://malme.slack.com/archives/C0B83GHDTFG/p1789877283026359'), 'ok')
  assert.equal(
    checkThreadLink(
      'https://malme.slack.com/archives/C0B83GHDTFG/p1789877300000100?thread_ts=1789877283.026359&cid=C0B83GHDTFG',
    ),
    'ok',
  )
  assert.equal(checkThreadLink('<https://malme.slack.com/archives/C0B83GHDTFG/p1789877283026359>'), 'ok')
  assert.equal(
    checkThreadLink('https://malme.slack.com/archives/C0B83GHDTFG/p1789877300000100?thread_ts=1789877283.026359&cid=C999'),
    'invalid_link',
  )
  assert.equal(checkThreadLink('https://malme.slack.com/archives/D01ABCDEFG/p1789877283026359'), 'dm_unsupported')
  assert.equal(checkThreadLink('https://evil.com/archives/C0B83GHDTFG/p1789877283026359'), 'invalid_link')
  assert.equal(checkThreadLink('https://malme.slack.com/archives/C0B83GHDTFG/1789877283026359'), 'invalid_link')
  assert.equal(checkThreadLink('https://malme.slack.com/archives/C0B83GHDTFG/p178987728302635'), 'invalid_link')
  assert.equal(checkThreadLink('abc'), 'invalid_link')
})

test('seen guard: once per (thread, newest reply) — breaks the mark-seen → changed → reload loop', () => {
  const guard = createSeenGuard()
  assert.equal(guard.take('t1', '1.000001'), true)
  // The reload triggered by our own mark-seen must not mark again.
  for (let i = 0; i < 5; i++) assert.equal(guard.take('t1', '1.000001'), false)
  // A new reply arrives → marked once more.
  assert.equal(guard.take('t1', '1.000002'), true)
  assert.equal(guard.take('t1', '1.000002'), false)
  // Other thread is independent; no messages → nothing to mark.
  assert.equal(guard.take('t2', '1.000001'), true)
  assert.equal(guard.take('t3', null), false)
  // A failed request releases the pair for a retry.
  guard.release('t2', '1.000001')
  assert.equal(guard.take('t2', '1.000001'), true)
})

test('Discord link check: valid links', () => {
  assert.equal(checkDiscordLink('https://discord.com/channels/123456789012345/987654321098765'), 'ok')
  assert.equal(checkDiscordLink('https://discord.com/channels/123456789012345/987654321098765/111222333444555'), 'ok')
  assert.equal(checkDiscordLink('https://ptb.discord.com/channels/123456789012345/987654321098765'), 'ok')
  assert.equal(checkDiscordLink('https://canary.discord.com/channels/123456789012345/987654321098765'), 'ok')
  assert.equal(checkDiscordLink('https://discordapp.com/channels/123456789012345/987654321098765'), 'ok')
  // <…> wrapping
  assert.equal(checkDiscordLink('<https://discord.com/channels/123456789012345/987654321098765>'), 'ok')
  // Trailing slash stripped
  assert.equal(checkDiscordLink('https://discord.com/channels/123456789012345/987654321098765/'), 'ok')
  // Query/fragment stripped
  assert.equal(checkDiscordLink('https://discord.com/channels/123456789012345/987654321098765?foo=bar'), 'ok')
})

test('Discord link check: dm_unsupported', () => {
  assert.equal(checkDiscordLink('https://discord.com/channels/@me/987654321098765'), 'dm_unsupported')
})

test('Discord link check: invalid links', () => {
  // Evil subdomain
  assert.equal(checkDiscordLink('https://discord.com.evil.com/channels/123456789012345/987654321098765'), 'invalid_link')
  // Port
  assert.equal(checkDiscordLink('https://discord.com:443/channels/123456789012345/987654321098765'), 'invalid_link')
  // No /channels/
  assert.equal(checkDiscordLink('https://discord.com/app/123456789012345/987654321098765'), 'invalid_link')
  // Too few id segments
  assert.equal(checkDiscordLink('https://discord.com/channels/123456789012345'), 'invalid_link')
  // Too many id segments
  assert.equal(checkDiscordLink('https://discord.com/channels/123/456/789/000111222333444'), 'invalid_link')
  // Non-numeric id
  assert.equal(checkDiscordLink('https://discord.com/channels/abc/987654321098765'), 'invalid_link')
  // id too short (< 15 digits)
  assert.equal(checkDiscordLink('https://discord.com/channels/12345678901234/987654321098765'), 'invalid_link')
  // Plain text
  assert.equal(checkDiscordLink('not-a-link'), 'invalid_link')
})

test('checkLinkWithProvider: Slack link detected as slack', () => {
  const r = checkLinkWithProvider('https://malme.slack.com/archives/C0B83GHDTFG/p1789877283026359')
  assert.equal(r.check, 'ok')
  assert.equal(r.provider, 'slack')
})

test('checkLinkWithProvider: Discord link detected as discord', () => {
  const r = checkLinkWithProvider('https://discord.com/channels/123456789012345/987654321098765')
  assert.equal(r.check, 'ok')
  assert.equal(r.provider, 'discord')
})

test('checkLinkWithProvider: Discord DM detected', () => {
  const r = checkLinkWithProvider('https://discord.com/channels/@me/987654321098765')
  assert.equal(r.check, 'dm_unsupported')
  assert.equal(r.provider, 'discord')
})

test('checkLinkWithProvider: invalid link', () => {
  const r = checkLinkWithProvider('https://evil.com/not-a-thread')
  assert.equal(r.check, 'invalid_link')
  assert.equal(r.provider, null)
})

test('matchesActivity: all / unread / recent', () => {
  const now = Date.parse('2026-11-16T12:00:00Z')
  const fresh = { newCount: 0, lastReplyAt: '2026-11-16T02:00:00Z', updatedAt: '2026-11-01T00:00:00Z' }
  const stale = { newCount: 2, lastReplyAt: '2026-11-10T00:00:00Z', updatedAt: '2026-11-16T11:00:00Z' }
  const noReply = { newCount: 0, lastReplyAt: null, updatedAt: '2026-11-16T11:00:00Z' }
  assert.equal(matchesActivity(fresh, '', now), true)
  assert.equal(matchesActivity(stale, '', now), true)
  assert.equal(matchesActivity(fresh, 'unread', now), false)
  assert.equal(matchesActivity(stale, 'unread', now), true)
  // The last reply wins over updatedAt; without one, updatedAt counts.
  assert.equal(matchesActivity(fresh, 'recent', now), true)
  assert.equal(matchesActivity(stale, 'recent', now), false)
  assert.equal(matchesActivity(noReply, 'recent', now), true)
  assert.equal(matchesActivity({ newCount: 0, lastReplyAt: 'bad', updatedAt: '' }, 'recent', now), false)
})

test('checkAddLink: Discord links only where accepted', () => {
  const discord = 'https://discord.com/channels/123456789012345678/223456789012345678'
  assert.deepEqual(checkAddLink(discord, true), { check: 'ok', provider: 'discord' })
  assert.deepEqual(checkAddLink(discord, false), { check: 'invalid_link', provider: null })
  assert.deepEqual(checkAddLink('https://discord.com/channels/@me/223456789012345678', false), {
    check: 'invalid_link',
    provider: null,
  })
  const slack = 'https://malme.slack.com/archives/C0B83GHDTFG/p1789877283026359'
  for (const accept of [true, false]) assert.deepEqual(checkAddLink(slack, accept), { check: 'ok', provider: 'slack' })
})

test('missingTokenProvider: only the typed service, Slack-only always warns', () => {
  const none = { noToken: true, noDiscordToken: true }
  assert.equal(missingTokenProvider(null, { acceptDiscord: true, ...none }), null)
  assert.equal(missingTokenProvider('slack', { acceptDiscord: true, ...none }), 'slack')
  assert.equal(missingTokenProvider('discord', { acceptDiscord: true, ...none }), 'discord')
  assert.equal(missingTokenProvider('discord', { acceptDiscord: true, noToken: true, noDiscordToken: false }), null)
  assert.equal(missingTokenProvider(null, { acceptDiscord: false, ...none }), 'slack')
  assert.equal(missingTokenProvider(null, { acceptDiscord: false, noToken: false, noDiscordToken: true }), null)
})

test('reactionText: ASCII names in colons, an emoji as-is', () => {
  assert.equal(reactionText('party_parrot'), ':party_parrot:')
  assert.equal(reactionText('\u{1F389}'), '\u{1F389}')
})

test('checkDiscordLink: an empty path segment is invalid, one trailing slash is fine', () => {
  const id = '123456789012345'
  assert.equal(checkDiscordLink(`https://discord.com/channels/${id}/${id}/`), 'ok')
  assert.equal(checkDiscordLink(`https://discord.com/channels/${id}/${id}/${id}/?x=1#y`), 'ok')
  for (const path of [`/channels//${id}/${id}`, `/channels/${id}//${id}`, `//channels/${id}/${id}`, `/channels/${id}/${id}//`, `/channels//@me/${id}`]) {
    assert.equal(checkDiscordLink(`https://discord.com${path}`), 'invalid_link', path)
  }
})

test('checkDiscordLink: an id with a leading zero is invalid', () => {
  const id = '123456789012345'
  for (const path of [`/012345678901234/${id}`, `/${id}/00000${id}`, `/${id}/${id}/000000000000000`]) {
    assert.equal(checkDiscordLink(`https://discord.com/channels${path}`), 'invalid_link', path)
  }
})
