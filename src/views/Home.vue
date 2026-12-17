<template>
  <div class="home-view fade-in">
    <div class="space-y-6">
      <div class="space-y-6">
        <div class="flex min-w-0 items-center justify-between gap-4">
          <div class="min-w-0 space-y-2">
            <h2 class="ui-page-heading text-2xl font-semibold select-none">{{ t('home.dashboard_title') }}</h2>
            <p class="text-sm text-muted-foreground text-pretty">{{ t('home.dashboard_desc') }}</p>
          </div>

        </div>

        <QuestViewTabs
          :selected="selectedPreset"
          :counts="viewCounts"
          @update:selected="selectPreset"
        />

        <QuestListHeader
          v-model:query="searchQuery"
          :active-filter-count="activeFilterCount"
          :show-filters="showFilters"
          :loading="questsStore.loading || questsStore.refreshing || questsStore.seriesLoading"
          :refresh-disabled="questsStore.loading || questsStore.refreshing || questsStore.seriesLoading || !authStore.user || isBatchAccepting"
          :batch-disabled="isBatchAccepting || startingQuestId !== null || questsStore.isQueueRunning || gameIdleStore.isActive"
          :accept-count="unenrolledCount"
          :complete-all-count="enrolledAllCount"
          :video-count="enrolledVideoCount"
          :game-count="enrolledGameCount"
          @toggle-filters="showFilters = !showFilters"
          @refresh="refreshQuests"
          @accept-all="handleAcceptAll"
          @complete-all="handleCompleteAllTasks"
          @complete-video="handleCompleteAllVideo"
          @complete-game="handleCompleteAllGame"
        />

        <Card v-if="showFilters" class="animate-in slide-in-from-top-2 duration-200">
          <CardHeader class="pb-3">
            <div class="flex justify-between items-center gap-3">
              <CardTitle class="text-base">{{ t('home.advanced_filters') }}</CardTitle>
              <Button
                variant="ghost"
                size="sm"
                @click="clearFilters"
                :disabled="!hasActiveFilters"
                class="h-8 text-xs text-muted-foreground hover:text-foreground"
              >
                {{ t('home.reset_advanced_filters') }}
              </Button>
            </div>
          </CardHeader>
          <CardContent class="space-y-5">
            <div class="grid gap-6 md:grid-cols-2">
              <div class="space-y-3">
                <h4 class="text-sm font-medium text-muted-foreground">{{ t('filter.type') }}</h4>
                <div class="flex flex-wrap gap-2">
                  <button
                    @click="advancedFilters.types.video = !advancedFilters.types.video"
                    :class="cn(
                      'inline-flex items-center gap-1.5 rounded-md border px-3 py-1.5 text-sm font-medium transition-colors',
                      advancedFilters.types.video
                        ? 'border-primary bg-primary/10 text-primary'
                        : 'border-border bg-background hover:bg-accent hover:text-accent-foreground'
                    )"
                  >
                    🎬 {{ t('filter.video') }}
                  </button>
                  <button
                    @click="advancedFilters.types.play = !advancedFilters.types.play"
                    :class="cn(
                      'inline-flex items-center gap-1.5 rounded-md border px-3 py-1.5 text-sm font-medium transition-colors',
                      advancedFilters.types.play
                        ? 'border-primary bg-primary/10 text-primary'
                        : 'border-border bg-background hover:bg-accent hover:text-accent-foreground'
                    )"
                  >
                    🎮 {{ t('filter.play') }}
                  </button>
                  <button
                    @click="advancedFilters.types.activity = !advancedFilters.types.activity"
                    :class="cn(
                      'inline-flex items-center gap-1.5 rounded-md border px-3 py-1.5 text-sm font-medium transition-colors',
                      advancedFilters.types.activity
                        ? 'border-primary bg-primary/10 text-primary'
                        : 'border-border bg-background hover:bg-accent hover:text-accent-foreground'
                    )"
                  >
                    🎯 {{ t('filter.activity') }}
                  </button>
                </div>
              </div>

              <div class="space-y-3">
                <h4 class="text-sm font-medium text-muted-foreground">{{ t('filter.reward') }}</h4>
                <div class="flex flex-wrap gap-2">
                  <button
                    @click="advancedFilters.rewards.orbs = !advancedFilters.rewards.orbs"
                    :class="cn(
                      'inline-flex items-center gap-1.5 rounded-md border px-3 py-1.5 text-sm font-medium transition-colors',
                      advancedFilters.rewards.orbs
                        ? 'border-primary bg-primary/10 text-primary'
                        : 'border-border bg-background hover:bg-accent hover:text-accent-foreground'
                    )"
                  >
                    💎 {{ t('filter.orbs') }}
                  </button>
                  <button
                    @click="advancedFilters.rewards.avatarDecoration = !advancedFilters.rewards.avatarDecoration"
                    :class="cn(
                      'inline-flex items-center gap-1.5 rounded-md border px-3 py-1.5 text-sm font-medium transition-colors',
                      advancedFilters.rewards.avatarDecoration
                        ? 'border-primary bg-primary/10 text-primary'
                        : 'border-border bg-background hover:bg-accent hover:text-accent-foreground'
                    )"
                  >
                    🌟 {{ t('filter.decoration') }}
                  </button>
                  <button
                    @click="advancedFilters.rewards.ingame = !advancedFilters.rewards.ingame"
                    :class="cn(
                      'inline-flex items-center gap-1.5 rounded-md border px-3 py-1.5 text-sm font-medium transition-colors',
                      advancedFilters.rewards.ingame
                        ? 'border-primary bg-primary/10 text-primary'
                        : 'border-border bg-background hover:bg-accent hover:text-accent-foreground'
                    )"
                  >
                    🎁 {{ t('filter.in_game') }}
                  </button>
                </div>
              </div>
            </div>

            <label class="ui-setting flex cursor-pointer items-center justify-between gap-3 rounded-xl border p-3">
              <span class="min-w-0 flex-1">
                <span class="text-sm font-medium">{{ t('home.include_expired') }}</span>
                <span id="home-include-expired-description" class="mt-1 block text-xs text-muted-foreground">
                  {{ t('home.include_expired_desc') }}
                </span>
              </span>
              <Switch
                v-model="advancedFilters.includeExpired"
                :aria-label="t('home.include_expired')"
                aria-describedby="home-include-expired-description"
              />
            </label>
          </CardContent>
        </Card>

        <div v-if="!authStore.user" class="text-center py-12">
           <p class="text-muted-foreground">{{ t('general.login_prompt') }}</p>
        </div>

        <div v-else-if="questsStore.loading && !questsStore.hasLoadedQuests && questsStore.quests.length === 0" class="text-center py-12 text-muted-foreground" role="status">
          {{ t('general.loading') }}
        </div>
        
        <template v-else>
          <p v-if="questsStore.seriesFailed && questsStore.questSeries.length === 0 && (selectedPreset === 'recommended' || selectedPreset === 'all')" class="text-xs text-muted-foreground" role="status">
            {{ t('quest_series.unavailable') }}
          </p>
          <TransitionGroup name="quest-list" tag="div" class="relative space-y-3">
            <QuestSeriesCard
              v-for="view in visibleSeries"
              :key="'series:' + view.series.id"
              :view="view"
              :stale="questsStore.seriesFailed"
              :opening="openingSeries"
              @details="openSeries(view.series.id, $event)"
              @discord="openSeriesInDiscord"
            />
            <QuestGroup
              v-for="group in displayGroups"
              :key="group.key"
              :group="group"
              :expanded="expandedGroups.has(group.key)"
              @update:expanded="setGroupExpanded(group.key, $event)"
            >
              <template #actions>
                <QuestGroupActions
                  :quests="group.quests"
                  :disabled="groupOperationBlocked || groupBusy"
                  :busy="group.quests.some(quest => groupBusyIds.has(quest.id))"
                  :execution-disabled="gameIdleStore.isActive"
                  @accept="acceptGroup(group.quests)"
                  @run="runGroup(group.quests)"
                  @stop="stopGroup(group.quests)"
                  @remove="removeGroup(group.quests)"
                />
              </template>
              <template #default="{ quest }">
                <QuestCard
                  :key="quest.id"
                  :id="'home-quest-' + quest.id"
                  tabindex="-1"
                  class="focus-visible:rounded-2xl focus-visible:outline-2 focus-visible:outline-ring"
                  :quest="quest"
                  :quest-type="getQuestType(quest)"
                  :show-developer-details="props.debugModeEnabled"
                  :busy="groupBusyIds.has(quest.id) || startingQuestId === quest.id || acceptingQuest === quest.id || acceptingAllQuestIds.has(quest.id) || claimingQuest === quest.id || (questsStore.stopping && questsStore.activeQuestId === quest.id)"
                  density="compact"
                >
                  <template #actions>
                    <Transition name="quest-action" mode="out-in">
                      <Button
                        v-if="!quest.user_status?.enrolled_at"
                        @click="acceptQuest(quest)"
                        :disabled="isBatchAccepting || acceptingQuest === quest.id || acceptingAllQuestIds.has(quest.id)"
                      >
                        <Loader2 v-if="acceptingQuest === quest.id || acceptingAllQuestIds.has(quest.id)" class="w-4 h-4 mr-2 animate-spin" />
                        {{ (acceptingQuest === quest.id || acceptingAllQuestIds.has(quest.id)) ? t('home.accepting') : t('home.accept_quest') }}
                      </Button>

                      <Button
                        v-else-if="questsStore.activeQuestId === quest.id && startingQuestId !== quest.id"
                        @click="questsStore.requestStop()"
                        variant="destructive"
                        :disabled="questsStore.stopping || isBatchAccepting"
                      >
                        <Loader2 v-if="questsStore.stopping" class="w-4 h-4 mr-2 animate-spin" />
                        {{ t('home.stop') }}
                      </Button>

                      <QuestQueueAction
                        v-else-if="getQuestType(quest) !== 'activity' && !quest.user_status?.completed_at && canStartQuest(quest) && (questsStore.questQueue.some(item => item.id === quest.id) || (questsStore.activeQuestId && questsStore.activeQuestId !== quest.id))"
                        :quest="quest"
                        :disabled="isBatchAccepting || gameIdleStore.isActive"
                      />

                      <Button
                        v-else-if="!quest.user_status?.completed_at && canStartQuest(quest)"
                        @click="startQuest(quest)"
                        variant="default"
                        :disabled="questsStore.activeQuestId !== null || startingQuestId !== null || isBatchAccepting || gameIdleStore.isActive"
                      >
                        <Loader2 v-if="startingQuestId === quest.id" class="w-4 h-4 mr-2 animate-spin" />
                        {{ getStartButtonText(quest) }}
                      </Button>

                      <div v-else-if="quest.user_status?.completed_at && !quest.user_status?.claimed_at" class="relative -mt-1 mb-1 flex flex-wrap justify-end gap-2">
                        <Button
                          v-if="claimGuideGroups.has(quest.id)"
                          variant="outline"
                          :disabled="groupOperationBlocked || groupBusy"
                          @click="claimGroup(claimGuideGroups.get(quest.id) ?? [])"
                        >
                          {{ t('quest_group.claim', { count: claimGuideGroups.get(quest.id)?.length }) }}
                        </Button>
                        <Button
                          :disabled="groupBusy || claimingQuest !== null || isBatchAccepting"
                          class="bg-green-600 hover:bg-green-700 text-white gap-1.5"
                          @click="claimReward(quest)"
                        >
                          <Loader2 v-if="claimingQuest === quest.id" class="w-4 h-4 animate-spin" />
                          <Gift v-else class="w-4 h-4" />
                          {{ t('home.claim_reward') }}
                        </Button>
                        <span
                          v-if="claimedNoticeQuestId === quest.id"
                          class="absolute top-full right-0 mt-1.5 whitespace-nowrap text-[11px] text-green-600 dark:text-green-400 notice-fade"
                        >
                          {{ t('home.claim_navigated') }}
                        </span>
                      </div>
                       <span v-else-if="quest.user_status?.completed_at" class="self-center px-2 text-sm font-medium text-green-500">
                        {{ t('home.completed') }}
                      </span>
                    </Transition>
                  </template>
                </QuestCard>
              </template>
            </QuestGroup>
          </TransitionGroup>
          <div v-if="filteredQuests.length === 0 && visibleSeries.length === 0" class="rounded-lg border border-dashed p-8 text-center">
            <p class="font-medium">{{ emptyStateText }}</p>
            <div class="mt-3 flex justify-center gap-2">
              <Button v-if="hasActiveFilters" variant="outline" @click="clearFilters">
                {{ t('home.reset_filters') }}
              </Button>
              <Button v-else-if="selectedPreset !== 'recommended'" variant="outline" @click="backToRecommended">
                {{ t('home.back_to_recommended') }}
              </Button>
              <Button variant="ghost" @click="refreshQuests">
                {{ t('general.refresh') }}
              </Button>
            </div>
          </div>
        </template>
      </div>
    </div>

    <QuestSeriesPanel
      :view="selectedSeries"
      :loading="questsStore.loading || questsStore.refreshing || questsStore.seriesLoading"
      :stale="questsStore.seriesFailed"
      :opening="openingSeries"
      :premium-type="authStore.user?.premium_type"
      @close="selectedSeriesId = null"
      @close-auto-focus="finishClosingSeries"
      @locate="locateSeriesMember"
      @discord="openSeriesInDiscord"
      @refresh="refreshQuests"
    />

    <!-- Accept All Confirmation Dialog -->
    <AlertDialog :open="showAcceptAllDialog" @update:open="showAcceptAllDialog = $event">
      <AlertDialogContent class="max-w-[600px]">
        <AlertDialogHeader>
          <AlertDialogTitle>{{ t('dialog.accept_quests_title') }}</AlertDialogTitle>
          <AlertDialogDescription>
            <div class="space-y-4 my-4">
              <p>{{ t('dialog.accept_quests_desc', { count: pendingAcceptQuests.length }) }}</p>
              <div class="border rounded-md p-3 bg-secondary/20 max-h-[300px] overflow-y-auto space-y-2 text-xs">
                <QuestGroup v-for="group in groupQuests(pendingAcceptQuests)" :key="group.key" :group="group" compact :expanded="expandedBatchGroups.has(group.key)" @update:expanded="setBatchGroupExpanded(group.key, $event)">
                  <template #default="{ quest }">
                    <div class="grid min-w-0 gap-1 sm:grid-cols-[minmax(0,1fr)_auto] sm:gap-4">
                      <span class="min-w-0 truncate font-medium">{{ quest.config.messages.quest_name }}</span>
                      <span class="font-mono text-muted-foreground">
                        {{ quest.config.expires_at ? new Date(quest.config.expires_at).toLocaleString() : t('quest.no_expiry') }}
                      </span>
                       </div>
                  </template>
                </QuestGroup>
              </div>
            </div>
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{{ t('dialog.cancel') }}</AlertDialogCancel>
          <AlertDialogAction @click="confirmAcceptAll">{{ t('dialog.accept') }}</AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>

    <!-- Complete All Confirmation Dialog -->
    <AlertDialog :open="showCompleteAllDialog" @update:open="showCompleteAllDialog = $event">
      <AlertDialogContent class="max-w-[600px]">
        <AlertDialogHeader>
          <AlertDialogTitle>{{ t('dialog.complete_quests_title') }}</AlertDialogTitle>
          <AlertDialogDescription>
            <div class="space-y-4 my-4">
              <p>{{ t('dialog.complete_quests_desc', { count: pendingCompleteQuests.length }) }}</p>
              <div class="border rounded-md p-3 bg-secondary/20 max-h-[300px] overflow-y-auto space-y-2 text-xs">
                 <QuestGroup v-for="group in groupQuests(pendingCompleteQuests)" :key="group.key" :group="group" compact :expanded="expandedBatchGroups.has(group.key)" @update:expanded="setBatchGroupExpanded(group.key, $event)">
                  <template #default="{ quest: q }">
                    <div class="grid min-w-0 grid-cols-1 gap-x-4 gap-y-1 sm:grid-cols-[minmax(0,1fr)_auto]">
                    <span class="font-medium truncate text-foreground">{{ q.config.messages.quest_name }}</span>
                    <span :class="cn('font-mono', getExpiryColor(q.config.expires_at))">
                      {{ getExpiryText(q.config.expires_at) }}
                    </span>
                    <span class="col-span-full truncate text-xs text-muted-foreground">
                      {{ q.config.messages.game_title }}
                      <template v-if="props.debugModeEnabled"> • ID: {{ q.id }}</template>
                    </span>
                    </div>
                  </template>
                </QuestGroup>
              </div>
            </div>
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{{ t('dialog.cancel') }}</AlertDialogCancel>
          <AlertDialogAction @click="confirmCompleteAll">{{ t('dialog.start') }}</AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>

    <!-- Exe Selection Dialog for Play Quests with multiple win32 executables -->
    <Dialog :open="showExeSelectDialog" @update:open="showExeSelectDialog = $event">
      <DialogContent class="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{{ t('home.exe_select_title') }}</DialogTitle>
          <DialogDescription>
            {{ t('home.exe_select_desc', { game: exeSelectGameName }) }}
          </DialogDescription>
        </DialogHeader>
        <div class="flex flex-col gap-2 max-h-64 overflow-y-auto py-2">
          <Button
            v-for="exe in exeSelectOptions"
            :key="exe"
            variant="outline"
            class="justify-start font-mono text-sm h-auto py-3 px-4"
            @click="selectExeAndStartPlay(exe)"
          >
            {{ exe }}
          </Button>
        </div>
        <DialogFooter>
          <Button variant="ghost" @click="showExeSelectDialog = false">{{ t('dialog.cancel') }}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>

    <!-- Custom Exe Input Dialog for Play Quests with NO known executables -->
    <Dialog :open="showCustomExeDialog" @update:open="showCustomExeDialog = $event">
      <DialogContent class="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{{ t('home.custom_exe_title') }}</DialogTitle>
          <DialogDescription>
            {{ t('home.custom_exe_desc', { game: customExeGameName }) }}
          </DialogDescription>
        </DialogHeader>
        <div class="space-y-4 py-2">
          <div class="p-3 bg-yellow-500/10 text-yellow-600 dark:text-yellow-400 rounded-md text-sm border border-yellow-500/20 space-y-1">
            <p>{{ t('game_sim.no_exe_hint') }}</p>
            <p>{{ t('game_sim.no_exe_custom_warning') }}</p>
          </div>
          <div class="space-y-2">
            <Input
              v-model="customExeInput"
              :placeholder="t('game_sim.custom_exe_placeholder')"
              @keyup.enter="submitCustomExeAndStartPlay"
            />
            <p class="text-xs text-muted-foreground">{{ t('game_sim.custom_exe_hint') }}</p>
          </div>
        </div>
        <DialogFooter>
          <Button variant="ghost" @click="cancelCustomExeDialog">{{ t('dialog.cancel') }}</Button>
          <Button @click="submitCustomExeAndStartPlay" :disabled="!customExeInput.trim()">{{ t('dialog.confirm') }}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>

    <!-- Activity Quest Launch Dialog -->
    <Dialog :open="showActivityLaunchDialog" @update:open="showActivityLaunchDialog = $event">
      <DialogContent class="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{{ t('home.activity_launch_title') }}</DialogTitle>
          <DialogDescription>
            {{ t('home.activity_launch_desc') }}
          </DialogDescription>
        </DialogHeader>
        <div class="space-y-4 py-2">
          <div class="space-y-3 text-sm">
            <div class="flex items-start gap-3">
              <div class="flex-shrink-0 w-6 h-6 rounded-full bg-primary/20 text-primary flex items-center justify-center text-xs font-medium">1</div>
              <p>{{ t('home.activity_launch_step1') }}</p>
            </div>
            <div class="flex items-start gap-3">
              <div class="flex-shrink-0 w-6 h-6 rounded-full bg-primary/20 text-primary flex items-center justify-center text-xs font-medium">2</div>
              <p>{{ t('home.activity_launch_step2') }}</p>
            </div>
            <div class="flex items-start gap-3">
              <div class="flex-shrink-0 w-6 h-6 rounded-full bg-primary/20 text-primary flex items-center justify-center text-xs font-medium">3</div>
              <p>{{ t('home.activity_launch_step3') }}</p>
            </div>
            <div class="flex items-start gap-3">
              <div class="flex-shrink-0 w-6 h-6 rounded-full bg-primary/20 text-primary flex items-center justify-center text-xs font-medium">4</div>
              <p>{{ t('home.activity_launch_step4') }}</p>
            </div>
          </div>
          <div v-if="activityLaunchError" class="p-3 bg-destructive/10 text-destructive rounded-md text-sm border border-destructive/20">
            {{ activityLaunchError }}
          </div>
        </div>
        <DialogFooter class="flex gap-2">
          <Button
            variant="outline"
            @click="navigateActivityQuestInDiscord"
            :disabled="activityNavigatingToDiscord"
          >
            <Loader2 v-if="activityNavigatingToDiscord" class="mr-2 h-4 w-4 animate-spin" />
            <ExternalLink v-else class="mr-2 h-4 w-4" />
            {{ t('home.activity_launch_navigate') }}
          </Button>
          <Button variant="ghost" @click="cancelActivityLaunch">{{ t('home.activity_launch_cancel') }}</Button>
          <Button @click="confirmActivityLaunch">
            {{ t('home.activity_launch_start') }}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>

    <!-- Batch Complete Confirmation Dialog -->
    <AlertDialog :open="showBatchCompleteDialog" @update:open="showBatchCompleteDialog = $event">
      <AlertDialogContent class="max-w-[600px]">
        <AlertDialogHeader>
          <AlertDialogTitle>
            {{ batchCompleteType === 'game' ? t('dialog.complete_game_title') : t('dialog.complete_all_title') }}
          </AlertDialogTitle>
          <AlertDialogDescription>
            <div class="space-y-4 my-4">
              <p>
                {{ batchCompleteType === 'game'
                  ? t('dialog.complete_game_desc', { count: pendingBatchCompleteQuests.length })
                  : t('dialog.complete_all_desc', { count: pendingBatchCompleteQuests.length })
                }}
              </p>
              <p v-if="batchCompleteType === 'all'" class="text-xs text-muted-foreground italic">
                {{ t('dialog.activity_excluded_notice') }}
              </p>
              <div class="border rounded-md p-3 bg-secondary/20 max-h-[300px] overflow-y-auto space-y-2 text-xs">
                 <QuestGroup v-for="group in groupQuests(pendingBatchCompleteQuests)" :key="group.key" :group="group" compact :expanded="expandedBatchGroups.has(group.key)" @update:expanded="setBatchGroupExpanded(group.key, $event)">
                  <template #default="{ quest: q }">
                    <div class="grid min-w-0 grid-cols-1 gap-x-4 gap-y-1 sm:grid-cols-[minmax(0,1fr)_auto]">
                    <span class="font-medium truncate text-foreground">{{ q.config.messages.quest_name }}</span>
                    <span :class="cn('font-mono', getExpiryColor(q.config.expires_at))">
                      {{ getExpiryText(q.config.expires_at) }}
                    </span>
                    <span class="col-span-full truncate text-xs text-muted-foreground">
                      {{ q.config.messages.game_title }} • {{ getQuestType(q) === 'video' ? t('filter.video') : t('filter.play') }}
                      <template v-if="props.debugModeEnabled"> • ID: {{ q.id }}</template>
                    </span>
                    </div>
                  </template>
                </QuestGroup>
              </div>
            </div>
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{{ t('dialog.cancel') }}</AlertDialogCancel>
          <AlertDialogAction @click="confirmBatchComplete">{{ t('dialog.start') }}</AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>

    <Dialog :open="!!claimGuide" @update:open="value => { if (!value) cancelGroupAction() }">
      <DialogContent class="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{{ t('quest_group.guide_title') }}</DialogTitle>
          <DialogDescription>{{ t('quest_group.guide_desc') }}</DialogDescription>
        </DialogHeader>
        <div v-if="claimGuide" class="space-y-2 rounded-lg bg-secondary/40 p-4">
          <p class="text-xs tabular-nums text-muted-foreground">{{ t('quest_group.guide_step', { current: claimGuide.index + 1, total: claimGuide.ids.length }) }}</p>
          <p class="break-words font-medium">{{ currentGuideQuest?.config.messages.quest_name }}</p>
          <p class="text-xs text-muted-foreground">ID: {{ claimGuide.ids[claimGuide.index] }}</p>
        </div>
        <div v-if="claimGuideFeedback" class="space-y-2 text-sm text-muted-foreground">
          <p role="status" class="break-words">{{ claimGuideFeedback.message }}</p>
          <Button v-if="claimGuideFeedback.action" variant="outline" size="sm" @click="claimGuideFeedback.action.onClick">
            {{ claimGuideFeedback.action.label }}
          </Button>
        </div>
        <DialogFooter class="flex-wrap gap-2">
          <Button variant="ghost" @click="cancelGroupAction()">{{ t('dialog.cancel') }}</Button>
          <Button variant="outline" :disabled="claimGuideBusy" @click="reopenGuideMember">{{ t('quest_group.guide_open') }}</Button>
          <Button :disabled="claimGuideBusy" @click="checkAndContinue"><Loader2 v-if="claimGuideBusy" class="mr-2 h-4 w-4 animate-spin" />{{ t('quest_group.guide_continue') }}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>

    <!-- Batch Exe Selection Dialog -->
    <Dialog :open="showBatchExeSelectDialog" @update:open="cancelBatchExeSelect">
      <DialogContent class="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{{ t('home.exe_select_title') }}</DialogTitle>
          <DialogDescription>
            {{ t('home.exe_select_desc', { game: batchExeSelectGameName }) }}
          </DialogDescription>
        </DialogHeader>
        <div class="flex flex-col gap-2 max-h-64 overflow-y-auto py-2">
          <Button
            v-for="exe in batchExeSelectOptions"
            :key="exe"
            variant="outline"
            class="justify-start font-mono text-sm"
            @click="selectBatchExe(exe)"
          >
            {{ exe }}
          </Button>
        </div>
        <DialogFooter>
          <Button variant="ghost" @click="cancelBatchExeSelect">{{ t('dialog.cancel') }}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>

    <!-- Recoverable simulation soft error (e.g. a win32-only game on Linux):
         steer the user to CDP mode instead of failing the quest. -->
    <AlertDialog
      :open="!!questsStore.softError"
      @update:open="(value: boolean) => { if (!value && !switchingToCdp) questsStore.dismissSoftError() }"
    >
      <AlertDialogContent class="max-w-[560px]">
        <AlertDialogHeader>
          <AlertDialogTitle>{{ t('quest.soft_error_title') }}</AlertDialogTitle>
          <AlertDialogDescription>{{ softErrorMessage }}</AlertDialogDescription>
        </AlertDialogHeader>
        <!-- A failed "switch to CDP" keeps the dialog open; surface the reason
             here since the modal hides the page-level error banner. -->
        <p v-if="questsStore.error" class="text-sm text-destructive">
          {{ questsStore.error }}
        </p>
        <AlertDialogFooter>
          <!-- Cancel closes the dialog, and `update:open` dismisses the soft
               error (which also skips a queue item paused as incompatible). -->
          <AlertDialogCancel :disabled="switchingToCdp">{{ t('dialog.cancel') }}</AlertDialogCancel>
          <!-- Deliberately a plain Button, not AlertDialogAction: that closes
               the dialog on click, which would run dismissSoftError() — losing
               the error and skipping the paused queue item — while the CDP
               switch is still awaiting initCdpMode(). -->
          <Button :disabled="switchingToCdp" @click="handleSwitchToCdp">
            <Loader2 v-if="switchingToCdp" class="w-4 h-4 mr-2 animate-spin" />
            {{ t('quest.soft_error_switch_cdp') }}
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  </div>
</template>


