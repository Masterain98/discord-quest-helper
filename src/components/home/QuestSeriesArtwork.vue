<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { useMediaQuery } from '@vueuse/core'
import { Gift } from 'lucide-vue-next'
import { networkMediaUrl } from '@/utils/networkMedia'
import { isSeriesVideo, seriesAsset } from '@/utils/questSeries'

const props = defineProps<{ asset?: string | null, questId: string }>()
const media = computed(() => seriesAsset(props.asset, props.questId))
const source = computed(() => networkMediaUrl(media.value))
const isVideo = computed(() => !!media.value && isSeriesVideo(media.value))
const reducedMotion = useMediaQuery('(prefers-reduced-motion: reduce)')
const video = ref<HTMLVideoElement>()
const failed = ref(false)
const ready = ref(false)

watch(source, () => {
  failed.value = false
  ready.value = false
})
watch(reducedMotion, (reduce) => {
  const preview = video.value
  if (reduce) preview?.pause()
  else void preview?.play().catch(() => {})
})
</script>

<template>
  <div class="relative grid shrink-0 place-items-center overflow-hidden border border-primary/25 bg-primary/10" aria-hidden="true">
    <Gift v-if="!ready || failed" class="size-1/2 text-primary" />
    <video
      v-if="source && !failed && isVideo"
      :key="source"
      ref="video"
      :src="source"
      :autoplay="!reducedMotion"
      :loop="!reducedMotion"
      muted
      playsinline
      preload="auto"
      class="absolute inset-0 size-full object-contain"
      :class="{ invisible: !ready }"
      @loadeddata="ready = true"
      @error="failed = true"
    />
    <img
      v-else-if="source && !failed"
      :key="source"
      :src="source"
      alt=""
      class="absolute inset-0 size-full object-contain"
      :class="{ invisible: !ready }"
      @load="ready = true"
      @error="failed = true"
    />
  </div>
</template>
