export type JsonType = 'object' | 'array' | 'string' | 'number' | 'boolean' | 'null'
export interface JsonNode {
  path: string
  key: string
  type: JsonType
  childCount: number
  preview: string
  value: unknown
}
function node(value: unknown, key: string, path: string): JsonNode {
  const type: JsonType =
    value === null ? 'null' : Array.isArray(value) ? 'array' : (typeof value as JsonType)
  const childCount =
    type === 'array'
      ? (value as unknown[]).length
      : type === 'object'
        ? Object.keys(value as object).length
        : 0
  const preview =
    type === 'array'
      ? `Array(${childCount})`
      : type === 'object'
        ? `Object(${childCount})`
        : String(JSON.stringify(value))
  return { value, key, path, type, childCount, preview }
}
/** Create a root node without materializing its children. */
export function buildJsonTree(value: unknown): JsonNode {
  return node(value, '$', '$')
}
function children(parent: JsonNode): JsonNode[] {
  if (!parent.childCount) return []
  return Object.keys(parent.value as object).map((key) => {
    const path =
      parent.type === 'array'
        ? `${parent.path}[${key}]`
        : /^[A-Za-z_$][\w$]*$/.test(key)
          ? `${parent.path}.${key}`
          : `${parent.path}[${JSON.stringify(key)}]`
    return node((parent.value as Record<string, unknown>)[key], key, path)
  })
}
/** Return visible nodes in document order for the expanded paths. */
export function flattenVisible(root: JsonNode, expandedSet: ReadonlySet<string>): JsonNode[] {
  const out: JsonNode[] = []
  const stack = [root]
  while (stack.length) {
    const current = stack.pop()!
    out.push(current)
    if (expandedSet.has(current.path)) {
      const items = children(current)
      for (let i = items.length - 1; i >= 0; i--) stack.push(items[i])
    }
  }
  return out
}
/** Return expandable paths above the requested depth. */
export function expandToLevel(root: JsonNode, level: number): Set<string> {
  const expanded = new Set<string>()
  const stack: [JsonNode, number][] = [[root, 0]]
  while (stack.length) {
    const [current, depth] = stack.pop()!
    if (depth < level && current.childCount) {
      expanded.add(current.path)
      for (const child of children(current)) stack.push([child, depth + 1])
    }
  }
  return expanded
}
/** Find paths whose keys or scalar values contain the query. */
export function search(root: JsonNode, query: string): string[] {
  if (!query) return []
  const q = query.toLowerCase()
  const out: string[] = []
  const stack = [root]
  while (stack.length) {
    const current = stack.pop()!
    if (
      current.key.toLowerCase().includes(q) ||
      (current.type !== 'object' &&
        current.type !== 'array' &&
        current.preview.toLowerCase().includes(q))
    )
      out.push(current.path)
    const items = children(current)
    for (let i = items.length - 1; i >= 0; i--) stack.push(items[i])
  }
  return out
}
/** Parse each JSONL line independently, preserving errors and line numbers. */
export function parseJsonl(text: string): { line: number; value?: unknown; error?: string }[] {
  const lines = text.split(/\r?\n/)
  if (lines[lines.length - 1] === '') lines.pop()
  return lines.map((s, i) => {
    try {
      return { line: i + 1, value: JSON.parse(s) }
    } catch (error) {
      return {
        line: i + 1,
        error: error instanceof Error ? error.message : String(error),
      }
    }
  })
}
/** Recognize supported Claude stream event types. */
export function claudeEventType(value: unknown): 'assistant' | 'user' | 'system' | 'result' | null {
  if (!value || typeof value !== 'object' || !('type' in value)) return null
  const type = value.type
  return type === 'assistant' || type === 'user' || type === 'system' || type === 'result'
    ? type
    : null
}