<script setup lang="ts">
import { ref, computed, nextTick, onMounted, watch } from 'vue'
import { useAuthStore } from '@/stores/auth'
import { useQuestsStore } from '@/stores/quests'
import { useGameIdleStore } from '@/stores/gameIdle'
import QuestListHeader from '@/components/home/QuestListHeader.vue'
import QuestViewTabs from '@/components/home/QuestViewTabs.vue'
import QuestGroup from '@/components/home/QuestGroup.vue'
import QuestGroupActions from '@/components/home/QuestGroupActions.vue'
import QuestSeriesCard from '@/components/home/QuestSeriesCard.vue'
import QuestSeriesPanel from '@/components/home/QuestSeriesPanel.vue'
import { groupClaimableQuests, groupQuests } from '@/utils/questGroups'
import { buildQuestSeriesView, seriesInPreset, seriesMatchesFilters } from '@/utils/questSeries'
import { useQuestGroupActions } from '@/composables/useQuestGroupActions'
import QuestCard from '@/components/QuestCard.vue'
import QuestQueueAction from '@/components/QuestQueueAction.vue'
import type { DetectableGame, PlatformCapabilities, Quest } from '@/api/tauri'
import {
  acceptQuest as acceptQuestApi,
  navigateDiscordSpa,
} from '@/api/tauri'
import { Button } from '@/components/ui/button'
import { Card, CardHeader, CardTitle, CardContent } from '@/components/ui/card'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '@/components/ui/alert-dialog'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { cn } from '@/lib/utils'
import { ExternalLink, Gift, Loader2 } from 'lucide-vue-next'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import { useI18n } from 'vue-i18n'
import {
  firstProgressValue,
  firstStartableTask,
  getQuestKind,
  getQuestTasks,
  isActivityTask,
  isDesktopPlayTask,
  isPlayActivityTask,
  isStreamTask,
  isVideoTask,
} from '@/utils/questTasks'
import { getQuestRewardCategory } from '@/utils/questRewards'
import { getSimulationExecutables } from '@/utils/executables'
import { useToastStore } from '@/stores/toast'
import { navigateToTab } from '@/utils/navigate'
import { discordIntegrationAction, manualRewardClaimNotice, openRewardQuest } from '@/utils/questRewardNavigation'
import {
  emptyAdvancedQuestFilters,
  getRecommendedQuests,
  isQuestExpired,
  type AdvancedQuestFilters,
  type QuestViewPreset,
  useHomeQuestState,
} from '@/composables/useHomeQuestState'

