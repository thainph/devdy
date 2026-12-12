import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { buildFileTree, allDirPaths } from '../webFileTree.ts'

describe('buildFileTree', () => {
  it('returns empty array for empty input', () => {
    assert.deepEqual(buildFileTree([]), [])
  })

  it('flat files at root', () => {
    const result = buildFileTree(['README.md', 'package.json'])
    // localeCompare folds case: 'p' < 'r', so package.json comes before README.md
    assert.deepEqual(result, [
      { name: 'package.json', path: 'package.json', is_dir: false },
      { name: 'README.md', path: 'README.md', is_dir: false },
    ])
  })

  it('sorts directories before files', () => {
    const result = buildFileTree(['README.md', 'src/index.ts'])
    assert.equal(result[0].name, 'src')
    assert.equal(result[0].is_dir, true)
    assert.equal(result[1].name, 'README.md')
    assert.equal(result[1].is_dir, false)
  })

  it('sorts alphabetically within dirs and files', () => {
    const result = buildFileTree(['z.ts', 'a.ts', 'b/c.ts', 'a/d.ts'])
    assert.equal(result[0].name, 'a')
    assert.equal(result[1].name, 'b')
    assert.equal(result[2].name, 'a.ts')
    assert.equal(result[3].name, 'z.ts')
  })

  it('builds nested directories correctly', () => {
    const result = buildFileTree(['src/components/FileTree.vue', 'src/lib/fileTree.ts', 'README.md'])
    assert.equal(result.length, 2)
    const src = result[0]
    assert.equal(src.name, 'src')
    assert.equal(src.is_dir, true)
    assert.equal(src.children?.length, 2)
    const components = src.children?.[0]
    assert.equal(components?.name, 'components')
    assert.equal(components?.is_dir, true)
    assert.equal(components?.children?.length, 1)
    assert.equal(components?.children?.[0].name, 'FileTree.vue')
  })

  it('deduplicates directories shared by multiple files', () => {
    const result = buildFileTree(['src/a.ts', 'src/b.ts'])
    assert.equal(result.length, 1)
    assert.equal(result[0].name, 'src')
    assert.equal(result[0].children?.length, 2)
  })

  it('handles paths with the same prefix but different directories', () => {
    const result = buildFileTree(['lib/a.ts', 'lib2/b.ts'])
    assert.equal(result.length, 2)
    assert.equal(result[0].name, 'lib')
    assert.equal(result[1].name, 'lib2')
  })
})

describe('allDirPaths', () => {
  it('collects all directory paths recursively', () => {
    const tree = buildFileTree(['src/components/A.vue', 'src/lib/b.ts'])
    const dirs = allDirPaths(tree)
    assert.ok(dirs.has('src'))
    assert.ok(dirs.has('src/components'))
    assert.ok(dirs.has('src/lib'))
    assert.equal(dirs.size, 3)
  })

  it('returns empty set for a flat list of files', () => {
    const tree = buildFileTree(['a.ts', 'b.ts'])
    assert.equal(allDirPaths(tree).size, 0)
  })
})
