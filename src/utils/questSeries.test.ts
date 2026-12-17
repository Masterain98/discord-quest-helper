import { expect, it, vi } from 'vitest'
import { effectScope, nextTick, reactive } from 'vue'
import { useQuestSeriesViews } from '@/composables/useQuestSeriesViews'
import type { Quest, QuestSeries } from '@/api/tauri'
import { emptyAdvancedQuestFilters } from '@/composables/useHomeQuestState'
import { buildQuestSeriesView, isSeriesVideo, seriesAsset, seriesInPreset, seriesMatchesFilters } from './questSeries'

const ids = [
  '1578127589820731623', '1578449295651119105', '1578267531171467429',
  '1579519368201638119', '1554268980267589724',
]
const names = [
  'TTK Testing', 'Marvel Rivals New Vanguard Dracula', 'Where Winds Meet Anniversary',
  'Old School Runescape', 'Dune: Part Three',
]
const series: QuestSeries = {
  id: '1577429216864112781',
  title: 'The Game Awards',
  member_ids: ids,
  hero_asset: null,
  expires_at: '2026-12-29T01:00:00Z',
  rewards: [{ type: 3, sku_id: '1578142121570074725', messages: { name: 'The Game Awards Statue' } }],
  reward_status: null,
}
const now = Date.parse('2026-12-11T00:00:00Z')
const done = { completed_at: '2026-12-10T00:00:00Z' }
const claimed = { ...done, claimed_at: '2026-12-10T01:00:00Z' }

it('expires members and rewards while idle and cancels obsolete timers', async () => {
  vi.useFakeTimers()
  vi.setSystemTime(now)
  const scope = effectScope()
  try {
    const store = reactive({
      quests: [{
        id: ids[0], user_status: null,
        config: { messages: { quest_name: names[0] }, expires_at: new Date(now + 1000).toISOString() },
      }],
      questSeries: [{ ...series, reward_status: done, expires_at: new Date(now + 2000).toISOString() }],
    })
    const views = scope.run(() => useQuestSeriesViews(store))!
    expect(views.value[0].rewardState).toBe('claimable')
    await vi.advanceTimersByTimeAsync(1000)
    expect(views.value[0].members[0].state).toBe('unstarted')
    await vi.advanceTimersByTimeAsync(1)
    expect(views.value[0].members[0].state).toBe('expired')
    await vi.advanceTimersByTimeAsync(999)
    expect(views.value[0].rewardState).toBe('expired')
    expect(seriesInPreset(views.value[0], 'ready_to_claim', false)).toBe(false)
    expect(vi.getTimerCount()).toBe(0)
    store.questSeries[0].expires_at = new Date(now + 3_000_000_000).toISOString()
    await nextTick()
    expect(vi.getTimerCount()).toBe(1)
    store.questSeries = []
    await nextTick()
    expect(vi.getTimerCount()).toBe(0)
  } finally {
    scope.stop()
    vi.useRealTimers()
  }
})

it('resolves the campaign artwork and allows the reward video through the Discord CDN', () => {
  const hero = seriesAsset('quests/1574575371079385230/banner.jpg', series.id)
  const reward = seriesAsset('quests/1577429216864112781/decoration.mp4', series.id)
  expect(hero).toBe('https://cdn.discordapp.com/quests/1574575371079385230/banner.jpg')
  expect(isSeriesVideo(hero!)).toBe(false)
  expect(isSeriesVideo(reward!)).toBe(true)
  expect(seriesAsset('https://user@cdn.discordapp.com/a.png', series.id)).toBeNull()
})

function account(status: Quest['user_status']) {
  return new Map(ids.map((id, index) => [id, {
    id, config: { messages: { quest_name: names[index] } }, user_status: status,
  } satisfies Quest]))
}

it('matches both observed account states and delegates bonus eligibility to Discord', () => {
  const initial = buildQuestSeriesView(series, account(null), now)
  expect(initial.members.map(member => member.state)).toEqual(Array(5).fill('unstarted'))
  expect(initial.completed).toBe(0)
  expect(initial.nextMember?.id).toBe(ids[0])
  expect(initial.rewardState).toBe('locked')
  const pending = buildQuestSeriesView(series, account(claimed), now)
  expect(pending.completed).toBe(5)
  expect(pending.rewardState).toBe('confirming')
  expect(seriesInPreset(pending, 'ready_to_claim', false)).toBe(false)
  const ready = buildQuestSeriesView({ ...series, reward_status: done }, account(claimed), now)
  expect(ready.rewardState).toBe('claimable')
  expect(seriesInPreset(ready, 'ready_to_claim', false)).toBe(true)
  const received = buildQuestSeriesView({ ...series, reward_status: claimed }, account(claimed), now)
  expect(received.rewardState).toBe('claimed')
  expect(seriesInPreset(received, 'completed', false)).toBe(true)
})

it('preserves missing member positions, handles duplicates by ID, and searches the full membership', () => {
  const quests = account(done)
  const removed = quests.get(ids[3])!
  quests.delete(ids[3])
  quests.set('1579504872821362799', { ...removed, id: '1579504872821362799' })
  quests.get(ids[4])!.user_status = { enrolled_at: '2026-12-10T00:00:00Z' }
  const view = buildQuestSeriesView(series, quests, now)
  expect(view.members.map(member => member.state)).toEqual(['complete', 'complete', 'complete', 'unknown', 'underway'])
  expect(view.completed).toBe(3)
  expect(view.nextMember?.id).toBe(ids[4])
  const filters = emptyAdvancedQuestFilters()
  filters.query = 'dune'
  filters.rewards.avatarDecoration = true
  expect(seriesMatchesFilters(view, filters)).toBe(true)
  filters.rewards.avatarDecoration = false
  filters.rewards.orbs = true
  expect(seriesMatchesFilters(view, filters)).toBe(false)
  const expired = buildQuestSeriesView(series, quests, Date.parse('2026-12-30T00:00:00Z'))
  expect(seriesInPreset(expired, 'all', false)).toBe(false)
  expect(seriesInPreset(expired, 'all', true)).toBe(true)
})