const { t } = useI18n()
const authStore = useAuthStore()
const questsStore = useQuestsStore()
const gameIdleStore = useGameIdleStore()
const toast = useToastStore()

// Executables the process simulator can launch on this host — the same rule the
// Game Simulator view and quests.ts's resolveSimulationExecutable apply (Linux:
// native `linux` only; Windows/macOS: win32). Keeping the pre-selection flows on
// this helper prevents them from offering (or auto-picking) a win32 name that
// startPlay would immediately refuse on Linux.
function simulationExesFor(game: DetectableGame, capabilities: PlatformCapabilities) {
  const { executableOsPriority: priority, os: hostOs } = capabilities
  return getSimulationExecutables(game.executables, hostOs, priority)
}

const isLinuxHost = computed(() => questsStore.platformCapabilities?.os === 'linux')

// The soft-error dialog stays open for the whole CDP switch: dismissing it
// mid-flight would clear the error and skip the paused queue item.
const switchingToCdp = ref(false)

async function handleSwitchToCdp() {
  if (switchingToCdp.value) return
  switchingToCdp.value = true
  try {
    await questsStore.switchToCdpAndRetry()
  } finally {
    switchingToCdp.value = false
  }
}

// Localized body for the recoverable simulation soft error:
// e.g. a win32-only game selected while running the Linux process simulator.
const softErrorMessage = computed(() => {
  const softError = questsStore.softError
  if (!softError) return ''
  const key =
    softError.code === 'SIMULATION_EXECUTABLE_OS_UNSUPPORTED'
      ? 'quest.soft_error_win32_only'
      : 'quest.soft_error_not_found'
  return t(key, { game: softError.gameName })
})

