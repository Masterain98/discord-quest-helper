import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { useVersionStore } from './version'

const mocks = vi.hoisted(() => ({
    invoke: vi.fn(),
    isTauri: vi.fn(() => true),
    listen: vi.fn(),
    pauseQueueForUpdate: vi.fn(),
}))
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke, isTauri: mocks.isTauri }))
vi.mock('@tauri-apps/api/event', () => ({ listen: mocks.listen }))
vi.mock('@/stores/quests', () => ({
    useQuestsStore: () => ({ pauseQueueForUpdate: mocks.pauseQueueForUpdate }),
}))

function status(overrides: Record<string, unknown> = {}) {
    return {
        current_version: '0.12.1',
        release: { tag_name: '0.13.0', body: '## Changes' },
        page: 'https://github.com/Masterain98/discord-quest-helper/releases/tag/0.13.0',
        size: 100,
        can_download: true,
        ready: false,
        auto_download: true,
        metered: false,
        error: null,
        ...overrides,
    }
}

describe('application updates', () => {
    beforeEach(() => {
        vi.clearAllMocks()
        mocks.invoke.mockReset()
        mocks.isTauri.mockReturnValue(true)
        mocks.listen.mockResolvedValue(vi.fn())
        vi.stubGlobal('localStorage', { getItem: vi.fn(() => null), setItem: vi.fn() })
        setActivePinia(createPinia())
    })

    it('prompts after the automatic download is ready', async () => {
        mocks.invoke.mockResolvedValueOnce(status()).mockResolvedValueOnce(status({ ready: true, auto_download: false }))
        const store = useVersionStore()
        await store.checkForUpdate()
        expect(mocks.invoke).toHaveBeenNthCalledWith(2, 'download_app_update', { version: '0.13.0', manual: false })
        expect(store.status?.ready).toBe(true)
        expect(store.showBanner).toBe(true)
        expect(store.latestRelease?.body).toBe('## Changes')
    })

    it('waits for manual download on a metered connection', async () => {
        mocks.invoke
            .mockResolvedValueOnce(status({ auto_download: false, metered: true }))
            .mockResolvedValueOnce(status({ ready: true }))
        const store = useVersionStore()
        await store.checkForUpdate()
        expect(store.showBanner).toBe(true)
        expect(mocks.invoke).toHaveBeenCalledTimes(1)
        await store.download()
        expect(mocks.invoke).toHaveBeenLastCalledWith('download_app_update', { version: '0.13.0', manual: true })
    })

    it('keeps a verified package available after a cleanup error', async () => {
        mocks.invoke
            .mockResolvedValueOnce(status({ ready: true, auto_download: false, error: 'connection_error' }))
            .mockRejectedValueOnce('cleanup')
        const store = useVersionStore()
        await store.checkForUpdate()
        await store.install()
        expect(mocks.pauseQueueForUpdate).toHaveBeenCalledOnce()
        expect(store.isInstalling).toBe(false)
        expect(store.status?.ready).toBe(true)
        expect(store.updateError).toBe('cleanup')
    })

    it('leaves the release link available when the package needs a manual update', async () => {
        mocks.invoke.mockResolvedValueOnce(status({ can_download: false, auto_download: false }))
        const store = useVersionStore()
        await store.checkForUpdate()
        expect(mocks.invoke).toHaveBeenCalledTimes(1)
        expect(store.showBanner).toBe(true)
        expect(store.releasePage).toContain('/releases/tag/0.13.0')
    })
})
