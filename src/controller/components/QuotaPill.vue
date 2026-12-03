<script setup lang="ts">
/**
 * P17a: the compact quota indicator in the header — one tiny bar per account
 * (its 5-hour window, coloured by tone), the % of the account in use, and a
 * border in the worst tone of any account. 28px to look at, 44px to tap.
 * `chip` is the session status line's mini pill (P2): the same content on the
 * 24px {@link STATUS_CHIP} recipe.
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { quotaPill, type QuotaAccountView, type QuotaTone } from '@/lib/controllerQuota'
import { BAR_FILL, TONE_TEXT } from './quotaFormat'
import { STATUS_CHIP, STATUS_CHIP_NEUTRAL } from './statusChip'

const props = withDefaults(defineProps<{ accounts: QuotaAccountView[]; variant?: 'header' | 'chip' }>(), {
  variant: 'header',
})
defineEmits<{ click: [] }>()

const { t } = useI18n()

const pill = computed(() => quotaPill(props.accounts))

const BORDER: Record<QuotaTone, string> = {
  ok: 'border-border bg-muted/40',
  warning: 'border-warning/50 bg-warning/10',
  over: 'border-destructive/50 bg-destructive/10',
  none: 'border-border bg-muted/40',
}
/** The tallest bar, px. */
const barMax = computed(() => (props.variant === 'chip' ? 10 : 14))

const label = computed(() =>
  pill.value.percent === null
    ? t('controller.quota.open')
    : t('controller.quota.pill', { label: pill.value.label ?? '', percent: pill.value.percent }),
)
</script>

<template>
  <button
    v-if="variant === 'chip'"
    type="button"
    :class="[STATUS_CHIP, pill.border === 'warning' || pill.border === 'over' ? BORDER[pill.border] : STATUS_CHIP_NEUTRAL]"
    :aria-label="label"
    :title="label"
    aria-haspopup="dialog"
    @click="$emit('click')"
  >
    <span class="inline-flex h-2.5 items-end gap-px" aria-hidden="true">
      <i
        v-for="b in pill.bars"
        :key="b.key"
        class="block w-[3px] rounded-sm"
        :class="BAR_FILL[b.tone]"
        :style="{ height: `${Math.max(2, Math.round((b.fill / 100) * barMax))}px` }"
      />
    </span>
    <b v-if="pill.percent !== null" class="font-semibold tabular-nums" :class="TONE_TEXT[pill.percentTone]">
      {{ pill.percent }}%
    </b>
  </button>
  <button
    v-else
    type="button"
    aria-haspopup="dialog"
    class="inline-flex h-11 min-w-11 shrink-0 cursor-pointer items-center justify-center rounded-full"
    :aria-label="label"
    :title="label"
    @click="$emit('click')"
  >
    <span
      class="inline-flex h-7 items-center gap-1.5 rounded-full border pl-2 pr-2"
      :class="BORDER[pill.border]"
    >
      <span class="inline-flex h-3.5 items-end gap-0.5" aria-hidden="true">
        <i
          v-for="b in pill.bars"
          :key="b.key"
          class="block w-[3px] rounded-sm"
          :class="BAR_FILL[b.tone]"
          :style="{ height: `${Math.max(3, Math.round((b.fill / 100) * barMax))}px` }"
        />
      </span>
      <b v-if="pill.percent !== null" class="text-xs font-bold tabular-nums" :class="TONE_TEXT[pill.percentTone]">
        {{ pill.percent }}%
      </b>
    </span>
  </button>
</template>
