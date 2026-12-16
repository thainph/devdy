<script setup lang="ts">
/**
 * The auto-translate switch of one provider, over the Host's `app_settings`.
 * Hidden when the Host does not offer the key.
 */
import { computed } from 'vue'
import AutoTranslateRow from '@/components/settings/AutoTranslateRow.vue'
import { autoTranslateKey, autoTranslateOn } from '@/lib/slackAccounts'
import type { ThreadProvider } from '@/lib/providerOf'
import type { AppSettingsSource } from '../../sources/appSettings'

const props = defineProps<{ provider: ThreadProvider; source: AppSettingsSource }>()

const key = computed(() => autoTranslateKey(props.provider))
const on = computed(() => autoTranslateOn(props.source.draft.value, props.provider))

function toggle(): void {
  const { draft, scheduleSave } = props.source
  draft.value = { ...draft.value, [key.value]: String(!on.value) }
  scheduleSave()
}
</script>

<template>
  <AutoTranslateRow v-if="key in source.draft.value" :provider="provider" :checked="on" @toggle="toggle" />
</template>
