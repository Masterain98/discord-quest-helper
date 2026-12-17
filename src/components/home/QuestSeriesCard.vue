<script setup lang="ts">
import { computed } from 'vue'
import { ArrowUpRight, Check, Clock, Layers3 } from 'lucide-vue-next'
import { useI18n } from 'vue-i18n'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardFooter, CardHeader, CardTitle } from '@/components/ui/card'
import QuestSeriesArtwork from './QuestSeriesArtwork.vue'
import { networkMediaUrl } from '@/utils/networkMedia'
import { isSeriesVideo, seriesAsset, type QuestSeriesView } from '@/utils/questSeries'

const props = defineProps<{ view: QuestSeriesView, stale: boolean, opening: boolean }>()
defineEmits<{ details: [event: MouseEvent], discord: [] }>()
const { t, locale } = useI18n()
const reward = computed(() => props.view.series.rewards[0])
const hero = computed(() => {
  const asset = seriesAsset(props.view.series.hero_asset, props.view.series.id)
  return asset && !isSeriesVideo(asset) ? asset : null
})
const expiry = computed(() => {
  const value = Date.parse(props.view.series.expires_at ?? '')
  return Number.isFinite(value) ? new Intl.DateTimeFormat(locale.value, { dateStyle: 'medium' }).format(value) : null
})
const discordAction = computed(() => props.view.rewardState === 'claimable' || props.view.rewardState === 'confirming')
</script>

<template>
  <Card class="quest-card-surface quest-series-card relative min-w-0 overflow-hidden border-border/50 transition-colors hover:border-primary/25">
    <div class="series-banner relative h-16 overflow-hidden sm:h-20" aria-hidden="true">
      <img v-if="hero" :key="hero" :src="networkMediaUrl(hero)" alt="" class="absolute inset-y-0 right-0 h-full w-3/4 object-cover object-center" @error="($event.target as HTMLImageElement).hidden = true" />
      <div class="series-banner-mask absolute inset-0" />
    </div>
    <CardHeader class="pb-2">
      <div class="flex min-w-0 flex-wrap items-start justify-between gap-2 sm:flex-nowrap sm:gap-4">
        <div class="min-w-0 flex-1 space-y-1">
          <div class="flex items-center">
            <Badge variant="outline" class="mb-1 border-primary/40 bg-primary/10 text-primary">
              <Layers3 aria-hidden="true" class="mr-1 size-3" />
              {{ t('quest_series.label') }}
            </Badge>
          </div>
          <CardTitle class="truncate text-base text-primary sm:text-lg" :title="view.series.title">
            {{ view.series.title }}
          </CardTitle>
        </div>
        <Badge variant="outline" :class="view.rewardState === 'claimed' && 'border-emerald-500/50 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'">
          <Check v-if="view.rewardState === 'claimed'" aria-hidden="true" class="mr-1 size-3" />
          {{ t('quest_series.' + (stale ? 'stale' : view.rewardState)) }}
        </Badge>
      </div>
    </CardHeader>
    <CardContent class="grid gap-3 pb-0">
      <div class="flex min-h-9 flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
        <div class="flex min-w-0 items-center gap-2">
          <span class="shrink-0 text-xs text-muted-foreground">{{ t('quest_series.bonus_reward') }} ·</span>
          <span class="min-w-0 truncate text-xs font-medium text-muted-foreground" :title="reward?.messages.name">
            {{ reward?.messages.name }}
          </span>
        </div>
        <div class="flex h-9 shrink-0 items-center gap-3">
          <span v-if="expiry" class="flex items-center gap-1 whitespace-nowrap text-xs text-muted-foreground">
            <Clock aria-hidden="true" class="size-3" /> {{ expiry }}
          </span>
          <QuestSeriesArtwork :asset="reward?.asset" :quest-id="view.series.id" class="series-reward-art size-9 rounded-md" />
        </div>
      </div>
      <div class="space-y-2">
        <p class="truncate text-sm tabular-nums text-muted-foreground">
          {{ t('quest_series.progress', { done: view.completed, total: view.members.length }) }}
        </p>
        <div class="flex gap-1 pt-5" aria-hidden="true">
          <span
            v-for="member in view.members"
            :key="member.id"
            class="series-progress-segment relative h-1.5 min-w-0 flex-1 rounded-full motion-safe:transition-colors"
            :class="{
              'bg-primary': member.state === 'complete' || member.state === 'claimed',
              'border border-dashed border-muted-foreground/70': member.state === 'unknown',
              'border border-border bg-secondary': ['expired', 'underway', 'unstarted'].includes(member.state),
            }"
          >
            <span
              v-if="view.members.length <= 12 && (member.state === 'complete' || member.state === 'claimed')"
              class="series-progress-marker absolute left-1/2 top-1/2 grid size-[1.125rem] -translate-x-1/2 -translate-y-1/2 place-items-center rounded-full border border-emerald-600/40 bg-emerald-50 text-emerald-800 dark:border-emerald-400/50 dark:bg-emerald-950 dark:text-emerald-300"
            >
              <Check class="size-3" :stroke-width="2.3" />
            </span>
          </span>
        </div>
      </div>
    </CardContent>
    <CardFooter class="flex min-h-[4.5rem] flex-wrap justify-end gap-2 pt-2">
      <Button :variant="discordAction ? 'outline' : 'default'" @click="$emit('details', $event)">
        {{ t(view.rewardState === 'claimed' ? 'quest_series.view_reward' : 'quest_series.details') }}
      </Button>
      <Button v-if="discordAction" :disabled="opening" @click="$emit('discord')">
        {{ t(view.rewardState === 'claimable' && !stale ? 'quest_series.claim_in_discord' : 'quest_series.view_in_discord') }}
        <ArrowUpRight aria-hidden="true" class="ml-1 size-4" />
      </Button>
    </CardFooter>
  </Card>
</template>

<style scoped>
.series-banner {
  background: hsl(var(--primary) / 0.13);
}
.series-banner-mask {
  background:
    linear-gradient(90deg, hsl(var(--card)) 4%, hsl(var(--card) / .7) 32%, transparent 80%),
    linear-gradient(0deg, hsl(var(--card)), transparent 64%);
}
.series-reward-art {
  background-image: radial-gradient(ellipse at 70% 20%, hsl(var(--primary) / .2), transparent 75%);
}
.series-progress-marker {
  box-shadow: inset 0 1px 0 hsl(var(--surface-highlight)), 0 1px 3px rgb(0 0 0 / 0.15);
}
</style>
