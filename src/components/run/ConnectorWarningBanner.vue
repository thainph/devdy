<script setup lang="ts">
// Above the composer: claude.ai connectors that are on for this session but that
// it can't use, with what to do about each reason. The session itself goes on.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Banner, Button } from '@/components/ui'
import { groupByReason, type RunConnectorWarning } from '@/lib/claudeConnectors'

const props = defineProps<{ warning: RunConnectorWarning }>()
const emit = defineEmits<{ connect: []; hide: [] }>()

const { t } = useI18n()

const groups = computed(() =>
  groupByReason(props.warning.connectors).map((g) => ({ reason: g.reason, names: g.names.join(', ') })),
)
const canConnect = computed(() => groups.value.some((g) => g.reason === 'not_connected'))
</script>

<template>
  <Banner tone="warning" live class="mb-2">
    <div class="flex flex-wrap items-center gap-x-3 gap-y-2">
      <div class="min-w-0 flex-[1_1_18rem]">
        <div v-for="g in groups" :key="g.reason" class="not-first:mt-1.5">
          <p class="text-xs font-semibold">
            {{ t(`run.connectors.${g.reason}.title`, { names: g.names, account: warning.accountLabel }) }}
          </p>
          <p class="text-muted-foreground">{{ t(`run.connectors.${g.reason}.hint`, { names: g.names }) }}</p>
        </div>
      </div>
      <div class="flex flex-wrap gap-1.5">
        <Button v-if="canConnect" variant="outline" size="xs" @click="emit('connect')">
          {{ t('mcp.connector.connectOnClaude') }}
        </Button>
        <Button variant="outline" size="xs" @click="emit('hide')">{{ t('run.connectors.hide') }}</Button>
      </div>
    </div>
  </Banner>
</template>
