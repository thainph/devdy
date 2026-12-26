import pluginVue from 'eslint-plugin-vue'
import pluginVueA11y from 'eslint-plugin-vuejs-accessibility'
import {
  defineConfigWithVueTs,
  vueTsConfigs,
} from '@vue/eslint-config-typescript'
import skipFormatting from '@vue/eslint-config-prettier/skip-formatting'

const SHARED_DIRS = 'shell,run,dashboard,inbox,prInbox,githubMentions,slack,items,listDetail,radar,processes,sidePanels,projects'
const SHARED_FILES = [
  `src/components/{${SHARED_DIRS}}/**`,
  'src/components/{StreamLog,PermissionPrompt,PermissionStackView,WorkspaceTab}.vue',
  'src/lib/ports/*.ts',
  'src/controller/**',
]
const SHARED_IMPORT_BANS = [
  {
    group: ['@tauri-apps/*', '@/lib/tauri', '**/lib/tauri'],
    message: 'Shared code runs in the browser too: take it as a prop / emit or through usePlatform().',
    allowTypeImports: true,
  },
  {
    group: ['vue-router', '@/router', '@/router/*', '@/lib/*Window', '@/lib/*Window.ts'],
    message: 'Shared code does not navigate itself: emit, or use usePlatform().openSession().',
    allowTypeImports: true,
  },
  {
    group: ['@/stores/*', '!@/stores/workspaceTabs', '!@/stores/uiLayout', '!@/stores/chatDrafts'],
    message: 'Shared code does not read desktop stores: take the data through props or a port (src/lib/ports).',
    allowTypeImports: true,
  },
  {
    // Composables reach stores / Tauri more often than not; the listed ones are
    // checked Tauri- and desktop-store-free. Add one here only after the same check.
    group: [
      '@/composables/*',
      '!@/composables/useConfirm',
      '!@/composables/useDragSort',
      '!@/composables/useFindShortcut',
      '!@/composables/useFollowAfterSend',
      '!@/composables/useInboxKeyboard',
      '!@/composables/useListPane',
      '!@/composables/useOnScreen',
      '!@/composables/usePrompt',
      '!@/composables/useQuickCapture',
      '!@/composables/useScrollMemory',
      '!@/composables/useSessionText',
      '!@/composables/useToast',
      '!@/composables/useTurnNavigator',
    ],
    message: 'This composable is not Tauri-free: take what it gives through props, a port or usePlatform().',
    allowTypeImports: true,
  },
]
// Pre-existing imports in the shared dirs (warned, not errors) — each owning
// track removes its files from this list as it refactors them.
const LEGACY_SHARED_FILES = [
  // T3 Dashboard
  'src/components/dashboard/HistoryList.vue',
  'src/components/dashboard/SessionMenu.vue',
  // T4 Inbox
  'src/components/githubMentions/MentionCard.vue',
  'src/components/githubMentions/MentionDisplayPanel.vue',
  'src/components/prInbox/PrInboxBotAccountsModal.vue',
  'src/components/prInbox/PrInboxCard.vue',
  'src/components/prInbox/PrInboxDisplayPanel.vue',
  'src/components/prInbox/PrInboxPromptModal.vue',
  // T5 List/detail
  'src/components/items/ItemBody.vue',
  'src/components/items/ItemCreatePane.vue',
  'src/components/slack/SlackAddDialog.vue',
  'src/components/slack/SlackAvatar.vue',
  'src/components/slack/SlackImageLightbox.vue',
  'src/components/slack/SlackMessage.vue',
  'src/components/slack/SlackMessageFiles.vue',
  'src/components/slack/SlackReplyComposer.vue',
  'src/components/slack/SlackStatusIcon.vue',
  'src/components/slack/SlackThreadBanner.vue',
  'src/components/slack/SlackThreadHeader.vue',
  'src/components/slack/SlackThreadPane.vue',
  // T6 Monitor
  'src/components/processes/BackgroundProcessesDock.vue',
  'src/components/processes/OrphanProcessesPrompt.vue',
  'src/components/processes/QuitProcessesDialog.vue',
  'src/components/radar/DoneStatusesModal.vue',
  'src/components/radar/RadarMilestoneView.vue',
  'src/components/radar/RadarSettingsModal.vue',
]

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
  // The Controller's root component, like App.vue.
  {
    files: ['src/controller/Root.vue'],
    rules: { 'vue/multi-word-component-names': 'off' },
  },
  // Shared, Tauri-free code (remote-desktop plan §1.4): the leaves both the
  // desktop app and the Remote Control web client render, the typed ports, and
  // the web client itself. They reach the app through props / emits, a port or
  // `usePlatform()` — never Tauri, the router, a window helper or a store
  // (except the Tauri-free Pinia stores below). Type-only imports are allowed
  // (erased from the bundle). The bundle guard (scripts/controller-bundle-
  // guard.mjs) is the backstop for what lint cannot see (shared chunks).
  {
    files: SHARED_FILES,
    ignores: LEGACY_SHARED_FILES,
    rules: {
      'no-restricted-imports': 'off',
      '@typescript-eslint/no-restricted-imports': ['error', { patterns: SHARED_IMPORT_BANS }],
    },
  },
  // Shared-dir files that still reach a store / Tauri: warn until their track
  // lifts the dependency out (props, emits, `usePlatform()`), then drop the line.
  {
    files: LEGACY_SHARED_FILES,
    rules: {
      '@typescript-eslint/no-restricted-imports': ['warn', { patterns: SHARED_IMPORT_BANS }],
    },
  },
  // Intentionally-unused function arguments are prefixed with _ by convention.
  {
    rules: {
      '@typescript-eslint/no-unused-vars': ['error', { argsIgnorePattern: '^_', varsIgnorePattern: '^_' }],
    },
  },
  skipFormatting,
)
