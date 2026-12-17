import { computed, ref, watchEffect } from 'vue'
import type { Quest, QuestSeries } from '@/api/tauri'
import { buildQuestSeriesView } from '@/utils/questSeries'

export function useQuestSeriesViews(store: { quests: Quest[], questSeries: QuestSeries[] }) {
  const tick = ref(0)
  const views = computed(() => {
    // Re-read the clock on data changes as well as scheduled expirations.
    void tick.value
    const now = Date.now()
    const byId = new Map(store.quests.map(quest => [quest.id, quest]))
    return store.questSeries.map(series => buildQuestSeriesView(series, byId, now))
  })

  watchEffect(onCleanup => {
    let next = Infinity
    for (const { series, members, rewardState } of views.value) {
      if (series.expires_at && rewardState !== 'expired' && rewardState !== 'claimed') {
        const expiry = Date.parse(series.expires_at)
        if (expiry < next) next = expiry
      }
      for (const { quest, state } of members) {
        if (!quest?.config.expires_at || (state !== 'unstarted' && state !== 'underway')) continue
        // questIsExpired uses a strict comparison, unlike series expiry.
        const expiry = Date.parse(quest.config.expires_at) + 1
        if (expiry < next) next = expiry
      }
    }
    if (!Number.isFinite(next)) return
    const delay = Math.min(Math.max(0, next - Date.now()), 2_147_483_647)
    const timer = setTimeout(() => { tick.value++ }, delay)
    onCleanup(() => clearTimeout(timer))
  })
  return views
}
