package com.nichokas.sdat.ui

import androidx.compose.runtime.Composable
import androidx.compose.ui.tooling.preview.Preview
import com.nichokas.sdat.core.Accent
import com.nichokas.sdat.core.Load
import com.nichokas.sdat.core.RankBy
import com.nichokas.sdat.core.StatsSections
import com.nichokas.sdat.core.StatsSelection
import com.nichokas.sdat.ui.kit.SdatTheme
import java.time.LocalDate
import java.time.ZoneOffset
import uniffi.tonearm_ffi.Decade
import uniffi.tonearm_ffi.Discoveries
import uniffi.tonearm_ffi.FingerprintKind
import uniffi.tonearm_ffi.FingerprintMetric
import uniffi.tonearm_ffi.FriendStats
import uniffi.tonearm_ffi.GenreSeries
import uniffi.tonearm_ffi.Leaderboard
import uniffi.tonearm_ffi.Mainstream
import uniffi.tonearm_ffi.MatchKind
import uniffi.tonearm_ffi.MusicalMatch
import uniffi.tonearm_ffi.StatsBucket
import uniffi.tonearm_ffi.StatsCount
import uniffi.tonearm_ffi.StatsDiscovery
import uniffi.tonearm_ffi.StatsGenres
import uniffi.tonearm_ffi.StatsItem
import uniffi.tonearm_ffi.StatsListening
import uniffi.tonearm_ffi.StatsOverview
import uniffi.tonearm_ffi.StatsRange

/** Fictional listening for previews and screenshots: the week of Monday 23 November 2026, in UTC. */
object StatsFixtures {
    private const val DAY = 86_400L
    private val monday = LocalDate.of(2026, 11, 23).atStartOfDay(ZoneOffset.UTC).toEpochSecond()

    val clock = StatsClock(nowMs = (monday + 5 * DAY + 14 * 3600) * 1000, zone = ZoneOffset.UTC, is24Hour = false)
    val week = StatsRange(monday, monday + 7 * DAY)

    private fun artist(name: String, plays: Int, allTime: Int? = null) = StatsItem(name, "", plays.toUInt(), null, allTime?.toUInt())
    private fun item(name: String, artist: String, plays: Int) = StatsItem(name, artist, plays.toUInt(), null, null)
    private fun count(value: Int, previous: Int) = StatsCount(value.toUInt(), previous.toUInt())

    val overview = StatsOverview(
        range = week,
        previousRange = StatsRange(monday - 7 * DAY, monday),
        scrobbles = count(1284, 937),
        artists = count(312, 279),
        albums = count(401, 371),
        tracks = count(688, 598),
        buckets = listOf(251, 140, 175, 230, 180, 212, 96).mapIndexed { i, n -> StatsBucket(monday + i * DAY, n.toUInt()) },
        topArtists = listOf(
            artist("Mira Lane", 64, 1017), artist("Harbour Kids", 41, 388), artist("Saint Ivory", 37, 610),
            artist("Nova Reyes", 29, 142), artist("The Lanterns", 22, 95), artist("Wren Okafor", 14, 14),
        ),
        topAlbums = listOf(item("Harbour Lights", "Mira Lane", 38), item("Glass Season", "Saint Ivory", 25), item("Low Orbit", "Nova Reyes", 19)),
        topTracks = listOf(
            item("Night Drive", "Mira Lane", 18), item("Paper Moons", "Mira Lane", 14), item("Glasshouse", "Saint Ivory", 12),
            item("Coastline", "Harbour Kids", 11), item("Static Bloom", "Nova Reyes", 10),
        ),
    )

    private fun genre(name: String, vararg shares: Int) = GenreSeries(name, shares.map { it / 400f })

    val listening = StatsListening(
        hours = listOf(8, 3, 1, 0, 0, 0, 2, 6, 14, 20, 22, 24, 28, 14, 19, 31, 52, 48, 45, 63, 57, 41, 30, 17).map { it.toUInt() },
        hoursSampled = false,
        listeningSecs = (3 * DAY + 3 * 3600).toULong(),
        previousListeningSecs = (2 * DAY + 6 * 3600).toULong(),
    )

    val genres = StatsGenres(
        points = (7 downTo 0).map { monday - it * 7 * DAY },
        series = listOf(
            genre("pop", 70, 74, 80, 77, 85, 88, 82, 89),
            genre("electronic", 42, 48, 55, 50, 61, 58, 66, 72),
            genre("indie", 60, 57, 52, 55, 49, 51, 47, 49),
            genre("rock", 35, 40, 38, 44, 41, 46, 50, 44),
            genre("female vocalists", 20, 22, 25, 24, 28, 30, 29, 31),
        ),
    )

    val discovery = StatsDiscovery(
        discoveries = Discoveries(0.18f, 0.30f, 0.28f, artist("Wren Okafor", 14)),
        fingerprint = listOf(
            FingerprintMetric(FingerprintKind.CONSISTENCY, 57f, 81f),
            FingerprintMetric(FingerprintKind.DISCOVERY_RATE, 18f, 15f),
            FingerprintMetric(FingerprintKind.VARIANCE, 37f, 28f),
            FingerprintMetric(FingerprintKind.CONCENTRATION, 25f, 61f),
            FingerprintMetric(FingerprintKind.REPLAY_RATE, 22f, 32f),
        ),
    )

