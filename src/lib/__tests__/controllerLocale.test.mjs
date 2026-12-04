// Unit tests for lib/controllerLocale.ts (Controller UI language).
// Run: node --test src/lib/__tests__/controllerLocale.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  browserLocale,
  parseLanguageChoice,
  parseLocale,
  resolveControllerLocale,
} from '../controllerLocale.ts'

test('parseLanguageChoice defaults to following the Host', () => {
  assert.equal(parseLanguageChoice('vi'), 'vi')
  assert.equal(parseLanguageChoice('en'), 'en')
  assert.equal(parseLanguageChoice('host'), 'host')
  assert.equal(parseLanguageChoice(null), 'host')
  assert.equal(parseLanguageChoice('fr'), 'host')
})

test('parseLocale keeps only languages the Controller has', () => {
  assert.equal(parseLocale('vi'), 'vi')
  assert.equal(parseLocale('en'), 'en')
  assert.equal(parseLocale(undefined), null)
  assert.equal(parseLocale('ja'), null)
})

test('browserLocale picks the first supported preferred language', () => {
  assert.equal(browserLocale(['vi-VN', 'en-US']), 'vi')
  assert.equal(browserLocale(['fr-FR', 'en-GB', 'vi']), 'en')
  assert.equal(browserLocale(['ja', 'vi_VN']), 'vi')
  assert.equal(browserLocale(['ja']), 'en')
  assert.equal(browserLocale([]), 'en')
  assert.equal(browserLocale(undefined), 'en')
})

test('a fixed choice wins over the Host and the browser', () => {
  assert.equal(resolveControllerLocale('en', 'vi', ['vi']), 'en')
  assert.equal(resolveControllerLocale('vi', 'en', ['en']), 'vi')
})

test('following the Host uses its locale, else the browser language (older Host)', () => {
  assert.equal(resolveControllerLocale('host', 'vi', ['en-US']), 'vi')
  assert.equal(resolveControllerLocale('host', 'en', ['vi-VN']), 'en')
  assert.equal(resolveControllerLocale('host', null, ['vi-VN']), 'vi')
  assert.equal(resolveControllerLocale('host', null, ['en-US']), 'en')
})
