<script setup lang="ts">
// Head of the "claude.ai connectors" folder on the MCP screen: one level for
// every connector, Reload, and what there is to say while there are no rows.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { RefreshCw } from 'lucide-vue-next'
import { AppSelect, Banner, Button } from '@/components/ui'
import {
  CONNECTOR_ACCESSES,
  hasConnectedAccount,
  setAllCurrentAccess,
  type ClaudeConnector,
  type ConnectorAccess,
  type ConnectorErrorCode,
} from '@/lib/claudeConnectors'

const props = defineProps<{
  /** null = not read yet. */
  connectors: ClaudeConnector[] | null
  refreshing: boolean
  /** The list could not be read or refreshed. */
  error: ConnectorErrorCode | null
  /** "Set all" was refused. */
  setAllError: ConnectorErrorCode | null
}>()

const emit = defineEmits<{ setAll: [access: ConnectorAccess]; refresh: [] }>()

const { t } = useI18n()

const current = computed(() => setAllCurrentAccess(props.connectors ?? []) ?? '')
const anyConnected = computed(() => (props.connectors ?? []).some((c) => hasConnectedAccount(c.accounts)))
const options = computed(() =>
  CONNECTOR_ACCESSES.map((value) => ({
    value,
    label: t(`mcp.connector.access.${value}`),
    disabled: value !== 'off' && !anyConnected.value,
  })),
)
</script>

<template>
  <div class="space-y-1.5 px-2 pb-1.5 pt-0.5">
    <div class="flex items-center gap-2">
      <span class="min-w-0 flex-1 truncate text-meta text-muted-foreground">
        {{ connectors?.length ? t('mcp.connector.setAll') : t('mcp.connector.reloadList') }}
      </span>
      <AppSelect
        v-if="connectors?.length"
        class="w-28 shrink-0"
        size="xs"
        :model-value="current"
        :options="options"
        :placeholder="t('mcp.connector.custom')"
        :label="t('mcp.connector.setAllLabel')"
        @update:model-value="emit('setAll', $event as ConnectorAccess)"
      />
      <Button
        variant="ghost"
        size="icon-sm"
        :disabled="refreshing"
        :title="refreshing ? t('mcp.connector.reloading') : t('mcp.connector.reloadList')"
        :aria-label="t('mcp.connector.reloadList')"
        @click="emit('refresh')"
      >
        <RefreshCw class="h-3.5 w-3.5" :class="refreshing && 'animate-spin'" :stroke-width="1.75" />
      </Button>
    </div>
    <Banner v-if="setAllError" tone="destructive" live>{{ t(`mcp.connector.errors.${setAllError}`) }}</Banner>
    <Banner v-if="error" tone="destructive" live>{{ t(`mcp.connector.errors.${error}`) }}</Banner>
    <p v-else-if="!connectors || (refreshing && !connectors.length)" class="text-meta text-muted-foreground">
      {{ t('mcp.connector.reloading') }}
    </p>
    <p v-else-if="!connectors.length" class="text-meta text-muted-foreground">{{ t('mcp.connector.empty') }}</p>
  </div>
</template>
