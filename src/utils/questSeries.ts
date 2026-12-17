import type { Quest, QuestSeries } from '@/api/tauri'
import type { AdvancedQuestFilters, QuestViewPreset } from '@/composables/useHomeQuestState'
import { questIsExpired } from './questGroups'
import { isCollectibleReward, isOrbReward } from './questRewards'
import { getQuestKind } from './questTasks'
import { questAssetUrl } from './globalQuests'

export function seriesAsset(asset: string | null | undefined, id: string): string | null {
  const url = questAssetUrl(asset, id)
  if (!url) return null
  const parsed = new URL(url)
  if (parsed.username || parsed.password || parsed.port || parsed.hash) return null
  return url
}

export function isSeriesVideo(asset: string): boolean {
  return /\.(mp4|webm)$/i.test(new URL(asset).pathname)
}

type MemberState = 'unknown' | 'claimed' | 'complete' | 'expired' | 'underway' | 'unstarted'
type RewardState = 'claimed' | 'expired' | 'claimable' | 'confirming' | 'locked'

export interface SeriesMember {
  id: string
  quest: Quest | undefined
  state: MemberState
}

export interface QuestSeriesView {
  series: QuestSeries
  members: SeriesMember[]
  completed: number
  nextMember: SeriesMember | undefined
  rewardState: RewardState
}

function memberState(quest: Quest | undefined, now: number): MemberState {
  if (!quest) return 'unknown'
  if (quest.user_status?.claimed_at) return 'claimed'
  if (quest.user_status?.completed_at) return 'complete'
  if (questIsExpired(quest, now)) return 'expired'
  return quest.user_status?.enrolled_at ? 'underway' : 'unstarted'
}

export function buildQuestSeriesView(
  series: QuestSeries,
  quests: ReadonlyMap<string, Quest>,
  now = Date.now(),
): QuestSeriesView {
  const members = series.member_ids.map(id => {
    const quest = quests.get(id)
    return { id, quest, state: memberState(quest, now) }
  })
  const completed = members.filter(member => member.state === 'complete' || member.state === 'claimed').length
  const nextMember = members.find(member => member.state === 'underway')
    ?? members.find(member => member.state === 'unstarted')
  const { reward_status: status, expires_at: expires } = series
  let rewardState: RewardState = 'locked'
  if (status?.claimed_at) rewardState = 'claimed'
  else if (expires && Date.parse(expires) <= now) rewardState = 'expired'
  else if (status?.completed_at) rewardState = 'claimable'
  else if (completed === members.length) rewardState = 'confirming'
  return { series, members, completed, nextMember, rewardState }
}

export function seriesInPreset(view: QuestSeriesView, preset: QuestViewPreset, includeExpired: boolean): boolean {
  switch (preset) {
    case 'recommended': return view.rewardState !== 'claimed' && view.rewardState !== 'expired'
    case 'ready_to_claim': return view.rewardState === 'claimable'
    case 'completed': return view.rewardState === 'claimed'
    case 'all': return view.rewardState !== 'expired' || includeExpired
    default: return false
  }
}

export function seriesMatchesFilters(view: QuestSeriesView, filters: AdvancedQuestFilters): boolean {
  const { series, members } = view
  const query = filters.query.trim().toLowerCase()
  if (query && ![
    series.title,
    ...series.rewards.map(reward => reward.messages.name),
    ...members.flatMap(({ quest }) => [quest?.config.messages.quest_name, quest?.config.messages.game_title]),
  ].some(name => name?.toLowerCase().includes(query))) return false

  const { types, rewards } = filters
  if ((types.video || types.play || types.activity) && !members.some(({ quest }) => {
    if (!quest) return false
    const kind = getQuestKind(quest)
    return kind === 'stream' ? types.play : types[kind]
  })) return false

  return !(rewards.orbs || rewards.avatarDecoration || rewards.ingame) || series.rewards.some(reward => {
    if (isOrbReward(reward)) return rewards.orbs
    if (isCollectibleReward(reward)) return rewards.avatarDecoration
    return rewards.ingame
  })
}
