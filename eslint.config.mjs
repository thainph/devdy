import pluginVue from 'eslint-plugin-vue'
import pluginVueA11y from 'eslint-plugin-vuejs-accessibility'
import {
  defineConfigWithVueTs,
  vueTsConfigs,
} from '@vue/eslint-config-typescript'
import skipFormatting from '@vue/eslint-config-prettier/skip-formatting'

export default defineConfigWithVueTs(
  // Never lint build output / generated artifacts (Cargo target, Vite dist).
  { ignores: ['dist/**', 'src-tauri/target/**'] },
  pluginVue.configs['flat/essential'],
  vueTsConfigs.recommended,
  // Accessibility (WCAG 2.2 AA baseline). Rules the codebase already passes are
  // errors so they stay clean; the noisy ones with a backlog are warnings —
  // fix them as screens are touched, they don't fail `pnpm lint`.
  {
    files: ['**/*.vue'],
    plugins: { 'vuejs-accessibility': pluginVueA11y },
    rules: {
      'vuejs-accessibility/alt-text': 'error',
      'vuejs-accessibility/anchor-has-content': 'error',
      'vuejs-accessibility/aria-props': 'error',
      'vuejs-accessibility/aria-role': 'error',
      'vuejs-accessibility/aria-unsupported-elements': 'error',
      'vuejs-accessibility/heading-has-content': 'error',
      'vuejs-accessibility/iframe-has-title': 'error',
      'vuejs-accessibility/no-access-key': 'error',
      'vuejs-accessibility/no-aria-hidden-on-focusable': 'error',
      'vuejs-accessibility/no-distracting-elements': 'error',
      // role="list" on a styled <ul>: Safari/VoiceOver drops list semantics with list-style: none.
      'vuejs-accessibility/no-redundant-roles': ['error', { ul: ['list'], ol: ['list'] }],
      'vuejs-accessibility/no-role-presentation-on-focusable': 'error',
      'vuejs-accessibility/role-has-required-aria-props': 'error',
      'vuejs-accessibility/tabindex-no-positive': 'error',
      // A <label> needs a control: nested OR linked by for/id (either is fine).
      'vuejs-accessibility/label-has-for': ['warn', { required: { some: ['nesting', 'id'] } }],
      'vuejs-accessibility/form-control-has-label': 'warn',
      'vuejs-accessibility/click-events-have-key-events': 'warn',
      'vuejs-accessibility/no-static-element-interactions': 'warn',
      'vuejs-accessibility/interactive-supports-focus': 'warn',
      'vuejs-accessibility/media-has-caption': 'warn',
      // Hover-only tooltips / previews with a keyboard path elsewhere.
      'vuejs-accessibility/mouse-events-have-key-events': 'off',
      // Focus-on-open is deliberate (composer, search boxes, dialogs' first field).
      'vuejs-accessibility/no-autofocus': 'off',
      'vuejs-accessibility/no-onchange': 'off',
    },
  },
  // Design-system primitives are single-word by convention (Button, Modal, …).
  {
    files: ['src/components/ui/**/*.vue'],
    rules: { 'vue/multi-word-component-names': 'off' },
  },
  // Stubs for parallel implementers use _-prefixed args as placeholders.
  {
    files: ['src/lib/appearanceSchedule.ts', 'src/lib/tahoePalette.ts'],
    rules: { '@typescript-eslint/no-unused-vars': ['error', { argsIgnorePattern: '^_' }] },
  },
  skipFormatting,
)