const props = defineProps<{
  debugModeEnabled?: boolean
}>()

const VIEW_PRESET_STORAGE_KEY = 'questHelper_viewPreset'
const ADVANCED_FILTERS_STORAGE_KEY = 'questHelper_advancedFilters'
const viewPresetOptions: QuestViewPreset[] = ['recommended', 'to_accept', 'ready_to_run', 'ready_to_claim', 'completed', 'all']

function readSavedPreset(): QuestViewPreset {
  const savedPreset = localStorage.getItem(VIEW_PRESET_STORAGE_KEY)
  return viewPresetOptions.includes(savedPreset as QuestViewPreset) ? savedPreset as QuestViewPreset : 'recommended'
}

function readSavedAdvancedFilters(): AdvancedQuestFilters {
  const defaults = emptyAdvancedQuestFilters()
  const savedRaw = localStorage.getItem(ADVANCED_FILTERS_STORAGE_KEY)
  if (!savedRaw) return defaults

  try {
    const saved = JSON.parse(savedRaw) as Partial<AdvancedQuestFilters>
    return {
      query: typeof saved.query === 'string' ? saved.query : defaults.query,
      types: { ...defaults.types, ...saved.types },
      rewards: { ...defaults.rewards, ...saved.rewards },
      includeExpired: saved.includeExpired ?? defaults.includeExpired,
    }
  } catch {
    return defaults
  }
}

const selectedPreset = ref<QuestViewPreset>(readSavedPreset())
const advancedFilters = ref<AdvancedQuestFilters>(readSavedAdvancedFilters())
const showFilters = ref(false)

const searchQuery = computed({
  get: () => advancedFilters.value.query,
  set: (value: string) => {
    advancedFilters.value.query = value
  },
})

watch(selectedPreset, (preset) => {
  localStorage.setItem(VIEW_PRESET_STORAGE_KEY, preset)
})

watch(advancedFilters, (newFilters) => {
  localStorage.setItem(ADVANCED_FILTERS_STORAGE_KEY, JSON.stringify(newFilters))
}, { deep: true })

// Accepting quest state
const acceptingQuest = ref<string | null>(null)
const claimingQuest = ref<string | null>(null)
const claimedNoticeQuestId = ref<string | null>(null)
let claimedNoticeTimer: ReturnType<typeof setTimeout> | null = null

// Batch accept state — tracks IDs of quests being accepted in "Accept All" flow
const acceptingAllQuestIds = ref<Set<string>>(new Set())

