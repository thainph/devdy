<script setup lang="ts">
// Right pane of the MCP servers screen for a built-in native server (injected
// at run launch; switched on/off here or per project, never deleted).
import { useI18n } from 'vue-i18n'
import { Settings2 } from 'lucide-vue-next'
import { Button, ToggleSwitch } from '@/components/ui'
import DetailHeader from '@/components/listDetail/DetailHeader.vue'
import DetailSection from '@/components/listDetail/DetailSection.vue'
import type { McpRow } from '@/lib/mcpRows'

defineProps<{
  row: McpRow
  /** Its status label. */
  statusLabel: string
  /** Switched on app-wide. */
  enabled?: boolean
  /** The switch is being applied. */
  toggling?: boolean
  /** Needs setup elsewhere (accounts): show a Settings button. */
  configurable?: boolean
  /** Tool groups to list. */
  toolGroups?: string[]
}>()

const emit = defineEmits<{ settings: []; toggle: [] }>()

const { t } = useI18n()
</script>

<template>
  <section class="flex min-w-0 flex-1 flex-col">
    <DetailHeader :title="row.name">
      <template #meta>{{ statusLabel }}</template>
      <template #actions>
        <Button v-if="configurable" variant="outline" size="sm" @click="emit('settings')">
          <Settings2 class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('mcp.list.builtin.settings') }}
        </Button>
      </template>
    </DetailHeader>

    <div class="min-h-0 flex-1 overflow-y-auto px-5">
      <div class="max-w-xl">
        <DetailSection :title="t('mcp.detail.status')">
          <div class="flex items-center gap-3">
            <div class="min-w-0 flex-1">
              <div class="text-xs font-medium">{{ enabled ? t('mcp.editor.enabled') : t('mcp.editor.disabled') }}</div>
              <p class="text-meta text-muted-foreground">{{ t('mcp.detail.enabledHint') }}</p>
            </div>
            <ToggleSwitch
              :checked="!!enabled"
              :loading="toggling"
              :label="enabled ? t('mcp.list.disable') : t('mcp.list.enable')"
              @toggle="emit('toggle')"
            />
          </div>
        </DetailSection>

        <DetailSection :title="t('mcp.detail.about')" :hint="t('mcp.detail.builtinHint')">
          <p class="text-xs leading-relaxed">{{ row.description }}</p>
        </DetailSection>

        <DetailSection :title="t('mcp.detail.tools')">
          <code class="font-mono text-xs">{{ row.line }}</code>
          <ul v-if="toolGroups?.length" class="mt-2 space-y-1 text-meta text-muted-foreground">
            <li v-for="group in toolGroups" :key="group">{{ group }}</li>
          </ul>
        </DetailSection>

        <DetailSection :title="t('mcp.detail.perProject')">
          <p class="text-meta leading-relaxed text-muted-foreground">{{ t('mcp.detail.perProjectHint') }}</p>
        </DetailSection>
      </div>
    </div>
  </section>
</template>
