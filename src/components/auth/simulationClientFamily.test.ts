import { describe, expect, it } from 'vitest'
import {
  DEFAULT_SIMULATION_CLIENT_FAMILY,
  SIMULATION_CLIENT_FAMILIES,
  simulationClientFamilyIndexForKey,
  simulationClientFamilyIsChecked,
  simulationClientFamilyTabIndex,
} from './simulationClientFamily'

describe('simulation client family radio group', () => {
  it('defaults to Electron', () => {
    expect(DEFAULT_SIMULATION_CLIENT_FAMILY).toBe('electron')
    expect(SIMULATION_CLIENT_FAMILIES).toEqual(['electron', 'phoenix'])
    expect(simulationClientFamilyTabIndex(DEFAULT_SIMULATION_CLIENT_FAMILY, 'electron')).toBe(0)
    expect(simulationClientFamilyTabIndex(DEFAULT_SIMULATION_CLIENT_FAMILY, 'phoenix')).toBe(-1)
  })

  it('selects Phoenix when its card is activated', () => {
    const selected = 'phoenix' as const

    expect(simulationClientFamilyIsChecked(selected, 'phoenix')).toBe(true)
    expect(simulationClientFamilyIsChecked(selected, 'electron')).toBe(false)
    expect(simulationClientFamilyTabIndex(selected, 'phoenix')).toBe(0)
  })

  it('keeps one roving tab stop after selecting Phoenix', () => {
    expect(simulationClientFamilyTabIndex('phoenix', 'electron')).toBe(-1)
    expect(simulationClientFamilyTabIndex('phoenix', 'phoenix')).toBe(0)
    expect(simulationClientFamilyIsChecked('phoenix', 'electron')).toBe(false)
    expect(simulationClientFamilyIsChecked('phoenix', 'phoenix')).toBe(true)
  })

  it('keeps the compact selector to two accessible family controls', () => {
    expect(SIMULATION_CLIENT_FAMILIES).toHaveLength(2)
    for (const selected of SIMULATION_CLIENT_FAMILIES) {
      const tabStops = SIMULATION_CLIENT_FAMILIES.filter(family => (
        simulationClientFamilyTabIndex(selected, family) === 0
      ))
      expect(tabStops).toEqual([selected])
    }
  })

  it('supports radio keyboard navigation and activation', () => {
    expect(simulationClientFamilyIndexForKey(0, 'ArrowRight')).toBe(1)
    expect(simulationClientFamilyIndexForKey(1, 'ArrowLeft')).toBe(0)
    expect(simulationClientFamilyIndexForKey(1, 'ArrowDown')).toBe(0)
    expect(simulationClientFamilyIndexForKey(0, 'Home')).toBe(0)
    expect(simulationClientFamilyIndexForKey(0, 'End')).toBe(1)
    expect(simulationClientFamilyIndexForKey(1, 'Enter')).toBe(1)
    expect(simulationClientFamilyIndexForKey(1, ' ')).toBe(1)
    expect(simulationClientFamilyIndexForKey(0, 'Tab')).toBeNull()
    expect(simulationClientFamilyIndexForKey(-1, 'ArrowRight')).toBeNull()
    expect(simulationClientFamilyIndexForKey(0, 'ArrowRight', 0)).toBeNull()
  })
})