// Loading state for the Start button (fetching detectable games, etc.)
const preparingQuestId = ref<string | null>(null)
const startingQuestId = computed(() => preparingQuestId.value ?? questsStore.startingQuestId ?? questsStore.preparingQueuedQuestId)

// Confirmation dialogs state
const showAcceptAllDialog = ref(false)
const showCompleteAllDialog = ref(false)
const pendingAcceptQuests = ref<Quest[]>([])
const pendingCompleteQuests = ref<Quest[]>([])

// Batch complete dialog state (parameterized for video/game/all)
const showBatchCompleteDialog = ref(false)
const batchCompleteType = ref<'video' | 'game' | 'all'>('all')
const pendingBatchCompleteQuests = ref<Quest[]>([])

// Exe pre-selection state for batch game quests
const batchExeSelections = ref<Map<string, string>>(new Map())
const showBatchExeSelectDialog = ref(false)
const batchExeSelectOptions = ref<string[]>([])
const batchExeSelectGameName = ref('')
const batchExeSelectResolve = ref<((exe: string | null) => void) | null>(null)

// Exe selection dialog state (for play quests with multiple win32 executables)
const showExeSelectDialog = ref(false)
const exeSelectOptions = ref<string[]>([])
const exeSelectGameName = ref('')
const pendingPlayQuest = ref<{ quest: Quest, secondsNeeded: number, initialProgress: number } | null>(null)

// Custom exe input dialog state (for play quests with NO known executables)
const showCustomExeDialog = ref(false)
const customExeGameName = ref('')
const customExeInput = ref('')

// Activity quest launch dialog state
const showActivityLaunchDialog = ref(false)
const activityLaunchQuest = ref<Quest | null>(null)
const activityLaunchError = ref<string | null>(null)
const activityNavigatingToDiscord = ref(false)

const expandedGroups = ref(new Set<string>())
const expandedBatchGroups = ref(new Set<string>())
const selectedSeriesId = ref<string | null>(null)
const openingSeries = ref(false)
let seriesOpener: HTMLElement | null = null
let memberToLocate: string | null = null
function setGroupExpanded(key: string, expanded: boolean) {
  if (expanded) expandedGroups.value.add(key)
  else expandedGroups.value.delete(key)
}
function setBatchGroupExpanded(key: string, expanded: boolean) {
  if (expanded) expandedBatchGroups.value.add(key)
  else expandedBatchGroups.value.delete(key)
}
const groupOperationBlocked = computed(() => !authStore.user || !!acceptingQuest.value || !!claimingQuest.value || !!startingQuestId.value || acceptingAllQuestIds.value.size > 0 || questsStore.queueEditingDisabled)
const {
  busyIds: groupBusyIds, busy: groupBusy, guide: claimGuide, guideBusy: claimGuideBusy,
  guideFeedback: claimGuideFeedback, currentGuideQuest, accept: acceptGroup, run: runGroup,
  stop: stopGroup, remove: removeGroup, claim: claimGroup, cancel: cancelGroupAction,
  checkAndContinue, reopenGuideMember,
} = useQuestGroupActions({
  blocked: () => groupOperationBlocked.value,
  t: (key, params) => params ? t(key, params) : t(key),
  prepareExecutables: async members => {
    batchExeSelections.value = new Map()
    try {
      const gameMembers = members.filter(quest => getQuestKind(quest) === 'stream')
      if (questsStore.gameQuestMode === 'simulate' && gameMembers.length) {
        await preselectExesForGameQuests(gameMembers)
      }
      return new Map(batchExeSelections.value)
    } finally {
      batchExeSelections.value = new Map()
    }
  },
})
watch(() => authStore.user?.id, () => {
  cancelGroupAction()
  selectedSeriesId.value = null
  seriesOpener = null
  memberToLocate = null
  expandedGroups.value.clear()
  expandedBatchGroups.value.clear()
})

const activeFilterCount = computed(() => {
  let count = 0
  if (advancedFilters.value.query.trim()) count++
  if (advancedFilters.value.types.video) count++
  if (advancedFilters.value.types.play) count++
  if (advancedFilters.value.types.activity) count++
  if (advancedFilters.value.rewards.orbs) count++
  if (advancedFilters.value.rewards.avatarDecoration) count++
  if (advancedFilters.value.rewards.ingame) count++
  if (advancedFilters.value.includeExpired) count++
  return count
})

const hasActiveFilters = computed(() => activeFilterCount.value > 0)

function clearFilters() {
  advancedFilters.value = emptyAdvancedQuestFilters()
}

function backToRecommended() {
  selectedPreset.value = 'recommended'
  clearFilters()
}

const { buckets: questBuckets, recommendedQuests } = useHomeQuestState(
  computed(() => questsStore.quests),
  {
    activeQuestId: computed(() => questsStore.activeQuestId),
    questQueue: computed(() => questsStore.questQueue),
    blockedUntil: computed(() => questsStore.questEnrollmentBlockedUntil),
    cdpAvailable: computed(() => questsStore.cdpAvailable),
  }
)

function selectPreset(preset: QuestViewPreset) {
  selectedPreset.value = preset
}

onMounted(() => {
  if (authStore.user) {
    questsStore.fetchQuests()
  }
})

watch(() => authStore.user, (newUser) => {
  if (newUser) {
    questsStore.fetchQuests()
  } else {
    questsStore.quests = []
  }
})


watch(() => questsStore.questAccountId, accountId => {
  if (accountId) void questsStore.fetchQuestSeries()
}, { immediate: true })

async function refreshQuests() {
  await Promise.all([questsStore.fetchQuests(false, true), questsStore.fetchQuestSeries(true)])
}


// Determine quest type based on task_config
function getQuestType(quest: Quest): 'video' | 'stream' | 'activity' {
  return getQuestKind(quest)
}

// Get button text based on quest type
function getStartButtonText(quest: Quest): string {
  const task = firstStartableTask(quest)
  if (!task) return t('home.start_quest')
  if (isVideoTask(task)) return t('home.start_watching')
  if (isDesktopPlayTask(task)) return t('home.start_playing')
  if (isStreamTask(task)) return t('home.start_streaming')
  if (isPlayActivityTask(task)) return t('home.start_quest')
  if (isActivityTask(task)) return t('home.launch_activity')
  return t('home.start_quest')
}

// Get reward type for a quest
function getRewardType(quest: Quest): 'orbs' | 'avatar' | 'ingame' {
  return getQuestRewardCategory(quest)
}

function visibleQuest(quest: Quest): boolean {
  if (advancedFilters.value.includeExpired) return true
  return !isQuestExpired(quest) || !!quest.user_status?.claimed_at
}

function sortByExpiry(a: Quest, b: Quest): number {
  const aTime = a.config.expires_at ? new Date(a.config.expires_at).getTime() : Number.MAX_SAFE_INTEGER
  const bTime = b.config.expires_at ? new Date(b.config.expires_at).getTime() : Number.MAX_SAFE_INTEGER
  return aTime - bTime
}

function uniqueQuests(quests: Quest[]): Quest[] {
  const seen = new Set<string>()
  return quests.filter(quest => {
    if (seen.has(quest.id)) return false
    seen.add(quest.id)
    return true
  })
}

function questsForPreset(preset: QuestViewPreset): Quest[] {
  switch (preset) {
    case 'to_accept':
      return questBuckets.value.toAccept
    case 'ready_to_run':
      return questBuckets.value.readyToRun
    case 'ready_to_claim':
      return questBuckets.value.readyToClaim
    case 'completed':
      return questBuckets.value.completed
    case 'all':
      return questsStore.quests
    case 'recommended':
    default:
      return recommendedQuests.value
  }
}

const seriesViews = computed(() => {
  const byId = new Map(questsStore.quests.map(quest => [quest.id, quest]))
  return questsStore.questSeries.map(series => buildQuestSeriesView(series, byId))
})
const selectedSeries = computed(() => seriesViews.value.find(view => view.series.id === selectedSeriesId.value))
const visibleSeries = computed(() => seriesViews.value.filter(view =>
  seriesInPreset(view, selectedPreset.value, advancedFilters.value.includeExpired)
  && seriesMatchesFilters(view, advancedFilters.value),
))

function seriesCount(preset: QuestViewPreset): number {
  return seriesViews.value.filter(view => seriesInPreset(view, preset, advancedFilters.value.includeExpired)).length
}

