import { test } from 'node:test'
import { strict as assert } from 'node:assert'
import { classify, nextRenderer } from '../fileKind.ts'

const probe = (sniffed, isText = false) => ({ size: 10, mtimeMs: 0, sniffed, isText, encoding: null, shebang: null })

test('classifies existing extensions without a probe', () => {
  assert.equal(classify('README.MD', null).renderer, 'markdown')
  assert.equal(classify('photo.PNG', null).renderer, 'image')
  assert.equal(classify('file.docx', null).renderer, 'fallback')
  assert.equal(classify('.env.local', null).renderer, 'code')
  assert.equal(classify('Dockerfile', null).lang, 'docker')
})

test('recognizes known magic without treating office documents as archives', () => {
  assert.equal(classify('image.txt', probe('image/png')).renderer, 'image')
  assert.equal(classify('document.docx', probe('application/zip')).renderer, 'fallback')
})

test('detects an interpreter from a shebang', () => {
  assert.equal(classify('script', { ...probe(null, true), shebang: '#!/usr/bin/env python3' }).lang, 'python')
  assert.equal(classify('script.md', { ...probe(null, true), shebang: '#!/bin/bash' }).renderer, 'code')
  assert.equal(classify('file.txt', probe('image/heif')).renderer, 'code')
})


test('fallback chain tries text only when the probe says it is text', () => {
  assert.equal(nextRenderer('image', probe('image/png', true)), 'code')
  assert.equal(nextRenderer('image', probe('image/png')), 'fallback')
  assert.equal(nextRenderer('image', null), 'fallback')
  assert.equal(nextRenderer('code', probe(null, true)), 'fallback')
  assert.equal(nextRenderer('fallback', probe(null, true)), null)
})


test('classifies archive and SQLite formats while preserving packaged formats', () => {
  for (const path of ['a.zip', 'a.tar', 'a.tar.gz', 'a.tgz', 'a.gz']) assert.equal(classify(path, null).renderer, 'archive')
  for (const mime of ['application/zip', 'application/x-tar', 'application/gzip']) assert.equal(classify('unknown', probe(mime)).renderer, 'archive')
  for (const path of ['a.db', 'a.sqlite', 'a.sqlite3']) assert.equal(classify(path, null).renderer, 'sqlite')
  assert.equal(classify('unknown', probe('application/vnd.sqlite3')).renderer, 'sqlite')
  for (const ext of ['docx', 'xlsx', 'pptx', 'jar', 'apk']) assert.equal(classify(`a.${ext}`, probe('application/zip')).renderer, 'fallback')
  for (const ext of ['rar', '7z']) assert.equal(classify(`a.${ext}`, null).renderer, 'fallback')
  assert.equal(classify('a.zip', null).defaultMode, 'preview')
})
