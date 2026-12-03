<script setup lang="ts">
/**
 * The quota wired to the App-provided quota context ({@link QUOTA_KEY}): a tap
 * opens the quota sheet App hosts. `header` (P17a) is the pill in a list tab's
 * header; `strip` (P2) is the per-account strip on the session's status line.
 * Hidden until the Host has reported numbers for some account.
 */
import { inject } from 'vue'
import { QUOTA_KEY } from '../quotaContext'
import QuotaPill from './QuotaPill.vue'
import QuotaStrip from './QuotaStrip.vue'

withDefaults(defineProps<{ variant?: 'header' | 'strip' }>(), { variant: 'header' })

const quota = inject(QUOTA_KEY, null)
</script>

<template>
  <template v-if="quota && quota.hasData.value">
    <QuotaStrip v-if="variant === 'strip'" :accounts="quota.accounts.value" @click="quota.sheetOpen.value = true" />
    <QuotaPill v-else :accounts="quota.accounts.value" @click="quota.sheetOpen.value = true" />
  </template>
</template>