const viewCounts = computed<Record<QuestViewPreset, number>>(() => ({
  recommended: getRecommendedQuests(questBuckets.value).filter(visibleQuest).length + seriesCount('recommended'),
  to_accept: questBuckets.value.toAccept.filter(visibleQuest).length,
  ready_to_run: questBuckets.value.readyToRun.filter(visibleQuest).length,
  ready_to_claim: questBuckets.value.readyToClaim.filter(visibleQuest).length + seriesCount('ready_to_claim'),
  completed: questBuckets.value.completed.filter(visibleQuest).length + seriesCount('completed'),
  all: questsStore.quests.filter(visibleQuest).length + seriesCount('all'),
}))

const filteredQuests = computed(() => {
  let quests = uniqueQuests(questsForPreset(selectedPreset.value)).filter(visibleQuest)

  const query = advancedFilters.value.query.toLowerCase().trim()
  if (query) {
    quests = quests.filter(q => {
      const questName = q.config.messages?.quest_name?.toLowerCase() || ''
      const gameTitle = q.config.messages?.game_title?.toLowerCase() || ''
      return questName.includes(query) || gameTitle.includes(query)
    })
  }

  const typeFiltersActive = advancedFilters.value.types.video || advancedFilters.value.types.play || advancedFilters.value.types.activity
  if (typeFiltersActive) {
    quests = quests.filter(quest => {
      const questType = getQuestType(quest)
      return (advancedFilters.value.types.video && questType === 'video')
        || (advancedFilters.value.types.play && questType === 'stream')
        || (advancedFilters.value.types.activity && questType === 'activity')
    })
  }

  const rewardFiltersActive = advancedFilters.value.rewards.orbs ||
    advancedFilters.value.rewards.avatarDecoration ||
    advancedFilters.value.rewards.ingame
  if (rewardFiltersActive) {
    quests = quests.filter(quest => {
      const rewardType = getRewardType(quest)
      return (advancedFilters.value.rewards.orbs && rewardType === 'orbs')
        || (advancedFilters.value.rewards.avatarDecoration && rewardType === 'avatar')
        || (advancedFilters.value.rewards.ingame && rewardType === 'ingame')
    })
  }

  return quests.sort(sortByExpiry)
})

const displayGroups = computed(() => groupQuests(filteredQuests.value))

function openSeries(id: string, event: MouseEvent) {
  seriesOpener = event.currentTarget instanceof HTMLElement ? event.currentTarget : null
  selectedSeriesId.value = id
}

function locateSeriesMember(id: string) {
  const quest = questsStore.quests.find(quest => quest.id === id)
  if (!quest) return
  if (!filteredQuests.value.some(quest => quest.id === id)) {
    selectPreset('all')
    clearFilters()
    if (!visibleQuest(quest)) advancedFilters.value.includeExpired = true
  }
  const group = displayGroups.value.find(group => group.quests.some(quest => quest.id === id))
  if (group) setGroupExpanded(group.key, true)
  memberToLocate = id
  selectedSeriesId.value = null
}

async function finishClosingSeries(event: Event) {
  event.preventDefault()
  const id = memberToLocate
  const opener = seriesOpener
  memberToLocate = null
  seriesOpener = null
  await nextTick()
  const card = id ? document.getElementById('home-quest-' + id) : null
  if (card) {
    card.focus({ preventScroll: true })
    card.scrollIntoView({ block: 'center' })
  } else if (opener?.isConnected) {
    opener.focus({ preventScroll: true })
  }
}

async function openSeriesInDiscord() {
  if (openingSeries.value) return
  if (!questsStore.cdpAvailable) {
    toast.info(manualRewardClaimNotice(t))
    return
  }
  openingSeries.value = true
  try {
    await navigateDiscordSpa('/quest-home', questsStore.cdpPort)
  } catch {
    toast.error({ title: t('toast.failed_open_quest'), actions: [discordIntegrationAction(t)] })
  } finally {
    openingSeries.value = false
  }
}

const claimGuideGroups = computed(() => new Map(
  groupClaimableQuests(filteredQuests.value).map(quests => [quests[0].id, quests]),
))

const unenrolledCount = computed(() => {
  return filteredQuests.value.filter(q => !q.user_status?.enrolled_at && !isQuestExpired(q)).length
})

const enrolledVideoCount = computed(() => {
  return filteredQuests.value.filter(q => {
     // Strict check: Must be a VIDEO quest as determined by task config
     // Previous check only looked for stream duration, which let "Play" quests through
     const isVideo = getQuestType(q) === 'video'
     const isEnrolled = !!q.user_status?.enrolled_at
     const isCompleted = !!q.user_status?.completed_at
     return isEnrolled && !isCompleted && isVideo && !isQuestExpired(q)
  }).length
})

const enrolledGameCount = computed(() => {
  return filteredQuests.value.filter(q => {
     const questType = getQuestType(q)
     const isGame = questType === 'stream' // stream kind = play/game quests
     const isEnrolled = !!q.user_status?.enrolled_at
     const isCompleted = !!q.user_status?.completed_at
     return isEnrolled && !isCompleted && isGame && !isQuestExpired(q)
  }).length
})

const enrolledAllCount = computed(() => {
  return filteredQuests.value.filter(q => {
     const questType = getQuestType(q)
     // Exclude activity (requires manual interaction)
     if (questType === 'activity') return false
     const isEnrolled = !!q.user_status?.enrolled_at
     const isCompleted = !!q.user_status?.completed_at
     return isEnrolled && !isCompleted && !isQuestExpired(q)
  }).length
})

const isBatchAccepting = computed(() => acceptingAllQuestIds.value.size > 0 || groupBusy.value)

const emptyStateText = computed(() => {
  if (hasActiveFilters.value) return t('home.empty_filtered')
  switch (selectedPreset.value) {
    case 'recommended':
      return t('home.empty_recommended')
    case 'to_accept':
      return t('home.empty_to_accept')
    case 'ready_to_run':
      return t('home.empty_ready_to_run')
    case 'ready_to_claim':
      return t('home.empty_ready_to_claim')
    case 'completed':
      return t('home.empty_completed')
    default:
      return t('home.no_quests_match')
  }
})

function handleAcceptAll() {
  const toAccept = filteredQuests.value.filter(q => {
    // Check if not enrolled
    if (q.user_status?.enrolled_at) return false
    
    // Check expiration explicitly
    if (q.config.expires_at) {
       const expires = new Date(q.config.expires_at)
       if (expires < new Date()) return false
    }
    
    return true
  })
  if (toAccept.length === 0) return
  pendingAcceptQuests.value = toAccept
  showAcceptAllDialog.value = true
}

async function confirmAcceptAll() {
  const questIds = pendingAcceptQuests.value.map(q => q.id)
  showAcceptAllDialog.value = false
  pendingAcceptQuests.value = []

  // Track accepting state per-quest instead of global loading
  for (const id of questIds) {
    acceptingAllQuestIds.value.add(id)
  }
  acceptingAllQuestIds.value = new Set(acceptingAllQuestIds.value) // trigger reactivity

  let successCount = 0
  let failCount = 0
  for (const id of questIds) {
    try {
      await acceptQuestApi(id)
      questsStore.updateQuestEnrollment(id, new Date().toISOString())
      successCount++
    } catch (e) {
      console.error(`Failed to accept quest ${id}:`, e)
      failCount++
    } finally {
      acceptingAllQuestIds.value.delete(id)
      acceptingAllQuestIds.value = new Set(acceptingAllQuestIds.value) // trigger reactivity
    }
    // Small delay to be nice to API
    await new Promise(r => setTimeout(r, 500))
  }

  if (failCount > 0) {
    toast.error({ title: t('toast.failed_accept_batch', { success: successCount, fail: failCount }) })
  }
}

function handleCompleteAllVideo() {
  const toComplete = filteredQuests.value.filter(q => {
     const isVideo = getQuestType(q) === 'video'
     const isEnrolled = !!q.user_status?.enrolled_at
     const isCompleted = !!q.user_status?.completed_at
     
     // Check expiration explicitly
     if (q.config.expires_at) {
       const expires = new Date(q.config.expires_at)
       if (expires < new Date()) return false
     }
     
     return isEnrolled && !isCompleted && isVideo
  })
  
  if (toComplete.length === 0) return
  pendingCompleteQuests.value = toComplete
  showCompleteAllDialog.value = true
}

function confirmCompleteAll() {
  // Add to queue
  pendingCompleteQuests.value.forEach(q => questsStore.addToQueue(q))
  questsStore.startQueue()
  showCompleteAllDialog.value = false
  pendingCompleteQuests.value = []
}

function handleCompleteAllGame() {
  const toComplete = filteredQuests.value.filter(q => {
     const questType = getQuestType(q)
     const isGame = questType === 'stream'
     const isEnrolled = !!q.user_status?.enrolled_at
     const isCompleted = !!q.user_status?.completed_at
     if (q.config.expires_at) {
       const expires = new Date(q.config.expires_at)
       if (expires < new Date()) return false
     }
     return isEnrolled && !isCompleted && isGame
  })
  if (toComplete.length === 0) return
  pendingBatchCompleteQuests.value = toComplete
  batchCompleteType.value = 'game'
  showBatchCompleteDialog.value = true
}

