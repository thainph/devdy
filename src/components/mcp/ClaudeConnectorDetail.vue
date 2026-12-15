<script setup lang="ts">
// Detail pane for a claude.ai connector on the MCP servers screen.
// Props-only: no Tauri/store calls. Desktop-only (not imported by web McpPane).
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { RefreshCw } from 'lucide-vue-next'
import { openUrl } from '@tauri-apps/plugin-opener'
import { Badge, Banner, Button, SegmentedControl } from '@/components/ui'
import type { SegmentedOption } from '@/components/ui'
import DetailHeader from '@/components/listDetail/DetailHeader.vue'
import DetailSection from '@/components/listDetail/DetailSection.vue'
import {
  CLAUDE_CONNECTORS_URL,
  CONNECTOR_ACCESSES,
  canSetAccess,
  connectorState,
  readTools,
  writeTools,
  type ClaudeConnector,
  type ConnectorAccess,
  type ConnectorErrorCode,
} from '@/lib/claudeConnectors'

const props = defineProps<{
  connector: ClaudeConnector | null
  loading: boolean
  /** The last level change of this connector was refused. */
  error?: ConnectorErrorCode | null
  /** The list could not be read or refreshed. */
  refreshError?: ConnectorErrorCode | null
  refreshing: boolean
  strict: boolean
}>()

const emit = defineEmits<{
  setAccess: [access: ConnectorAccess]
  refresh: []
}>()

const { t } = useI18n()

// Raising a level needs a connected account; lowering always works.
const accessOptions = computed<SegmentedOption<ConnectorAccess>[]>(() =>
  CONNECTOR_ACCESSES.map((value) => ({
    value,
    label: t(`mcp.connector.access.${value}`),
    disabled: !canSetAccess(props.connector?.accounts ?? [], accessValue.value, value),
  })),
)

const state = computed(() => connectorState(props.connector?.accounts ?? []))
const isConnected = computed(() => state.value === 'connected')
const rTools = computed(() => (props.connector ? readTools(props.connector.tools) : []))
const wTools = computed(() => (props.connector ? writeTools(props.connector.tools) : []))
const hasTools = computed(() => (props.connector?.tools.length ?? 0) > 0)

const accessValue = computed<ConnectorAccess>(() => props.connector?.access ?? 'off')

function toolStateLabel(context: 'read' | 'write'): string {
  const access = accessValue.value
  if (access === 'off') return t('mcp.connector.toolsOff')
  if (!isConnected.value) return t('mcp.connector.toolsDisconnected')
  if (context === 'read') return t('mcp.connector.toolsReadEnabled')
  // write context
  if (access === 'read') return t('mcp.connector.toolsReadBlocked')
  return t('mcp.connector.toolsAskPerm')
}
</script>