    val decades = listOf(1970 to 22, 1980 to 41, 1990 to 96, 2000 to 133, 2010 to 310, 2020 to 682).map { (year, n) ->
        Decade(year.toUShort(), n.toUInt(), if (year == 2020) "Harbour Lights" else "")
    }

    val mainstream = Mainstream(47f, 47f, "Wren Okafor")

    private fun friend(name: String, scrobbles: Int, artists: Int, rank: Int, previous: Int, top: String, playing: String? = null) =
        FriendStats(name, null, name == "rj", scrobbles.toUInt(), artists.toUInt(), rank.toUInt(), previous.toUInt(), top, playing)

    val leaderboard = Leaderboard(
        range = week,
        entries = listOf(
            friend("Sam", 1612, 288, 1, 2, "Mira Lane"),
            friend("Maya", 1433, 201, 2, 2, "Saint Ivory"),
            friend("rj", 1284, 312, 3, 5, "Mira Lane"),
            friend("Leo", 978, 174, 4, 2, "The Lanterns"),
            friend("Alex", 702, 233, 5, 6, "Nova Reyes"),
            friend("Robin", 655, 98, 6, 5, "Saint Ivory", playing = "Saint Ivory – Glasshouse"),
            friend("Jordan", 412, 120, 7, 7, "Harbour Kids"),
            friend("Kai", 88, 31, 8, 7, "Wren Okafor"),
        ),
        matches = listOf(
            MusicalMatch("Sam", MatchKind.TOP_ARTIST, "Mira Lane", "", null),
            MusicalMatch("Maya", MatchKind.TOP_TRACK, "Night Drive", "Mira Lane", null),
        ),
    )

    val loaded = StatsSections(
        Load.Ready(overview), Load.Ready(listening), Load.Ready(genres), Load.Ready(discovery), Load.Ready(decades),
        Load.Ready(mainstream), Load.Ready(leaderboard), clock.nowMs - 2 * 60_000,
    )
    val loadingSections = StatsSections(Load.Ready(overview), Load.Ready(listening), updatedAt = clock.nowMs)
    val failedSection = loaded.copy(genres = Load.Failed("Last.fm: Rate limit exceeded"), updatedAt = clock.nowMs)
    val failed = StatsSections(Load.Failed("Something went wrong. Please try again."))
}

@Composable
private fun Themed(dark: Boolean = true, content: @Composable () -> Unit) = SdatTheme(Accent.Blue, isDark = dark, content = content)

@Composable
internal fun StatsPreview(sections: StatsSections, selection: StatsSelection = StatsSelection(), dark: Boolean = true) = Themed(dark) {
    StatsPage(selection, sections, StatsFixtures.clock, refreshing = false, onSelect = {}, onRetry = {}, onRefresh = {}, onLeaderboard = {})
}

@Composable
internal fun LeaderboardPreview(leaderboard: Load<Leaderboard>, rankBy: RankBy = RankBy.Scrobbles) = Themed {
    LeaderboardPage(StatsSelection(), leaderboard, StatsFixtures.clock, rankBy, {}, {}, {}, {}, {}, {})
}

@Composable
internal fun ConnectPreview(pending: Boolean = false, error: String? = null) = Themed { StatsConnectPage(pending, error) {} }

@Preview(heightDp = 4200) @Composable private fun StatsLoadedPreview() = StatsPreview(StatsFixtures.loaded)
@Preview(heightDp = 4200) @Composable private fun StatsLightPreview() = StatsPreview(StatsFixtures.loaded, dark = false)
@Preview @Composable private fun StatsLoadingPreview() = StatsPreview(StatsSections())
@Preview(heightDp = 2400) @Composable private fun StatsLoadingSectionsPreview() = StatsPreview(StatsFixtures.loadingSections)
@Preview(heightDp = 4200) @Composable private fun StatsFailedSectionPreview() = StatsPreview(StatsFixtures.failedSection)
@Preview @Composable private fun StatsFailedPreview() = StatsPreview(StatsFixtures.failed)
@Preview @Composable private fun StatsConnectPreview() = ConnectPreview()
@Preview @Composable private fun StatsConnectingPreview() = ConnectPreview(pending = true)
@Preview @Composable private fun LeaderboardLoadedPreview() = LeaderboardPreview(Load.Ready(StatsFixtures.leaderboard))
@Preview @Composable private fun LeaderboardByArtistsPreview() = LeaderboardPreview(Load.Ready(StatsFixtures.leaderboard), RankBy.Artists)
@Preview @Composable private fun LeaderboardLoadingPreview() = LeaderboardPreview(Load.Loading)
@Preview @Composable private fun LeaderboardFailedPreview() = LeaderboardPreview(Load.Failed("Can't reach Last.fm. Check your connection."))
