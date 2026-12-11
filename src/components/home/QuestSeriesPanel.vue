<script setup lang="ts">
import { computed } from 'vue'
import { ArrowDownRight, ArrowUpRight, Check, ChevronRight, Circle, CircleHelp, Clock, RefreshCw } from 'lucide-vue-next'
import { useI18n } from 'vue-i18n'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import QuestSeriesArtwork from './QuestSeriesArtwork.vue'
import { formatQuestReward, getQuestRewardViews } from '@/utils/questRewards'
import type { QuestSeriesView } from '@/utils/questSeries'

const props = defineProps<{
  view: QuestSeriesView | undefined
  loading: boolean
  stale: boolean
  opening: boolean
  premiumType?: number | null
}>()
defineEmits<{
  close: []
  closeAutoFocus: [event: Event]
  locate: [id: string]
  discord: []
  refresh: []
}>()
const { t } = useI18n()
const states = { claimed: Check, complete: Check, unstarted: Circle, unknown: CircleHelp, expired: Clock, underway: ArrowDownRight }
const rewards = computed(() => props.view?.series.rewards.map(reward =>
  formatQuestReward(reward, props.view?.series.reward_status, props.premiumType)) ?? [])
</script>

<template>
  <Dialog :open="!!view" @update:open="open => { if (!open) $emit('close') }">
    <DialogContent
      portal-to="#app-workspace"
      overlay-class="absolute motion-reduce:animate-none!"
      class="absolute inset-y-3 left-auto right-0 flex w-[calc(100%_-_0.75rem)] max-w-[30rem] translate-x-0 translate-y-0 flex-col gap-0 overflow-hidden rounded-l-2xl border-y border-l border-r-0 p-0 transition-transform duration-700 ease-[cubic-bezier(0.22,1,0.36,1)] data-[state=closed]:translate-x-full data-[state=open]:animate-none! data-[state=closed]:animate-none! motion-reduce:transition-none"
      @close-auto-focus="$emit('closeAutoFocus', $event)"
    >
      <template v-if="view">
        <header class="shrink-0 border-b bg-secondary/35 p-5 pr-12 sm:p-6 sm:pr-12">
          <DialogTitle class="break-words text-xl">{{ view.series.title }}</DialogTitle>
          <DialogDescription class="mt-1 tabular-nums">
            {{ t('quest_series.progress', { done: view.completed, total: view.members.length }) }}
          </DialogDescription>
        </header>

        <div class="min-h-0 flex-1 overflow-y-auto overscroll-contain px-5 sm:px-6">
          <section class="flex items-center gap-4 border-b py-4">
            <QuestSeriesArtwork :asset="rewards[0]?.asset" :quest-id="view.series.id" class="size-14 rounded-xl" />
            <div class="min-w-0">
              <h3 class="text-xs font-medium text-muted-foreground">{{ t('quest_series.bonus_reward') }}</h3>
              <p v-for="reward in rewards" :key="reward.skuId + reward.type" class="break-words text-sm font-medium">
                {{ reward.amountText }}
              </p>
              <p class="mt-1 text-xs text-primary" role="status">
                {{ t('quest_series.' + (stale ? 'stale' : view.rewardState)) }}
              </p>
            </div>
          </section>
          <ol class="divide-y divide-border/70 py-1">
            <li v-for="member in view.members" :key="member.id" class="flex min-w-0 items-center gap-3 py-3">
              <div
                class="grid size-8 shrink-0 place-items-center rounded-full border bg-secondary"
                :class="{
                  'border-emerald-500/40 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300': member.state === 'complete' || member.state === 'claimed',
                  'border-primary/50 bg-primary/10 text-primary': view.nextMember?.id === member.id,
                }"
              >
                <component :is="states[member.state]" aria-hidden="true" class="size-4" />
              </div>
              <div class="min-w-0 flex-1">
                <p class="break-words text-sm font-medium">{{ member.quest?.config.messages.quest_name ?? t('quest_series.unknown_member') }}</p>
                <p class="break-words text-xs text-muted-foreground">
                  {{ t('quest_series.member_' + member.state) }}
                  <template v-if="view.nextMember?.id === member.id"> · {{ t('quest_series.next') }}</template>
                  <template v-if="member.quest">
                    <template v-for="reward in getQuestRewardViews(member.quest, premiumType)" :key="reward.skuId + reward.type">
                      · {{ reward.amountText }}
                    </template>
                  </template>
                </p>
              </div>
              <Button
                v-if="member.quest"
                size="sm"
                :variant="view.nextMember?.id === member.id ? 'secondary' : 'ghost'"
                :aria-label="t('quest_series.locate_named', { name: member.quest.config.messages.quest_name })"
                @click="$emit('locate', member.id)"
              >
                {{ t('quest_series.locate') }}
                <ChevronRight aria-hidden="true" class="ml-1 size-3" />
              </Button>
            </li>
          </ol>
        </div>
        <footer class="flex shrink-0 flex-wrap justify-end gap-2 border-t p-4">
          <Button variant="outline" :disabled="loading" @click="$emit('refresh')">
            <RefreshCw aria-hidden="true" class="mr-1 size-4" :class="{ 'motion-safe:animate-spin': loading }" />
            {{ t('general.refresh') }}
          </Button>
          <Button v-if="view.rewardState === 'claimable' || view.rewardState === 'confirming'" :disabled="opening" @click="$emit('discord')">
            {{ t(view.rewardState === 'claimable' && !stale ? 'quest_series.claim_in_discord' : 'quest_series.view_in_discord') }}
            <ArrowUpRight aria-hidden="true" class="ml-1 size-4" />
          </Button>
        </footer>
      </template>
    </DialogContent>
  </Dialog>
</template>
