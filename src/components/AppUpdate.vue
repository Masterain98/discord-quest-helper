<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { Download, ExternalLink, LoaderCircle } from 'lucide-vue-next'
import { useI18n } from 'vue-i18n'
import { isTauri } from '@tauri-apps/api/core'
import { open } from '@tauri-apps/plugin-shell'
import MarkdownIt from 'markdown-it'
import AppUpdateActions from '@/components/AppUpdateActions.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle, DialogTrigger } from '@/components/ui/dialog'
import { useVersionStore } from '@/stores/version'

defineProps<{ titlebar?: boolean }>()
const { t } = useI18n()
const version = useVersionStore()
const detailsOpen = ref(false)
const notesHeading = ref<HTMLHeadingElement | null>(null)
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
const updateTitle = computed(() => t(version.status?.ready ? 'version.ready'
  : version.hasUpdate ? 'version.update_available' : 'version.updates'))
const updateDescription = computed(() => version.latestRelease
  ? t('version.update_desc', { version: version.latestRelease.tag_name, current: version.currentVersion })
  : '')

watch(() => version.hasUpdate, available => {
  if (!available) detailsOpen.value = false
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
  <Dialog :open="detailsOpen && !version.isInstalling && version.hasUpdate" @update:open="detailsOpen = $event">
    <DialogTrigger v-if="titlebar && (version.showUpdateIndicator || detailsOpen)" as-child>
      <button type="button" class="titlebar-button" :aria-label="updateTitle" :title="updateTitle">
        <Download class="size-4 text-emerald-700 dark:text-emerald-300" aria-hidden="true" />
      </button>
    </DialogTrigger>

    <section v-if="!titlebar" class="space-y-3 rounded-xl border border-border/80 bg-card p-4 text-sm">
      <div role="status">
        <p class="font-semibold text-foreground">{{ updateTitle }}</p>
        <p v-if="updateDescription" class="text-muted-foreground">{{ updateDescription }}</p>
      </div>
      <AppUpdateActions @open-release="openPage($event, version.releasePage)">
        <DialogTrigger v-if="version.latestRelease" as-child>
          <Button variant="outline" size="sm">{{ t('version.release_notes') }}</Button>
        </DialogTrigger>
        <Button variant="ghost" size="sm" :disabled="version.busy" @click="version.checkForUpdate()">
          <LoaderCircle v-if="version.isChecking" class="size-4 animate-spin" />
          {{ t('version.check_now') }}
        </Button>
      </AppUpdateActions>
    </section>

    <DialogContent class="max-h-[85vh] grid-rows-[auto_minmax(0,1fr)_auto] sm:max-w-2xl"
      @open-auto-focus.prevent="notesHeading?.focus()"
      @close-auto-focus="version.isInstalling && $event.preventDefault()">
      <DialogHeader class="pr-6">
        <DialogTitle>{{ updateTitle }}</DialogTitle>
        <DialogDescription>{{ updateDescription }}</DialogDescription>
      </DialogHeader>
      <div class="min-h-0 overflow-y-auto overscroll-contain break-words pr-3 text-sm">
        <h2 ref="notesHeading" tabindex="-1" class="font-semibold">{{ t('version.release_notes') }}</h2>
        <p v-if="version.latestRelease?.name" class="mt-1 text-muted-foreground">{{ version.latestRelease.name }}</p>
        <div v-if="notes" class="release-notes" @click="openNotesLink" v-html="notes" />
        <p v-else class="mt-2 text-muted-foreground">{{ t('version.empty_notes') }}</p>
      </div>
      <AppUpdateActions class="border-t border-border/80 pt-4" @open-release="openPage($event, version.releasePage)">
        <Button v-if="version.status?.can_download && !version.updateError" as="a" variant="outline" size="sm" class="gap-1.5"
          :href="version.releasePage" target="_blank" rel="noopener noreferrer" @click="openPage($event, version.releasePage)">
          <ExternalLink class="size-4" />{{ t('version.github_release') }}
        </Button>
      </AppUpdateActions>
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
