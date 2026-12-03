<script setup lang="ts">
/**
 * P17a + P17b wired together: the header quota pill and, on tap, the quota
 * sheet. Reads the App-provided quota context ({@link QUOTA_KEY}), so a screen
 * only drops `<QuotaIndicator />` into its header. Hidden until the Host has
 * reported numbers for some account.
 */
import { computed, inject, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { hasQuotaData } from '@/lib/controllerQuota'
import { QUOTA_KEY } from '../quotaContext'
import QuotaPanel from './QuotaPanel.vue'
import QuotaPill from './QuotaPill.vue'
import QuotaSheet from './QuotaSheet.vue'

const quota = inject(QUOTA_KEY, null)
const { t } = useI18n()

const open = ref(false)
const show = computed(() => !!quota && hasQuotaData(quota.accounts.value))
</script>

<template>
  <template v-if="quota && show">
    <QuotaPill :accounts="quota.accounts.value" @click="open = true" />
    <QuotaSheet v-if="open" :title="t('controller.quota.title')" @close="open = false">
      <QuotaPanel
        :accounts="quota.accounts.value"
        :now="quota.now.value"
        :refreshing="quota.refreshing.value"
        @refresh="quota.refresh()"
      />
    </QuotaSheet>
  </template>
</template>
