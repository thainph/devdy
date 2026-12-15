<script setup lang="ts">
// The claude.ai connectors of one project (its MCP tab): the ones that are on by
// default or that the project chose itself, each following the default or with
// its own level. The rest is behind "Add connector".
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { RefreshCw } from 'lucide-vue-next'
import { AppSelect, Badge, Banner, Button, Card } from '@/components/ui'
import {
  CONNECTOR_ACCESSES,
  canSetAccess,
  resolveProjectAccess,
  splitProjectConnectors,
  type ConnectorAccess,
  type ConnectorErrorCode,
  type ProjectConnector,
} from '@/lib/claudeConnectors'

const props = defineProps<{
  /** null = not read yet. */
  connectors: ProjectConnector[] | null
  /** The list could not be read. */
  error: ConnectorErrorCode | null
  /** The last change was refused, per connector. */
  accessErrors: Record<string, ConnectorErrorCode | null>
  strict: boolean
}>()

const emit = defineEmits<{
  /** null = follow the default. */
  setAccess: [id: string, access: ConnectorAccess | null]
  reload: []
}>()

const { t } = useI18n()

const DEFAULT = 'default'
const split = computed(() => splitProjectConnectors(props.connectors ?? []))

function options(c: ProjectConnector) {
  return [
    { value: DEFAULT, label: t('projectDetail.mcp.default', { access: t(`mcp.connector.access.${c.default_access}`) }) },
    ...CONNECTOR_ACCESSES.map((value) => ({
      value,
      label: t(`mcp.connector.access.${value}`),
      disabled: !canSetAccess(c.accounts, resolveProjectAccess(c), value),
    })),
  ]
}

function choose(c: ProjectConnector, value: string) {
  const access = value === DEFAULT ? null : (value as ConnectorAccess)
  if (access !== c.override) emit('setAccess', c.id, access)
}

const disconnected = (c: ProjectConnector) => c.accounts.filter((a) => a.status !== 'connected').length
</script>

<template>
  <Card>
    <template #header>
      <span class="text-xs font-semibold">{{ t('projectDetail.mcp.connectors') }}</span>
      <Badge tone="neutral" size="xs">{{ t('mcp.list.claudeOnly') }}</Badge>
      <RouterLink to="/mcp" class="ml-auto text-meta text-primary hover:underline">{{ t('projectDetail.manage') }}</RouterLink>
    </template>

    <Banner v-if="!strict" tone="warning" class="mx-4 mt-3">
      {{ t('mcp.connector.strictOffHint') }}
      <template #actions>
        <RouterLink to="/settings?section=ai" class="whitespace-nowrap text-primary hover:underline">{{ t('mcp.connector.openSettings') }}</RouterLink>
      </template>
    </Banner>
    <Banner v-if="error" tone="destructive" class="mx-4 my-3" live>
      {{ t(`mcp.connector.errors.${error}`) }}
      <template #actions>
        <Button variant="ghost" size="icon-xs" :title="t('listPane.reload')" :aria-label="t('listPane.reload')" @click="emit('reload')">
          <RefreshCw class="h-3 w-3" :stroke-width="2" />
        </Button>
      </template>
    </Banner>

    <p v-if="!connectors && !error" class="px-4 py-3 text-meta text-muted-foreground">{{ t('mcp.connector.reloading') }}</p>
    <div v-else-if="connectors" class="divide-y divide-border/50">
      <div v-for="c in split.shown" :key="c.id" class="px-4 py-2.5">
        <div class="flex flex-wrap items-center gap-x-3 gap-y-2">
          <div class="min-w-32 flex-1">
            <div class="flex flex-wrap items-center gap-1.5">
              <p class="min-w-0 truncate text-xs font-medium">{{ c.name }}</p>
              <Badge v-if="disconnected(c)" tone="warning" size="xs">
                {{ t('projectDetail.mcp.accountsNotConnected', { n: disconnected(c) }, disconnected(c)) }}
              </Badge>
            </div>
            <p class="mt-0.5 text-meta text-muted-foreground">
              {{ c.override === null ? t('projectDetail.mcp.followsDefault') : t('projectDetail.mcp.ownChoice') }}
            </p>
          </div>
          <AppSelect
            class="w-44 shrink-0"
            size="xs"
            :model-value="c.override ?? DEFAULT"
            :options="options(c)"
            :label="t('projectDetail.mcp.accessOf', { name: c.name })"
            @update:model-value="choose(c, $event)"
          />
        </div>
        <Banner v-if="accessErrors[c.id]" tone="destructive" class="mt-2" live>
          {{ t(`mcp.connector.errors.${accessErrors[c.id]}`) }}
        </Banner>
      </div>
      <p v-if="split.shown.length === 0" class="px-4 py-3 text-meta text-muted-foreground">
        {{ t('projectDetail.mcp.noneOn') }}
      </p>
      <div v-if="split.addable.length" class="flex flex-wrap items-center gap-x-3 gap-y-2 px-4 py-2.5">
        <span class="min-w-32 flex-1 text-meta text-muted-foreground">{{ t('projectDetail.mcp.add') }}</span>
        <AppSelect
          class="w-44 shrink-0"
          size="xs"
          model-value=""
          :options="split.addable.map((c) => ({ value: c.id, label: c.name }))"
          :placeholder="t('projectDetail.mcp.choose')"
          :label="t('projectDetail.mcp.add')"
          @update:model-value="emit('setAccess', $event, 'read')"
        />
      </div>
    </div>
  </Card>
</template>
