import { test } from 'node:test'
import assert from 'node:assert/strict'
import { parseUnifiedDiff } from '../unifiedDiff.ts'

test('parses multiple git files and numbered hunk lines', () => {
  const patch = 'diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -3,2 +7,2 @@ section\n same\n-old\n+new\ndiff --git a/b b/b\n--- a/b\n+++ b/b\n@@ -1 +1 @@\n-a\n+b\n'
  const { files } = parseUnifiedDiff(patch)
  assert.equal(files.length, 2)
  assert.equal(files[0].additions, 1)
  assert.equal(files[0].deletions, 1)
  assert.deepEqual(files[0].hunks[0].lines, [
    { kind: 'ctx', text: 'same', oldNo: 3, newNo: 7 },
    { kind: 'del', text: 'old', oldNo: 4 },
    { kind: 'add', text: 'new', newNo: 8 },
  ])
  assert.equal(files[0].hunks[0].header, '@@ -3,2 +7,2 @@ section')
})

test('parses plain multiple files, additions and deletions', () => {
  const { files } = parseUnifiedDiff('--- /dev/null\n+++ b/a\n@@ -0,0 +1 @@\n+x\n--- a/b\n+++ /dev/null\n@@ -1 +0,0 @@\n-y\n')
  assert.equal(files.length, 2)
  assert.equal(files[0].status, 'added')
  assert.equal(files[1].status, 'deleted')
})

test('recognizes renamed and binary files', () => {
  const { files } = parseUnifiedDiff('diff --git a/old b/new\nsimilarity index 100%\nrename from old\nrename to new\ndiff --git a/b b/b\nnew file mode 100644\nBinary files /dev/null and b/b differ\n')
  assert.equal(files[0].status, 'renamed')
  assert.equal(files[0].newPath, 'new')
  assert.equal(files[1].status, 'added')
  assert.equal(files[1].binary, true)
})

test('retains no-newline metadata and defaults omitted hunk counts to one', () => {
  const { files } = parseUnifiedDiff('--- a/a\n+++ b/a\n@@ -2 +3 @@\n-a\n+b\n\\ No newline at end of file\n')
  const hunk = files[0].hunks[0]
  assert.equal(hunk.oldLines, 1)
  assert.equal(hunk.newLines, 1)
  assert.equal(hunk.lines[2].kind, 'meta')
})

test('ignores format-patch mail headers and trailers', () => {
  const { files } = parseUnifiedDiff('From abc Mon Sep 17 00:00:00 2001\nSubject: [PATCH] example\n\n---\n a | 2 +-\n\ndiff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-a\n+b\n-- \n2.0\n')
  assert.equal(files.length, 1)
  assert.equal(files[0].deletions, 1)
})

test('parses quoted git paths containing spaces', () => {
  const { files } = parseUnifiedDiff('diff --git "a/a b.txt" "b/a b.txt"\n--- "a/a b.txt"\n+++ "b/a b.txt"\n@@ -1 +1 @@\n-a\n+b\n')
  assert.equal(files.length, 1)
  assert.equal(files[0].oldPath, 'a b.txt')
  assert.equal(files[0].newPath, 'a b.txt')
})
