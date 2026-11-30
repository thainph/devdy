import {
  mkdirSync,
  writeFileSync,
  copyFileSync,
  existsSync,
  openSync,
  writeSync,
  closeSync,
} from 'node:fs'
import { resolve, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import { deflateRawSync } from 'node:zlib'
import { DatabaseSync } from 'node:sqlite'

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const args = process.argv.slice(2)
const out = resolve(
  root,
  args.find((arg) => !arg.startsWith('--')) ?? '.workspace/_scratch/viewer-fixtures',
)
mkdirSync(out, { recursive: true })
const put = (name, data) => writeFileSync(resolve(out, name), data)
function crc32(data) {
  let crc = 0xffffffff
  for (const byte of data) {
    crc ^= byte
    for (let j = 0; j < 8; j++) crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1))
  }
  return (crc ^ 0xffffffff) >>> 0
}
function zip(entries) {
  const local = []
  const central = []
  let offset = 0
  for (const [name, content] of Object.entries(entries)) {
    const filename = Buffer.from(name)
    const data = Buffer.from(content)
    const compressed = deflateRawSync(data)
    const crc = crc32(data)
    const h = Buffer.alloc(30)
    h.writeUInt32LE(0x04034b50)
    h.writeUInt16LE(20, 4)
    h.writeUInt16LE(8, 8)
    h.writeUInt32LE(crc, 14)
    h.writeUInt32LE(compressed.length, 18)
    h.writeUInt32LE(data.length, 22)
    h.writeUInt16LE(filename.length, 26)
    const c = Buffer.alloc(46)
    c.writeUInt32LE(0x02014b50)
    c.writeUInt16LE(20, 4)
    c.writeUInt16LE(20, 6)
    c.writeUInt16LE(8, 10)
    c.writeUInt32LE(crc, 16)
    c.writeUInt32LE(compressed.length, 20)
    c.writeUInt32LE(data.length, 24)
    c.writeUInt16LE(filename.length, 28)
    c.writeUInt32LE(offset, 42)
    local.push(h, filename, compressed)
    central.push(c, filename)
    offset += h.length + filename.length + compressed.length
  }
  const size = central.reduce((n, b) => n + b.length, 0)
  const end = Buffer.alloc(22)
  end.writeUInt32LE(0x06054b50)
  end.writeUInt16LE(central.length / 2, 8)
  end.writeUInt16LE(central.length / 2, 10)
  end.writeUInt32LE(size, 12)
  end.writeUInt32LE(offset, 16)
  return Buffer.concat([...local, ...central, end])
}
put(
  'shift-jis.csv',
  Buffer.concat([
    Buffer.from('name\n'),
    Buffer.from([0x82, 0xb1, 0x82, 0xf1, 0x82, 0xc9, 0x82, 0xbf, 0x82, 0xcd, 0x0a]),
  ]),
)
put(
  'utf16le.txt',
  Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from('Hello Việt Nam\n', 'utf16le')]),
)
put('utf8.html', '<html><body>Xin chào</body></html>')
put(
  'shift-jis.html',
  Buffer.concat([
    Buffer.from('<html><body>'),
    Buffer.from([0x82, 0xb1, 0x82, 0xf1, 0x82, 0xc9, 0x82, 0xbf, 0x82, 0xcd]),
    Buffer.from('</body></html>'),
  ]),
)
put('events.jsonl', '{"type":"user","message":"hello"}\ninvalid json\n{"type":"result"}\n')
put('multi.yaml', 'name: first\n---\nname: second\n')
put(
  'notebook.ipynb',
  JSON.stringify({
    nbformat: 4,
    nbformat_minor: 5,
    metadata: {},
    cells: [
      {
        cell_type: 'code',
        execution_count: 1,
        metadata: {},
        source: ['print(1)'],
        outputs: [
          {
            output_type: 'display_data',
            metadata: {},
            data: {
              'image/png':
                'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/aXcAAAAASUVORK5CYII=',
            },
          },
          {
            output_type: 'error',
            ename: 'Error',
            evalue: 'example',
            traceback: ['Error: example'],
          },
        ],
      },
    ],
  }),
)
put(
  'change.patch',
  'diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new\n',
)
put('unsafe.zip', zip({ '../evil': 'unsafe', 'safe.txt': 'safe' }))
put('script', '#!/bin/sh\necho hello\n')
put(
  'image.txt',
  Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/aXcAAAAASUVORK5CYII=',
    'base64',
  ),
)
put('unknown.bin', Buffer.from([0, 255, 1, 127, 42, 0]))
const db = new DatabaseSync(resolve(out, 'sample.sqlite'))
db.exec(
  "CREATE TABLE IF NOT EXISTS items (id INTEGER PRIMARY KEY, name TEXT); DELETE FROM items; INSERT INTO items (name) VALUES ('example')",
)
db.close()
const fd = openSync(resolve(out, 'ansi.log'), 'w')
const block = Buffer.from('\x1b[32mINFO\x1b[0m viewer fixture line\n'.repeat(1024))
const target = (args.includes('--big') ? 200 : 5) * 1024 * 1024
for (let written = 0; written < target; ) {
  const part = block.subarray(0, Math.min(block.length, target - written))
  written += writeSync(fd, part)
}
closeSync(fd)
const font = [
  '/System/Library/Fonts/Supplemental/Arial.ttf',
  '/System/Library/Fonts/Helvetica.ttc',
].find(existsSync)
if (font) copyFileSync(font, resolve(out, font.endsWith('.ttf') ? 'font.ttf' : 'font.ttc'))
else console.log('Skipped font: no system font found')
const relationships = (type, target) =>
  `<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/${type}" Target="${target}"/></Relationships>`
const types = (part, type) =>
  `<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/${part}" ContentType="${type}"/></Types>`
put(
  'sample.docx',
  zip({
    '[Content_Types].xml': types(
      'word/document.xml',
      'application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml',
    ),
    '_rels/.rels': relationships('officeDocument', 'word/document.xml'),
    'word/document.xml':
      '<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Viewer fixture</w:t></w:r></w:p><w:sectPr/></w:body></w:document>',
  }),
)
put(
  'sample.xlsx',
  zip({
    '[Content_Types].xml': types(
      'xl/workbook.xml',
      'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml',
    ).replace(
      '</Types>',
      '<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>',
    ),
    '_rels/.rels': relationships('officeDocument', 'xl/workbook.xml'),
    'xl/workbook.xml':
      '<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>',
    'xl/_rels/workbook.xml.rels': relationships('worksheet', 'worksheets/sheet1.xml'),
    'xl/worksheets/sheet1.xml':
      '<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Viewer fixture</t></is></c></row></sheetData></worksheet>',
  }),
)
for (const format of ['heic', 'mkv', 'pptx', 'key'])
  console.log(`Skipped ${format}: no zero-dependency fixture available`)
console.log(`Fixtures written to ${out}`)
