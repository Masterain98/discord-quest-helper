<script setup lang="ts">
import { computed, ref } from 'vue'
import { ArrowUpCircle, ExternalLink, LoaderCircle, X } from 'lucide-vue-next'
import { useI18n } from 'vue-i18n'
import { isTauri } from '@tauri-apps/api/core'
import { open } from '@tauri-apps/plugin-shell'
import MarkdownIt from 'markdown-it'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { useVersionStore } from '@/stores/version'

defineProps<{ banner?: boolean }>()
const { t, locale } = useI18n()
const version = useVersionStore()
const notesOpen = ref(false)
const markdown = new MarkdownIt({ html: false })
markdown.validateLink = (url) => {
  try { return new URL(url).protocol === 'https:' } catch { return false }
}
markdown.renderer.rules.image = (tokens, index) => markdown.utils.escapeHtml(tokens[index].content)
markdown.renderer.rules.link_open = (tokens, index, options, _env, renderer) => {
  tokens[index].attrSet('target', '_blank')
  tokens[index].attrSet('rel', 'noopener noreferrer')
  return renderer.renderToken(tokens, index, options)
}

const notes = computed(() => markdown.render(version.latestRelease?.body ?? ''))
const size = computed(() => version.status?.size
  ? new Intl.NumberFormat(locale.value, { style: 'unit', unit: 'megabyte', maximumFractionDigits: 1 })
    .format(version.status.size / 1_000_000)
  : '')
const error = computed(() => {
  if (!version.updateError) return version.checkError ? t('version.check_failed') : ''
  if (version.updateError === 'cleanup') return t('version.cleanup_failed')
  if (version.updateError === 'signature' || version.updateError === 'invalid_package') return t('version.verify_failed')
  if (version.updateError === 'install' || version.updateError === 'portable_install') return t('version.install_failed')
  return t('version.download_failed')
})

function openPage(event: MouseEvent, url: string) {
  if (!isTauri()) return
  event.preventDefault()
  void open(url).catch(console.error)
}

function openNotesLink(event: MouseEvent) {
  const link = (event.target as HTMLElement).closest<HTMLAnchorElement>('a')
  if (link && markdown.validateLink(link.href)) openPage(event, link.href)
}
</script>

<template>
  <section
    v-if="!banner || version.showBanner"
    class="space-y-3 rounded-xl border p-4 text-sm"
    :class="banner ? 'mb-6 shrink-0 border-primary/30 bg-primary/10' : 'border-border/80 bg-card'"
  >
    <div class="flex items-start justify-between gap-3">
      <div class="flex min-w-0 items-start gap-3" role="status">
        <ArrowUpCircle v-if="banner" class="mt-0.5 size-5 shrink-0 text-primary" aria-hidden="true" />
        <div>
          <p class="font-semibold text-foreground">
            {{ version.status?.ready ? t('version.ready') : version.hasUpdate ? t('version.update_available') : t('version.updates') }}
          </p>
          <p v-if="version.latestRelease" class="text-muted-foreground">
            {{ t('version.update_desc', { version: version.latestRelease.tag_name, current: version.currentVersion }) }}
          </p>
          <p v-if="version.status?.metered && !version.status.ready && !version.isDownloading" class="text-muted-foreground">
            {{ t('version.metered') }}
          </p>
          <p v-if="version.status?.ready" class="text-muted-foreground">
            {{ t('version.restart_install_desc') }}
          </p>
        </div>
      </div>
      <Button v-if="banner" variant="ghost" size="icon" class="size-8 shrink-0" :aria-label="t('version.later')" @click="version.dismiss()">
        <X class="size-4" />
      </Button>
    </div>

    <p v-if="error" role="status" class="text-destructive">{{ error }}</p>
    <div v-if="version.isDownloading" class="space-y-1.5">
      <label class="flex justify-between gap-2 text-muted-foreground">
        {{ t('version.downloading') }}
        <span class="tabular-nums">{{ Math.floor(version.progress) }}%</span>
      </label>
      <progress :aria-label="t('version.downloading')" class="h-2 w-full accent-primary" max="100" :value="version.progress" />
    </div>

    <div class="flex flex-wrap gap-2">
      <Button v-if="version.status?.ready" size="sm" :disabled="version.busy" @click="version.install()">
        {{ t('version.restart_install') }}
      </Button>
      <Button v-else-if="version.status?.can_download && !version.isDownloading" size="sm" :disabled="version.busy" @click="version.download()">
        {{ size ? t('version.download_size', { size }) : t('version.download_update') }}
      </Button>
      <Button v-if="version.latestRelease" variant="outline" size="sm" @click="notesOpen = true">
        {{ t('version.release_notes') }}
      </Button>
      <Button v-if="version.latestRelease && (!version.status?.can_download || version.updateError)" as="a"
        :href="version.releasePage" variant="outline" size="sm" target="_blank" rel="noopener noreferrer"
        @click="openPage($event, version.releasePage)">
        <ExternalLink class="size-4" />{{ t('version.download') }}
      </Button>
      <Button v-if="!banner" variant="ghost" size="sm" :disabled="version.busy" @click="version.checkForUpdate()">
        <LoaderCircle v-if="version.isChecking" class="size-4 animate-spin" />
        {{ t('version.check_now') }}
      </Button>
    </div>
  </section>

  <Dialog v-model:open="notesOpen">
    <DialogContent class="max-h-[85vh] grid-rows-[auto_minmax(0,1fr)_auto] sm:max-w-2xl">
      <DialogHeader>
        <DialogTitle>{{ t('version.release_notes') }} · {{ version.latestRelease?.tag_name }}</DialogTitle>
        <DialogDescription>{{ version.latestRelease?.name || t('version.github_release') }}</DialogDescription>
      </DialogHeader>
      <div v-if="notes" class="release-notes min-h-0 overflow-y-auto break-words pr-3 text-sm" @click="openNotesLink" v-html="notes" />
      <p v-else class="text-sm text-muted-foreground">{{ t('version.empty_notes') }}</p>
      <Button as="a" variant="outline" size="sm" class="justify-self-start" :href="version.releasePage"
        target="_blank" rel="noopener noreferrer" @click="openPage($event, version.releasePage)">
        <ExternalLink class="size-4" />{{ t('version.github_release') }}
      </Button>
    </DialogContent>
  </Dialog>
</template>

<style scoped>
.release-notes :deep(h1),
.release-notes :deep(h2),
.release-notes :deep(h3),
.release-notes :deep(h4) { margin-block: 0.8em 0.3em; font-weight: 600; }
.release-notes :deep(p),
.release-notes :deep(ul),
.release-notes :deep(ol),
.release-notes :deep(pre) { margin-block: 0.5em; }
.release-notes :deep(ul) { list-style: disc; padding-inline-start: 1.5em; }
.release-notes :deep(ol) { list-style: decimal; padding-inline-start: 1.5em; }
.release-notes :deep(a) { color: var(--primary); text-decoration: underline; }
.release-notes :deep(pre) { overflow-x: auto; background: var(--muted); padding: 0.6em; }
</style>
