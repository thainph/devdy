// Defaults of optional Boolean props on shared components that the desktop app
// relies on. Vue casts a missing Boolean prop to `false`, so a "show unless the
// web turns it off" flag needs an explicit `true` default — without one the
// desktop's Background processes lost its force-kill button.
// Run: node --test src/lib/__tests__/sharedComponentProps.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { compileScript, parse } from 'vue/compiler-sfc'

const ROOT = new URL('../../../', import.meta.url).pathname

/** The compiled runtime props of an SFC, as source text. */
function runtimeProps(file) {
  const { descriptor } = parse(readFileSync(ROOT + file, 'utf8'), { filename: file })
  return compileScript(descriptor, { id: 'test' }).content
}

for (const [file, props] of [
  ['src/components/processes/ProcessEntryRow.vue', ['canForce', 'canKillPid']],
  ['src/components/slack/SlackThreadHeader.vue', ['canRetranslate', 'canRename', 'canDelete', 'showSessions']],
  ['src/components/slack/SlackThreadPane.vue', ['canRetranslate', 'canRename', 'canDelete', 'showSessions']],
]) {
  test(`${file}: desktop-on flags default to true`, () => {
    const code = runtimeProps(file)
    for (const name of props) {
      assert.match(code, new RegExp(`${name}: \\{ type: Boolean, required: false, default: true \\}`), name)
    }
  })
}

// Off unless passed: absent must mean the behaviour before Discord / Slack accounts.
for (const [file, props] of [
  ['src/components/slack/SlackAddDialogView.vue', ['acceptDiscord', 'canOpenDiscordSettings', 'canOpenSlackSettings']],
  ['src/components/slack/SlackSidebar.vue', ['acceptDiscord', 'hasMultipleSources']],
  ['src/components/slack/SlackThreadPane.vue', ['canOpenDiscordSettings', 'canOpenSlackSettings', 'canTranslate']],
  ['src/components/slack/SlackThreadBanner.vue', ['canOpenDiscordSettings', 'canOpenSlackSettings']],
  ['src/components/slack/SlackThreadHeader.vue', ['canTranslate']],
]) {
  test(`${file}: opt-in flags default to false`, () => {
    const code = runtimeProps(file)
    for (const name of props) {
      assert.match(code, new RegExp(`${name}: \\{ type: Boolean, required: false, default: false \\}`), name)
    }
  })
}

test('ProcessEntryRow shows force-kill from the prop itself (not `!== false`)', () => {
  const src = readFileSync(ROOT + 'src/components/processes/ProcessEntryRow.vue', 'utf8')
  assert.match(src, /v-if="canForce"/)
})
