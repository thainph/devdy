// Pure helpers for settings-driven run model resolution.
// No Tauri, no Pinia, no Vue — only logic, so both the desktop and tests can import this.

export interface RunSettingsContext {
  claude_model?: string | null
  codex_model?: string | null
  default_engine?: string | null
}

/** Returns the settings-default model for a given engine. Empty string when not configured. */
export function settingsModelForEngine(
  engine: string | null | undefined,
  settings: RunSettingsContext | null | undefined,
): string {
  if (!settings) return ''
  const eng = engine || 'claude'
  return (eng === 'codex' ? settings.codex_model : settings.claude_model) || ''
}

/** Effective model for a run: pinned model wins over settings default. */
export function effectiveRunModel(
  modelPin: string | null | undefined,
  settingsModel: string,
): string {
  return modelPin || settingsModel
}

/** Filter a flat model option list to only include options for the given engine.
 *  The empty-value "default" entry (value === '') is always kept. */
export function modelsForEngine(
  engine: string | null | undefined,
  options: Array<{ value: string; engine?: string }>,
): Array<{ value: string; engine?: string }> {
  const eng = engine || 'claude'
  return options.filter((o) => o.value === '' || o.engine === eng)
}
