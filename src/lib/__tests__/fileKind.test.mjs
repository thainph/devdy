import { test } from 'node:test'
import { strict as assert } from 'node:assert'
import { classify, nextRenderer } from '../fileKind.ts'

const probe = (sniffed, isText = false) => ({
  size: 10, mtimeMs: 0, sniffed, isText, encoding: null, shebang: null,
})

test('classifies existing text and media extensions without a probe', () => {
  assert.equal(classify('README.MD', null, true).renderer, 'markdown')
  assert.equal(classify('photo.PNG', null, true).renderer, 'image')
  assert.equal(classify('.env.local', null, true).renderer, 'code')
  assert.equal(classify('Dockerfile', null, true).lang, 'docker')
  for (const ext of ['heic', 'heif', 'tif', 'tiff']) {
    assert.equal(classify(`photo.${ext.toUpperCase()}`, null, true).renderer, 'image')
  }
})

test('routes Quick Look formats by platform before recognizing ZIP magic', () => {
  for (const ext of ['doc', 'docx', 'xls', 'xlsx', 'ppt', 'pptx', 'odt', 'ods', 'odp',
    'rtf', 'pages', 'numbers', 'key', 'psd', 'ai', 'sketch', 'eps', 'raw', 'cr2', 'nef', 'arw', 'usdz']) {
    assert.equal(classify(`file.${ext}`, probe('application/zip'), true).renderer, 'quicklook')
    assert.equal(classify(`file.${ext}`, probe('application/zip'), false).renderer, 'hex')
  }
  assert.equal(classify('archive.zip', probe('application/zip'), true).renderer, 'archive')
  assert.equal(classify('font.woff', probe(null), true).renderer, 'font')
})

test('recognizes magic and routes unknown binary files', () => {
  assert.equal(classify('image.txt', probe('image/png'), true).renderer, 'image')
  assert.equal(classify('file.txt', probe('image/heif'), true).renderer, 'image')
  assert.equal(classify('unknown', probe(null), true).renderer, 'quicklook')
  assert.equal(classify('unknown', probe(null), false).renderer, 'hex')
  assert.equal(classify('program.exe', probe(null), true).renderer, 'quicklook')
  assert.equal(classify('program.exe', probe(null), false).renderer, 'hex')
  assert.equal(classify('program.exe', null, false).renderer, 'fallback')
  assert.equal(classify('wrong.md', probe(null), true).renderer, 'quicklook')
  assert.equal(classify('unknown', null, true).renderer, 'code')
})

test('detects an interpreter from a shebang', () => {
  assert.equal(classify('script', { ...probe(null, true), shebang: '#!/usr/bin/env python3' }, true).lang, 'python')
  assert.equal(classify('script.md', { ...probe(null, true), shebang: '#!/bin/bash' }, true).renderer, 'code')

})

test('fallback chain proceeds from specialised to Quick Look, text, then hex', () => {
  const text = probe(null, true)
  const binary = probe(null)
  assert.equal(nextRenderer('image', text, true), 'quicklook')
  assert.equal(nextRenderer('image', binary, true), 'quicklook')
  assert.equal(nextRenderer('quicklook', text, true), 'code')
  assert.equal(nextRenderer('quicklook', binary, true), 'hex')
  assert.equal(nextRenderer('image', text, false), 'code')
  assert.equal(nextRenderer('image', binary, false), 'hex')
  assert.equal(nextRenderer('image', null, false), 'hex')
  assert.equal(nextRenderer('code', text, true), 'hex')
  assert.equal(nextRenderer('hex', text, true), null)
  assert.equal(nextRenderer('fallback', text, true), null)
})

test('classifies notebooks and fonts', () => {
  assert.deepEqual(classify('lesson.IPYNB', null), { renderer: 'notebook', lang: 'json', defaultMode: 'preview', editable: false })
  for (const ext of ['ttf', 'otf', 'woff', 'woff2']) {
    assert.equal(classify(`sample.${ext}`, probe(null)).renderer, 'font')
    assert.equal(classify(`sample.${ext}`, null).defaultMode, 'preview')
  }
})

test('classifies structured, diff, SVG and Mermaid files as editable previews', () => {
  for (const ext of ['json', 'jsonl', 'ndjson', 'yaml', 'yml', 'toml']) {
    assert.deepEqual([classify(`file.${ext}`, null).renderer, classify(`file.${ext}`, null).defaultMode], ['structured', 'preview'])
  }
  for (const [ext, renderer] of [['diff', 'diff'], ['patch', 'diff'], ['svg', 'svg'], ['mmd', 'mermaid'], ['mermaid', 'mermaid']]) {
    const result = classify(`file.${ext}`, null)
    assert.equal(result.renderer, renderer)
    assert.equal(result.defaultMode, 'preview')
    assert.equal(result.editable, true)
  }
})

test('routes large text and binary files to paged renderers', () => {
  const large = { ...probe(null, true), size: 2 * 1024 * 1024 + 1 }
  assert.equal(classify('app.log', large).renderer, 'largeText')
  assert.equal(classify('readme.md', large).renderer, 'largeText')
  assert.equal(classify('page.html', large).defaultMode, 'code')
  assert.equal(classify('data.csv', large).renderer, 'csv')
  assert.equal(classify('data.csv', large).editable, false)
  assert.equal(classify('unknown', probe(null), false).renderer, 'hex')
})


test('classifies archive and SQLite formats while preserving packaged formats', () => {
  for (const path of ['a.zip', 'a.tar', 'a.tar.gz', 'a.tgz', 'a.gz']) assert.equal(classify(path, null).renderer, 'archive')
  for (const mime of ['application/zip', 'application/x-tar', 'application/gzip']) assert.equal(classify('unknown', probe(mime)).renderer, 'archive')
  for (const path of ['a.db', 'a.sqlite', 'a.sqlite3']) assert.equal(classify(path, null).renderer, 'sqlite')
  assert.equal(classify('unknown', probe('application/vnd.sqlite3')).renderer, 'sqlite')
  for (const ext of ['docx', 'xlsx', 'pptx', 'jar', 'apk']) {
    assert.equal(classify(`a.${ext}`, probe('application/zip'), true).renderer, 'quicklook')
    assert.equal(classify(`a.${ext}`, probe('application/zip'), false).renderer, 'hex')
  }
  for (const ext of ['rar', '7z']) assert.equal(classify(`a.${ext}`, null).renderer, 'fallback')
  assert.equal(classify('a.zip', null).defaultMode, 'preview')
})
