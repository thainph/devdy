import { test } from 'node:test'
import assert from 'node:assert/strict'
import { parseUnifiedDiff } from '../unifiedDiff.ts'
test('parses format patch files, hunks and metadata', () => {
  const patch = 'From abc Mon Sep 17 00:00:00 2001\nSubject: test\n\ndiff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,2 +1,2 @@ section\n same\n-old\n+new\n\\ No newline at end of file\ndiff --git a/old b/new\nsimilarity index 100%\nrename from old\nrename to new\ndiff --git a/b b/b\nnew file mode 100644\nBinary files /dev/null and b/b differ\n'
  const { files } = parseUnifiedDiff(patch); assert.equal(files.length, 3); assert.equal(files[0].additions, 1); assert.equal(files[0].deletions, 1); assert.equal(files[0].hunks[0].lines[2].newNo, 2); assert.equal(files[0].hunks[0].lines[3].kind, 'meta'); assert.equal(files[1].status, 'renamed'); assert.equal(files[2].binary, true)
})
test('parses plain multiple files and zero line counts', () => { const { files } = parseUnifiedDiff('--- /dev/null\n+++ b/a\n@@ -0,0 +1 @@\n+x\n--- a/b\n+++ /dev/null\n@@ -1 +0,0 @@\n-y\n'); assert.equal(files.length, 2); assert.equal(files[0].status, 'added'); assert.equal(files[1].status, 'deleted') })
