import type { SimulationClientFamily } from '@/api/tauri'

export const DEFAULT_SIMULATION_CLIENT_FAMILY: SimulationClientFamily = 'electron'
export const SIMULATION_CLIENT_FAMILIES: readonly SimulationClientFamily[] = ['electron', 'phoenix']

export function simulationClientFamilyIndexForKey(
  index: number,
  key: string,
  familyCount = SIMULATION_CLIENT_FAMILIES.length,
): number | null {
  if (familyCount < 1 || index < 0 || index >= familyCount) return null
  if (key === 'Home') return 0
  if (key === 'End') return familyCount - 1
  if (key === 'ArrowRight' || key === 'ArrowDown') return (index + 1) % familyCount
  if (key === 'ArrowLeft' || key === 'ArrowUp') return (index - 1 + familyCount) % familyCount
  if (key === 'Enter' || key === ' ') return index
  return null
}

export function simulationClientFamilyTabIndex(
  selected: SimulationClientFamily,
  family: SimulationClientFamily,
): 0 | -1 {
  return selected === family ? 0 : -1
}

export function simulationClientFamilyIsChecked(
  selected: SimulationClientFamily,
  family: SimulationClientFamily,
): boolean {
  return selected === family
}
