<script setup lang="ts">
import { computed } from 'vue'
import { ExternalLink } from 'lucide-vue-next'
import { useI18n } from 'vue-i18n'
import { Button } from '@/components/ui/button'
import { useVersionStore } from '@/stores/version'

defineEmits<{ openRelease: [event: MouseEvent] }>()
const { t, locale } = useI18n()
const version = useVersionStore()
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
</script>

<template>
  <div class="space-y-3 text-sm">
    <p v-if="version.status?.ready" class="text-muted-foreground">
      {{ t('version.restart_install_desc') }}
    </p>
    <p v-else-if="version.status?.metered && !version.isDownloading" class="text-muted-foreground">
      {{ t('version.metered') }}
    </p>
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
      <Button v-if="version.latestRelease && (!version.status?.can_download || version.updateError)" as="a"
        :href="version.releasePage" variant="outline" size="sm" class="gap-1.5" target="_blank" rel="noopener noreferrer"
        @click="$emit('openRelease', $event)">
        <ExternalLink class="size-4" />{{ t('version.download') }}
      </Button>
      <slot />
    </div>
  </div>
</template>