function handleCompleteAllTasks() {
  const toComplete = filteredQuests.value.filter(q => {
     const questType = getQuestType(q)
     if (questType === 'activity') return false
     const isEnrolled = !!q.user_status?.enrolled_at
     const isCompleted = !!q.user_status?.completed_at
     if (q.config.expires_at) {
       const expires = new Date(q.config.expires_at)
       if (expires < new Date()) return false
     }
     return isEnrolled && !isCompleted
  })
  if (toComplete.length === 0) return
  pendingBatchCompleteQuests.value = toComplete
  batchCompleteType.value = 'all'
  showBatchCompleteDialog.value = true
}

async function confirmBatchComplete() {
  const quests = [...pendingBatchCompleteQuests.value]
  showBatchCompleteDialog.value = false
  pendingBatchCompleteQuests.value = []

  // Separate game quests that need exe pre-selection (simulate mode only)
  const gameQuests = quests.filter(q => getQuestType(q) === 'stream')
  const needExePreselection = questsStore.gameQuestMode === 'simulate' && gameQuests.length > 0

  if (needExePreselection) {
    try {
      await preselectExesForGameQuests(gameQuests)
    } catch {
      // User cancelled or error — abort batch
      return
    }
  }

  // Add all quests to queue with pre-selected exe names
  quests.forEach(q => {
    const exeName = batchExeSelections.value.get(q.id)
    questsStore.addToQueue(q, exeName)
  })
  questsStore.startQueue()
  batchExeSelections.value = new Map()
}

/**
 * Pre-select executables for all game quests in a batch.
 * Selects once per game and shares the result across its queued quests.
 * Shows selection dialogs sequentially for games that have multiple
 * simulator-compatible executables; for games with none, shows a custom input
 * dialog (except on Linux, where startPlay's recoverable soft error steers the
 * user to CDP mode instead).
 * Results are stored in batchExeSelections map.
 * Resolves when all selections are done, rejects if user cancels any.
 */
async function preselectExesForGameQuests(gameQuests: Quest[]): Promise<void> {
  // Capabilities drive the win32/linux rule below, so make sure they're loaded
  // before deciding what to offer (resolves instantly once cached).
  const capabilities = await questsStore.initPlatformCapabilities()
  if (!capabilities) throw new Error(t('game_sim.platform_capabilities_unavailable'))
  const gamesList = await questsStore.getDetectableGames()
  const selectionsByApplication = new Map<string, string>()

  for (const quest of gameQuests) {
    const appId = quest.config.application?.id
    if (!appId) continue

    const previousSelection = selectionsByApplication.get(appId)
    if (previousSelection !== undefined) {
      batchExeSelections.value.set(quest.id, previousSelection)
      continue
    }

    const game = gamesList.find(g => g.id === appId)
    if (!game) continue

    const simExes = simulationExesFor(game, capabilities)

    if (simExes.length > 1) {
      // Multiple executables — show selection dialog
      const selected = await showBatchExeSelectDialogAsync(simExes.map(e => e.name), game.name)
      if (selected === null) throw new Error('User cancelled')
      batchExeSelections.value.set(quest.id, selected)
    } else if (simExes.length === 0) {
      // On Linux an empty list means the game is win32-only (or has nothing at
      // all): don't prompt for a name the simulator will refuse anyway — leave
      // the selection unset so startPlay raises the recoverable soft error
      // steering to CDP mode when the queue reaches this quest.
      if (isLinuxHost.value) continue
      // No known executables — show custom input dialog
      const custom = await showBatchCustomExeDialogAsync(game.name)
      if (custom === null) throw new Error('User cancelled')
      batchExeSelections.value.set(quest.id, custom)
    } else {
      // Exactly one executable — auto-select
      batchExeSelections.value.set(quest.id, simExes[0].name)
    }
    selectionsByApplication.set(appId, batchExeSelections.value.get(quest.id)!)
  }
}

/** Show exe selection dialog and return selected exe name, or null if cancelled */
function showBatchExeSelectDialogAsync(options: string[], gameName: string): Promise<string | null> {
  return new Promise(resolve => {
    batchExeSelectOptions.value = options
    batchExeSelectGameName.value = gameName
    batchExeSelectResolve.value = resolve
    showBatchExeSelectDialog.value = true
  })
}

/** Show custom exe input dialog and return entered name, or null if cancelled */
function showBatchCustomExeDialogAsync(gameName: string): Promise<string | null> {
  return new Promise(resolve => {
    customExeGameName.value = gameName
    customExeInput.value = ''
    // Reuse existing custom exe dialog with a different resolve
    batchExeSelectResolve.value = resolve
    showCustomExeDialog.value = true
  })
}

function selectBatchExe(exeName: string) {
  showBatchExeSelectDialog.value = false
  batchExeSelectResolve.value?.(exeName)
  batchExeSelectResolve.value = null
}

function cancelBatchExeSelect() {
  showBatchExeSelectDialog.value = false
  batchExeSelectResolve.value?.(null)
  batchExeSelectResolve.value = null
}

function cancelCustomExeDialog() {
  showCustomExeDialog.value = false
  // If in batch pre-selection mode, resolve with null to cancel
  if (batchExeSelectResolve.value) {
    batchExeSelectResolve.value(null)
    batchExeSelectResolve.value = null
  }
}

async function selectExeAndStartPlay(exeName: string) {
  showExeSelectDialog.value = false
  if (!pendingPlayQuest.value) return
  const { quest, secondsNeeded, initialProgress } = pendingPlayQuest.value
  pendingPlayQuest.value = null
  try {
    await questsStore.startPlay(quest, secondsNeeded, initialProgress, exeName)
  } catch (e) {
    toast.error({
      title: t('toast.failed_start_game'),
      description: String(e),
      actions: [{ label: t('toast.open_settings'), onClick: () => navigateToTab('settings', 'quest_behavior') }],
    })
  }
}

async function submitCustomExeAndStartPlay() {
  const exeName = customExeInput.value.trim()
  if (!exeName) return
  showCustomExeDialog.value = false

  // Batch mode — resolve the pre-selection promise
  if (batchExeSelectResolve.value) {
    batchExeSelectResolve.value(exeName)
    batchExeSelectResolve.value = null
    return
  }

  // Single quest mode
  if (!pendingPlayQuest.value) return
  const { quest, secondsNeeded, initialProgress } = pendingPlayQuest.value
  pendingPlayQuest.value = null
  try {
    await questsStore.startPlay(quest, secondsNeeded, initialProgress, exeName)
  } catch (e) {
    toast.error({
      title: t('toast.failed_start_game'),
      description: String(e),
      actions: [{ label: t('toast.open_settings'), onClick: () => navigateToTab('settings', 'quest_behavior') }],
    })
  }
}

function getExpiryColor(dateStr: string | null | undefined): string {
  if (!dateStr) return 'text-muted-foreground'
  const expires = new Date(dateStr)
  const now = new Date()
  const diff = expires.getTime() - now.getTime()
  
  if (diff < 0) return 'text-destructive font-bold' // Expired
  if (diff < 1000 * 60 * 60 * 24) return 'text-orange-500' // < 24h
  return 'text-green-600'
}

function getExpiryText(dateStr: string | null | undefined): string {
  if (!dateStr) return t('quest.no_expiry')
  const expires = new Date(dateStr)
  const now = new Date()
  const diff = expires.getTime() - now.getTime()

  const dateText = expires.toLocaleString()

  if (diff < 0) return `${dateText} (${t('quest.expired')})`

  const days = Math.floor(diff / (1000 * 60 * 60 * 24))
  const hours = Math.floor((diff % (1000 * 60 * 60 * 24)) / (1000 * 60 * 60))

  if (days > 0) return t('quest.time_left_days', { date: dateText, days, hours })
  return t('quest.time_left_hours', { date: dateText, hours })
}

function canStartQuest(quest: Quest): boolean {
  // Check if quest is already completed
  if (quest.user_status?.completed_at) return false
  return firstStartableTask(quest) !== null
}

