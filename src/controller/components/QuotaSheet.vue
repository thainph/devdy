<script setup lang="ts">
/**
 * P17b: the quota sheet — {@link QuotaPanel} in the shared bottom sheet. App
 * hosts the one instance over every screen; the header pill, the session's
 * status-line pill and the first tab's card open it through the quota context.
 */
import { inject } from 'vue'
import { useI18n } from 'vue-i18n'
import { QUOTA_KEY } from '../quotaContext'
import ControllerSheet from './ControllerSheet.vue'
import QuotaPanel from './QuotaPanel.vue'

const quota = inject(QUOTA_KEY, null)
const { t } = useI18n()
</script>

<template>
  <ControllerSheet
    v-if="quota && quota.sheetOpen.value"
    :title="t('controller.quota.title')"
    @close="quota.sheetOpen.value = false"
  >
    <QuotaPanel
      :accounts="quota.accounts.value"
      :now="quota.now.value"
      :refreshing="quota.refreshing.value"
      @refresh="quota.refresh()"
    />
  </ControllerSheet>
</template>
