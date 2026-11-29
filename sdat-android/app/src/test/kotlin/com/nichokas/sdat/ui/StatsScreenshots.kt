package com.nichokas.sdat.ui

import com.nichokas.sdat.core.Load
import com.nichokas.sdat.core.RankBy
import com.nichokas.sdat.core.StatsSections
import org.junit.Test
import org.robolectric.annotation.Config

/** Tall enough for the whole Stats page, so one image shows every section. */
@Config(qualifiers = "w412dp-h4300dp-hdpi")
class StatsScreenshots : Screenshots() {
    @Test fun loaded() = snap("stats-loaded") { StatsPreview(StatsFixtures.loaded) }
    @Test fun loadedLight() = snap("stats-loaded-light") { StatsPreview(StatsFixtures.loaded, dark = false) }
    @Test fun loading() = snap("stats-loading") { StatsPreview(StatsSections()) }
    @Test fun sectionsLoading() = snap("stats-sections-loading") { StatsPreview(StatsFixtures.loadingSections) }
    @Test fun sectionFailed() = snap("stats-section-failed") { StatsPreview(StatsFixtures.failedSection) }
    @Test fun failed() = snap("stats-failed") { StatsPreview(StatsFixtures.failed) }
}

@Config(qualifiers = "w412dp-h915dp-hdpi")
class StatsPhoneScreenshots : Screenshots() {
    @Test fun connect() = snap("stats-connect") { ConnectPreview() }
    @Test fun connecting() = snap("stats-connecting") { ConnectPreview(pending = true, error = null) }
    @Test fun connectFailed() = snap("stats-connect-failed") { ConnectPreview(error = "Last.fm didn't confirm the connection. Try again.") }
    @Test fun leaderboard() = snap("leaderboard") { LeaderboardPreview(Load.Ready(StatsFixtures.leaderboard)) }
    @Test fun leaderboardByArtists() = snap("leaderboard-artists") { LeaderboardPreview(Load.Ready(StatsFixtures.leaderboard), RankBy.Artists) }
    @Test fun leaderboardLoading() = snap("leaderboard-loading") { LeaderboardPreview(Load.Loading) }
    @Test fun leaderboardFailed() = snap("leaderboard-failed") { LeaderboardPreview(Load.Failed("Can't reach Last.fm. Check your connection.")) }
}
