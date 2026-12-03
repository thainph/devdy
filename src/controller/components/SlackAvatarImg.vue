<script setup lang="ts">
/**
 * A Slack-style rounded-square avatar on the phone: the sender's Slack avatar
 * (a public CDN URL, fetched without a referrer), or their initials on a tone
 * picked from their id when there is none or it fails to load. The desktop's
 * SlackAvatar reads a cached file the phone cannot reach.
 */
import { computed, ref, watch } from 'vue'
import { avatarTone, initials } from '@/lib/slackThreadUtils'
import { isOpenableSlackUrl } from '@/lib/remoteSlackThread'

const props = withDefaults(
  defineProps<{
    url: string | null
    name: string
    /** Stable key for the fallback tone (user id / name). */
    toneKey: string
    size?: number
  }>(),
  { size: 34 },
)

const failed = ref(false)
watch(
  () => props.url,
  () => {
    failed.value = false
  },
)

const src = computed(() => (isOpenableSlackUrl(props.url) && !failed.value ? props.url : null))
</script>

<template>
  <span
    class="flex shrink-0 select-none items-center justify-center overflow-hidden font-semibold text-white"
    :class="src ? 'bg-muted' : avatarTone(toneKey)"
    :style="{
      width: `${size}px`,
      height: `${size}px`,
      fontSize: `${Math.round(size * 0.38)}px`,
      borderRadius: `${Math.round(size * 0.26)}px`,
    }"
    aria-hidden="true"
  >
    <img
      v-if="src"
      :src="src"
      alt=""
      referrerpolicy="no-referrer"
      loading="lazy"
      class="h-full w-full object-cover"
      @error="failed = true"
    >
    <template v-else>{{ initials(name) }}</template>
  </span>
</template>