async function startQuest(quest: Quest) {
  if (groupBusy.value) return
  // Blur the focused button before DOM mutation to prevent scroll-to-top
  // when the button is removed from the DOM by the v-else-if condition change.
  if (document.activeElement instanceof HTMLElement) {
    document.activeElement.blur()
  }

  if (questsStore.activeQuestId || startingQuestId.value) return
  
  preparingQuestId.value = quest.id
  try {
  const task = firstStartableTask(quest)
  if (!task?.target) return
  
  const secondsNeeded = task.target
  const initialProgress = firstProgressValue(quest, task.key)
  const taskTypes = getQuestTasks(quest).map(item => item.type)
  const isVideoQuest = isVideoTask(task)
  const isPlayQuest = isDesktopPlayTask(task)
  const isStreamQuest = isStreamTask(task)
  const isActivityQuest = isActivityTask(task)
  
  console.log(`Starting quest: type=${task.type}, target=${secondsNeeded}s, progress=${initialProgress}s`)
  
  if (isVideoQuest) {
    // Video quest - uses video-progress API with timestamp
    await questsStore.startVideo(quest.id, secondsNeeded, initialProgress)
  } else if (isPlayQuest) {
    // Play quests - use Game Simulator logic (one-click)
    const gameName = quest.config.messages.game_title || quest.config.messages.quest_name
    console.log(`Starting play quest for ${gameName}`)
    try {
        // Check if there are multiple simulator-compatible executables — let
        // user choose. Skip exe selection entirely for CDP mode (doesn't need
        // executables)
        if (questsStore.gameQuestMode === 'simulate') {
          const appId = quest.config.application?.id
          if (appId) {
            const capabilities = await questsStore.initPlatformCapabilities()
            if (!capabilities) throw new Error(t('game_sim.platform_capabilities_unavailable'))
            const gamesList = await questsStore.getDetectableGames()
            const game = gamesList.find(g => g.id === appId)
            if (game) {
              const simExes = simulationExesFor(game, capabilities)
              if (simExes.length > 1) {
                // Multiple executables — show selection dialog
                exeSelectOptions.value = simExes.map(e => e.name)
                exeSelectGameName.value = game.name
                pendingPlayQuest.value = { quest, secondsNeeded, initialProgress }
                showExeSelectDialog.value = true
                return // Wait for user selection
              } else if (simExes.length === 0 && !isLinuxHost.value) {
                // No known executables — show custom input dialog
                customExeGameName.value = game.name
                customExeInput.value = ''
                pendingPlayQuest.value = { quest, secondsNeeded, initialProgress }
                showCustomExeDialog.value = true
                return // Wait for user input
              }
              // On Linux an empty list falls through: startPlay raises the
              // recoverable soft error that steers the user to CDP mode.
            }
          }
        }
        await questsStore.startPlay(quest, secondsNeeded, initialProgress)
    } catch (e) {
        toast.error({
          title: t('toast.failed_start_game'),
          description: String(e),
          actions: [{ label: t('toast.open_settings'), onClick: () => navigateToTab('settings', 'quest_behavior') }],
        })
    }
  } else if (isStreamQuest) {
    // Stream quests require actually streaming a game
    toast.info({
      title: t('toast.stream_quest_title'),
      description: t('toast.stream_quest_desc'),
      duration: 0,
      actions: [{ label: t('toast.known'), onClick: () => {} }],
    })
  } else if (isActivityQuest) {
    if (isPlayActivityTask(task)) {
      if (questsStore.gameQuestMode === 'cdp' && !questsStore.cdpAvailable) {
        toast.warning({
          title: t('settings.game_mode_cdp_unavailable'),
          actions: [
            { label: t('header.mode.change_mode'), onClick: () => navigateToTab('settings', 'quest_behavior') },
            { label: t('toast.open_settings'), onClick: () => navigateToTab('settings', 'discord_integration') },
          ],
        })
        return
      }

      try {
        await questsStore.startPlayActivity(quest, secondsNeeded, initialProgress)
      } catch (e) {
        toast.error({ title: t('toast.failed_start_activity'), description: String(e) })
      }
      return
    }

    // Activity quest - requires CDP mode
    if (!questsStore.cdpAvailable) {
      toast.warning({
        title: t('toast.activity_cdp_required'),
        actions: [{ label: t('toast.open_settings'), onClick: () => navigateToTab('settings', 'discord_integration') }],
      })
      return
    }
    // Show the activity launch dialog
    activityLaunchQuest.value = quest
    activityLaunchError.value = null
    showActivityLaunchDialog.value = true
    return // Wait for user to confirm in dialog
  } else {
    // Unknown type - show warning
    toast.error({ title: t('toast.unknown_quest_type', { types: taskTypes.join(', ') || 'none' }) })
  }
  } finally {
    preparingQuestId.value = null
  }
}

// Accept Quest handler
async function acceptQuest(quest: Quest) {
  if (groupBusy.value || acceptingQuest.value) return
  
  try {
    acceptingQuest.value = quest.id
    await acceptQuestApi(quest.id)
    // Update the quest locally without refreshing the entire list
    const now = new Date().toISOString()
    questsStore.updateQuestEnrollment(quest.id, now)
  } catch (error) {
    console.error('Failed to accept quest:', error)
    toast.error({
      title: t('toast.failed_accept'),
      description: String(error),
      actions: [{ label: t('toast.retry'), onClick: () => acceptQuest(quest) }],
    })
  } finally {
    acceptingQuest.value = null
  }
}

// Activity quest launch dialog handlers
async function navigateActivityQuestInDiscord() {
  const quest = activityLaunchQuest.value
  if (!quest || activityNavigatingToDiscord.value) return

  const questPath = `/quest-home#${encodeURIComponent(quest.id)}`
  activityLaunchError.value = null
  activityNavigatingToDiscord.value = true

  try {
    await navigateDiscordSpa(questPath, questsStore.cdpPort)
  } catch (error) {
    console.error('Failed to navigate Discord to quest page:', error)
    activityLaunchError.value = t('home.activity_navigate_error')
  } finally {
    activityNavigatingToDiscord.value = false
  }
}

async function confirmActivityLaunch() {
  const quest = activityLaunchQuest.value
  if (!quest) return

  showActivityLaunchDialog.value = false
  preparingQuestId.value = quest.id
  try {
    await questsStore.startActivity(quest)
  } catch (e) {
    toast.error({ title: t('toast.failed_start_activity'), description: String(e) })
  } finally {
    preparingQuestId.value = null
    activityLaunchQuest.value = null
  }
}

function cancelActivityLaunch() {
  showActivityLaunchDialog.value = false
  activityLaunchQuest.value = null
  activityLaunchError.value = null
  activityNavigatingToDiscord.value = false
}

async function claimReward(quest: Quest) {
  if (groupBusy.value || claimingQuest.value) return
  claimingQuest.value = quest.id
  if (claimedNoticeTimer) clearTimeout(claimedNoticeTimer)
  claimedNoticeQuestId.value = null

  try {
    const result = await openRewardQuest(quest.id, {
      cdpAvailable: questsStore.cdpAvailable,
      cdpPort: questsStore.cdpPort,
      navigate: navigateDiscordSpa,
    })
    if (result === 'navigated') {
      claimedNoticeQuestId.value = quest.id
      claimedNoticeTimer = setTimeout(() => { claimedNoticeQuestId.value = null }, 4000)
    } else {
      toast.info(manualRewardClaimNotice(t))
    }
  } catch (error) {
    console.error('Failed to open Discord quest page:', error)
    toast.error({
      title: t('toast.failed_open_quest'),
      description: String(error),
      actions: [discordIntegrationAction(t)],
    })
  } finally {
    claimingQuest.value = null
  }
}
</script>

<style scoped>
/* Claim notice: fade in, stay, then fade out */
@keyframes noticeLifecycle {
  0% { opacity: 0; transform: translateY(-4px); }
  10% { opacity: 1; transform: translateY(0); }
  75% { opacity: 1; transform: translateY(0); }
  100% { opacity: 0; transform: translateY(-2px); }
}

.notice-fade {
  animation: noticeLifecycle 4s ease forwards;
}

.quest-list-move {
  transition: transform 0.24s ease;
}
.quest-list-enter-active,
.quest-list-leave-active {
  transition: opacity 0.2s ease, transform 0.2s ease;
}
.quest-list-leave-active {
  position: absolute;
  width: 100%;
  pointer-events: none;
}
.quest-list-enter-from,
.quest-list-leave-to {
  opacity: 0;
  transform: translateY(6px);
}
.quest-action-enter-active,
.quest-action-leave-active {
  transition: opacity 0.12s ease, transform 0.12s ease;
}
.quest-action-enter-from,
.quest-action-leave-to {
  opacity: 0;
  transform: translateY(3px);
}
@media (prefers-reduced-motion: reduce) {
  .quest-list-move,
  .quest-list-enter-active,
  .quest-list-leave-active,
  .quest-action-enter-active,
  .quest-action-leave-active {
    transition: none;
  }
  .quest-list-enter-from,
  .quest-list-leave-to,
  .quest-action-enter-from,
  .quest-action-leave-to {
    transform: none;
  }
}
</style>