<template>
  <section class="flex min-w-0 flex-1 flex-col">
    <!-- Loading skeleton -->
    <template v-if="loading && !connector">
      <div class="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-2 border-b border-border/60 px-5 py-2.5">
        <div class="h-5 w-32 animate-pulse rounded bg-muted" />
      </div>
      <div class="p-5 space-y-6">
        <div v-for="i in 3" :key="i" class="space-y-2">
          <div class="h-3 w-20 animate-pulse rounded bg-muted" />
          <div class="h-8 w-48 animate-pulse rounded bg-muted" />
        </div>
      </div>
    </template>

    <template v-else-if="connector">
      <DetailHeader :title="connector.name">
        <template #meta>{{ t('mcp.connector.meta') }}</template>
        <template #actions>
          <Button
            variant="outline"
            size="sm"
            :disabled="refreshing"
            @click="emit('refresh')"
          >
            <RefreshCw class="h-3.5 w-3.5" :class="refreshing && 'animate-spin'" :stroke-width="1.75" />
            {{ refreshing ? t('mcp.connector.reloading') : t('mcp.connector.reloadList') }}
          </Button>
        </template>
      </DetailHeader>

      <div class="min-h-0 flex-1 overflow-y-auto px-5">
        <div class="max-w-xl">

          <!-- strict=false warning -->
          <Banner v-if="!strict" tone="warning" class="mt-4">
            {{ t('mcp.connector.strictOffHint') }}
            <template #actions>
              <RouterLink to="/settings?section=ai" class="whitespace-nowrap text-primary hover:underline">
                {{ t('mcp.connector.openSettings') }}
              </RouterLink>
            </template>
          </Banner>

          <!-- Error -->
          <Banner v-if="refreshError" tone="destructive" class="mt-4" live>
            {{ t(`mcp.connector.errors.${refreshError}`) }}
          </Banner>

          <!-- Default access -->
          <DetailSection :title="t('mcp.connector.defaultAccess')">
            <SegmentedControl
              :model-value="accessValue"
              :options="accessOptions"
              :stretch="false"
              :aria-label="t('mcp.connector.defaultAccess')"
              class="w-fit max-w-full"
              @update:model-value="$event !== accessValue && emit('setAccess', $event)"
            />
            <p class="text-meta text-muted-foreground">
              {{ isConnected ? t('mcp.connector.defaultAccessHint') : accessValue === 'off' ? t(`mcp.connector.lockedHint.${state}`) : t('mcp.connector.lockedHintOn') }}
            </p>
            <Banner v-if="error" tone="destructive" live>{{ t(`mcp.connector.errors.${error}`) }}</Banner>
          </DetailSection>

          <!-- Claude accounts -->
          <DetailSection :title="t('mcp.connector.accounts')">
            <div class="divide-y divide-border/50 rounded-md border border-border">
              <div
                v-for="acct in connector.accounts"
                :key="acct.account_id"
                class="flex items-center justify-between gap-3 px-3 py-2.5 flex-wrap"
              >
                <span class="text-xs font-medium truncate min-w-0">{{ acct.label || t('mcp.connector.defaultAccount') }}</span>
                <Badge v-if="acct.status === 'connected'" tone="success" size="xs">
                  {{ t('mcp.connector.connected') }}
                </Badge>
                <button
                  v-else-if="acct.status === 'needs-auth'"
                  type="button"
                  class="shrink-0 cursor-pointer text-xs text-primary hover:underline"
                  @click="openUrl(CLAUDE_CONNECTORS_URL)"
                >
                  {{ t('mcp.connector.connectOnClaude') }}
                </button>
                <!-- Signing in is not what these need. -->
                <Badge
                  v-else
                  :tone="acct.status === 'failed' ? 'error' : 'neutral'"
                  size="xs"
                  :title="t(`mcp.connector.lockedHint.${acct.status === 'failed' ? 'failed' : 'unknown'}`)"
                >
                  {{ t(`mcp.connector.state.${acct.status === 'failed' ? 'failed' : 'unknown'}`) }}
                </Badge>
              </div>
              <div v-if="connector.accounts.length === 0" class="px-3 py-2.5 text-xs text-muted-foreground">
                {{ t('mcp.connector.noAccounts') }}
              </div>
            </div>
          </DetailSection>

          <!-- Tools -->
          <DetailSection :title="t('mcp.connector.tools')">
            <p v-if="!hasTools" class="text-meta text-muted-foreground">
              {{ isConnected ? t('mcp.connector.noToolsConnected') : t('mcp.connector.noTools') }}
            </p>
            <template v-else>
              <!-- Read tools -->
              <div v-if="rTools.length > 0" class="space-y-1.5">
                <p class="text-meta text-muted-foreground">
                  {{ t('mcp.connector.readTools', { state: toolStateLabel('read') }) }}
                </p>
                <div class="flex flex-wrap gap-1.5">
                  <span
                    v-for="tool in rTools"
                    :key="tool.name"
                    class="rounded px-1.5 py-0.5 font-mono text-caption [overflow-wrap:anywhere]"
                    :class="accessValue === 'off' || !isConnected ? 'bg-muted text-muted-foreground line-through' : 'bg-success/10 text-success'"
                  >{{ tool.name }}</span>
                </div>
              </div>

              <!-- Write/delete tools -->
              <div v-if="wTools.length > 0" class="mt-3 space-y-1.5">
                <p class="text-meta text-muted-foreground">
                  {{ t('mcp.connector.writeTools', { state: toolStateLabel('write') }) }}
                </p>
                <div class="flex flex-wrap gap-1.5">
                  <span
                    v-for="tool in wTools"
                    :key="tool.name"
                    class="rounded px-1.5 py-0.5 font-mono text-caption [overflow-wrap:anywhere]"
                    :class="accessValue === 'full' && isConnected ? 'bg-warning/10 text-warning' : 'bg-muted text-muted-foreground line-through'"
                  >{{ tool.name }}</span>
                </div>
              </div>

              <p v-if="wTools.length === 0" class="text-meta text-muted-foreground">
                {{ t('mcp.connector.noWriteTools') }}
              </p>
            </template>
          </DetailSection>

        </div>
      </div>
    </template>

    <!-- Empty/unloaded -->
    <template v-else>
      <div class="flex flex-1 items-center justify-center text-xs text-muted-foreground">
        {{ t('mcp.list.noSelection') }}
      </div>
    </template>
  </section>
</template>
