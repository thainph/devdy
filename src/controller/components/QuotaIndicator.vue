<script setup lang="ts">
/**
 * The quota pill wired to the App-provided quota context ({@link QUOTA_KEY}):
 * a tap opens the quota sheet App hosts. `header` (P17a) sits in a list tab's
 * header; `chip` (P2) is the 24px mini pill on the session's status line.
 * Hidden until the Host has reported numbers for some account.
 */
import { inject } from 'vue'
import { QUOTA_KEY } from '../quotaContext'
import QuotaPill from './QuotaPill.vue'

withDefaults(defineProps<{ variant?: 'header' | 'chip' }>(), { variant: 'header' })

const quota = inject(QUOTA_KEY, null)
</script>

<template>
  <QuotaPill
    v-if="quota && quota.hasData.value"
    :accounts="quota.accounts.value"
    :variant="variant"
    @click="quota.sheetOpen.value = true"
  />
</template>
