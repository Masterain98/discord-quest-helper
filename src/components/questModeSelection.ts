import type { GameQuestMode, SimulationClientFamily } from '@/api/tauri'

export function simulationClientFamilyForQuestMode(
  mode: GameQuestMode,
): SimulationClientFamily | null {
  if (mode === 'simulate') return 'electron'
  if (mode === 'phoenix') return 'phoenix'
  return null
}

export function showsPhoenixVersionControl(mode: GameQuestMode): boolean {
  return mode === 'phoenix'
}
