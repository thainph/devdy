const wrapper = new URL('./stdio-connector-sdk.mjs', import.meta.url).href
export async function resolve(specifier, context, nextResolve) {
  if (specifier === '@anthropic-ai/claude-agent-sdk' && context.parentURL !== wrapper) {
    return { url: wrapper, shortCircuit: true }
  }
  return nextResolve(specifier, context)
}
