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
import type { ClaudeConnector, ConnectorAccess } from '@/lib/claudeConnectors'
import { hasConnectedAccount, readTools, writeTools } from '@/lib/claudeConnectors'

const props = defineProps<{
  connector: ClaudeConnector | null
  loading: boolean
  error: string | null
  refreshing: boolean
  strict: boolean
}>()

const emit = defineEmits<{
  setAccess: [access: ConnectorAccess]
  refresh: []
}>()

const { t } = useI18n()

const CLAUDE_CONNECT_URL = 'https://claude.ai/settings/connectors'

const accessOptions = computed<SegmentedOption<ConnectorAccess>[]>(() => [
  { value: 'off', label: t('mcp.connector.access.off') },
  { value: 'read', label: t('mcp.connector.access.read') },
  { value: 'full', label: t('mcp.connector.access.full') },
])

const isConnected = computed(() =>
  props.connector ? hasConnectedAccount(props.connector.accounts) : false,
)
const rTools = computed(() => (props.connector ? readTools(props.connector.tools) : []))
const wTools = computed(() => (props.connector ? writeTools(props.connector.tools) : []))
const hasTools = computed(() => (props.connector?.tools.length ?? 0) > 0)

const accessValue = computed<ConnectorAccess>(() => props.connector?.access ?? 'off')

function toolStateLabel(context: 'read' | 'write'): string {
  const access = accessValue.value
  if (access === 'off') return t('mcp.connector.toolsOff')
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
              <a href="/settings?section=ai" class="text-xs text-primary hover:underline" @click.prevent="$router.push('/settings?section=ai')">
                {{ t('mcp.connector.openSettings') }}
              </a>
            </template>
          </Banner>

          <!-- Error -->
          <Banner v-if="error" tone="destructive" class="mt-4" live>
            {{ error }}
            <template #actions>
              <Button variant="ghost" size="icon-xs" :title="t('listPane.reload')" :aria-label="t('listPane.reload')" @click="emit('refresh')">
                <RefreshCw class="h-3 w-3" :stroke-width="2" />
              </Button>
            </template>
          </Banner>

          <!-- Default access -->
          <DetailSection :title="t('mcp.connector.defaultAccess')">
            <SegmentedControl
              :model-value="accessValue"
              :options="accessOptions"
              :stretch="false"
              :aria-label="t('mcp.connector.defaultAccess')"
              :class="!isConnected ? 'pointer-events-none opacity-50' : ''"
              @update:model-value="isConnected && emit('setAccess', $event)"
            />
            <p class="text-meta text-muted-foreground">
              {{ isConnected ? t('mcp.connector.defaultAccessHint') : t('mcp.connector.noAccountHint') }}
            </p>
            <Button
              v-if="!isConnected"
              variant="outline"
              size="sm"
              @click="openUrl(CLAUDE_CONNECT_URL)"
            >
              {{ t('mcp.connector.connectOnClaude') }}
            </Button>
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
                  v-else
                  type="button"
                  class="shrink-0 text-xs text-primary hover:underline"
                  @click="openUrl(CLAUDE_CONNECT_URL)"
                >
                  {{ t('mcp.connector.connectOnClaude') }}
                </button>
              </div>
              <div v-if="connector.accounts.length === 0" class="px-3 py-2.5 text-xs text-muted-foreground">
                {{ t('mcp.connector.noAccounts') }}
              </div>
            </div>
          </DetailSection>

          <!-- Tools -->
          <DetailSection :title="t('mcp.connector.tools')">
            <template v-if="!hasTools && !isConnected">
              <p class="text-meta text-muted-foreground">{{ t('mcp.connector.noTools') }}</p>
            </template>
            <template v-else-if="!hasTools">
              <p class="text-meta text-muted-foreground">{{ t('mcp.connector.noToolsConnected') }}</p>
            </template>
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
                    class="rounded px-1.5 py-0.5 font-mono text-meta"
                    :class="accessValue === 'off' ? 'bg-muted text-muted-foreground line-through' : 'bg-success/10 text-success'"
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
                    class="rounded px-1.5 py-0.5 font-mono text-meta"
                    :class="[
                      accessValue === 'off' && 'bg-muted text-muted-foreground line-through',
                      accessValue === 'read' && 'bg-muted text-muted-foreground line-through',
                      accessValue === 'full' && 'bg-warning/10 text-warning',
                    ]"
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
