import { describe, expect, it } from 'vitest'
import {
  simulationClientFamilyForQuestMode,
  showsPhoenixVersionControl,
} from './questModeSelection'

describe('quest mode selection relationships', () => {
  it('maps process simulation to Electron and Phoenix mode to Phoenix', () => {
    expect(simulationClientFamilyForQuestMode('simulate')).toBe('electron')
    expect(simulationClientFamilyForQuestMode('phoenix')).toBe('phoenix')
  })

  it('does not attach a simulation family to CDP or legacy heartbeat modes', () => {
    expect(simulationClientFamilyForQuestMode('cdp')).toBeNull()
    expect(simulationClientFamilyForQuestMode('heartbeat')).toBeNull()
  })

  it('shows the version control only for Phoenix mode', () => {
    expect(showsPhoenixVersionControl('phoenix')).toBe(true)
    expect(showsPhoenixVersionControl('simulate')).toBe(false)
    expect(showsPhoenixVersionControl('cdp')).toBe(false)
    expect(showsPhoenixVersionControl('heartbeat')).toBe(false)
  })
})
