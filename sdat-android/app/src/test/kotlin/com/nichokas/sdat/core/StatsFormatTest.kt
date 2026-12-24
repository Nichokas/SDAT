package com.nichokas.sdat.core

import java.time.LocalDate
import java.time.ZoneId
import java.time.ZoneOffset
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import uniffi.tonearm_ffi.FingerprintKind
import uniffi.tonearm_ffi.FriendStats
import uniffi.tonearm_ffi.StatsPeriodKind
import uniffi.tonearm_ffi.StatsRange
import uniffi.tonearm_ffi.StatsSource

class StatsFormatTest {
    private val utc: ZoneId = ZoneOffset.UTC
    private fun at(y: Int, m: Int, d: Int, zone: ZoneId = utc) = LocalDate.of(y, m, d).atStartOfDay(zone).toEpochSecond()
    private val today = LocalDate.of(2026, 11, 28)

    @Test fun titlesNameThePeriodRelativeToToday() {
        assertEquals("This week", StatsFmt.title(StatsPeriodKind.WEEK, 0u, today))
        assertEquals("Last month", StatsFmt.title(StatsPeriodKind.MONTH, 1u, today))
        assertEquals("3 weeks ago", StatsFmt.title(StatsPeriodKind.WEEK, 3u, today))
        assertEquals("September", StatsFmt.title(StatsPeriodKind.MONTH, 2u, today))
        assertEquals("December", StatsFmt.title(StatsPeriodKind.MONTH, 11u, today))
        assertEquals("2024", StatsFmt.title(StatsPeriodKind.YEAR, 2u, today))
    }

    @Test fun rangesEndOnTheirLastDayAndRepeatOnlyWhatChanges() {
        assertEquals("23 – 29 Nov 2026", StatsFmt.range(StatsRange(at(2026, 11, 23), at(2026, 11, 30)), utc))
        assertEquals("30 Nov – 6 Dec 2026", StatsFmt.range(StatsRange(at(2026, 11, 30), at(2026, 12, 7)), utc))
        assertEquals("29 Dec 2025 – 4 Jan 2026", StatsFmt.range(StatsRange(at(2025, 12, 29), at(2026, 1, 5)), utc))
        assertEquals("1 Jan – 31 Dec 2026", StatsFmt.range(StatsRange(at(2026, 1, 1), at(2027, 1, 1)), utc))
    }

    @Test fun rangesFollowThePeriodsZone() {
        val tokyo = ZoneOffset.ofHours(9)
        assertEquals("23 – 29 Nov 2026", StatsFmt.range(StatsRange(at(2026, 11, 23, tokyo), at(2026, 11, 30, tokyo)), tokyo))
    }

    @Test fun changesCompareWithThePreviousPeriod() {
        assertEquals(37, StatsFmt.change(1284u, 937u))
        assertEquals(-50, StatsFmt.change(5u, 10u))
        assertNull(StatsFmt.change(12u, 0u))
        assertEquals("+12%", StatsFmt.signed(12))
        assertEquals("−8%", StatsFmt.signed(-8))
        assertEquals("0%", StatsFmt.signed(0))
    }

    @Test fun durationsUseTheLargestUnits() {
        assertEquals("3 d 3 h", StatsFmt.duration((3 * 86_400 + 3 * 3600 + 59).toULong()))
        assertEquals("5 h 20 min", StatsFmt.duration((5 * 3600 + 20 * 60).toULong()))
        assertEquals("45 min", StatsFmt.duration((45 * 60).toULong()))
        assertEquals("0 min", StatsFmt.duration(0u))
    }

    @Test fun hoursFollowTheDevicesClock() {
        assertEquals("12 AM", StatsFmt.hour(0, is24 = false))
        assertEquals("7 PM", StatsFmt.hour(19, is24 = false))
        assertEquals("19:00", StatsFmt.hour(19, is24 = true))
        assertEquals("7–8 PM", StatsFmt.hourSpan(19, is24 = false))
        assertEquals("11 AM–12 PM", StatsFmt.hourSpan(11, is24 = false))
        assertEquals("11 PM–12 AM", StatsFmt.hourSpan(23, is24 = false))
        assertEquals("23–00", StatsFmt.hourSpan(23, is24 = true))
    }

    @Test fun ordinals() {
        assertEquals(listOf("1st", "2nd", "3rd", "4th", "11th", "12th", "13th", "21st", "102nd"), listOf(1, 2, 3, 4, 11, 12, 13, 21, 102).map(StatsFmt::ordinal))
    }

    @Test fun barLabelsFitEachPeriod() {
        assertEquals("Mon", StatsFmt.bucketLabel(StatsPeriodKind.WEEK, at(2026, 11, 23), utc))
        assertEquals(listOf("1", "", "8"), listOf(1, 2, 8).map { StatsFmt.bucketLabel(StatsPeriodKind.MONTH, at(2026, 11, it), utc) })
        assertEquals("M", StatsFmt.bucketLabel(StatsPeriodKind.YEAR, at(2026, 3, 1), utc))
        assertEquals("Mon 23 Nov", StatsFmt.bucketName(StatsPeriodKind.WEEK, at(2026, 11, 23), utc))
        assertEquals("March", StatsFmt.bucketName(StatsPeriodKind.YEAR, at(2026, 3, 1), utc))
    }

    @Test fun theDailyAverageOfTheCurrentPeriodCountsOnlyTheDaysSoFar() {
        val week = StatsRange(at(2026, 11, 23), at(2026, 11, 30))
        // Saturday afternoon: five full days and part of a sixth.
        assertEquals(100u, StatsFmt.dailyAverage(600u, week, at(2026, 11, 28) + 14 * 3600))
        assertEquals(100u, StatsFmt.dailyAverage(700u, week, at(2027, 1, 1)))
        assertEquals(42u, StatsFmt.dailyAverage(42u, week, at(2026, 11, 23)))
    }

    @Test fun comparisonsNameThePeriodBeforeTheSelectedOne() {
        assertEquals("Last week", StatsFmt.previous(StatsPeriodKind.WEEK, 0u))
        assertEquals("Previous month", StatsFmt.previous(StatsPeriodKind.MONTH, 1u))
        assertEquals("Previous year", StatsFmt.previous(StatsPeriodKind.YEAR, 3u))
    }

    @Test fun fingerprintNotesFollowThePeriod() {
        assertEquals("How much your days differ from each other", StatsFmt.fingerprintNote(FingerprintKind.VARIANCE, StatsPeriodKind.WEEK))
        assertEquals("How much your days differ from each other", StatsFmt.fingerprintNote(FingerprintKind.VARIANCE, StatsPeriodKind.MONTH))
        assertEquals("How much your months differ from each other", StatsFmt.fingerprintNote(FingerprintKind.VARIANCE, StatsPeriodKind.YEAR))
        assertEquals("How evenly you listen across the month", StatsFmt.fingerprintNote(FingerprintKind.CONSISTENCY, StatsPeriodKind.MONTH))
    }

    @Test fun scoreChangesNameThePreviousPeriod() {
        assertEquals("Same as last week", StatsFmt.scoreChange(47.2f, 46.9f, StatsPeriodKind.WEEK, 0u))
        assertEquals("Up 5 from last month", StatsFmt.scoreChange(52f, 47f, StatsPeriodKind.MONTH, 0u))
        assertEquals("Down 3 from last year", StatsFmt.scoreChange(44f, 47f, StatsPeriodKind.YEAR, 0u))
        assertEquals("Down 5 from previous week", StatsFmt.scoreChange(40f, 45f, StatsPeriodKind.WEEK, 2u))
        assertNull(StatsFmt.scoreChange(44f, null, StatsPeriodKind.YEAR, 0u))
    }

    @Test fun statsComeFromLastFmOnlyWhenAskedForAndConnected() {
        assertEquals(StatsSource.LastFm("rj"), statsSource(true, "rj"))
        assertEquals(StatsSource.Device, statsSource(false, "rj"))
        assertEquals(StatsSource.Device, statsSource(true, "Last.fm"))
        assertEquals(StatsSource.Device, statsSource(true, null))
        assertEquals(StatsSource.Device, statsSource(true, ""))
    }
}

class LeaderboardTest {
    private fun friend(name: String, scrobbles: Int, artists: Int, rank: Int, previous: Int, you: Boolean = false) =
        FriendStats(name, null, you, scrobbles.toUInt(), artists.toUInt(), rank.toUInt(), previous.toUInt(), null, null)

    private val entries = listOf(
        friend("Maya", 1433, 201, 2, 2),
        friend("Sam", 1612, 288, 1, 2),
        friend("rj", 1284, 312, 3, 5, you = true),
        friend("Leo", 978, 201, 4, 1),
    )

    @Test fun byScrobblesUsesTheCoresRanksAndTheirMovement() {
        val rows = ranking(entries, RankBy.Scrobbles)
        assertEquals(listOf("Sam", "Maya", "rj", "Leo"), rows.map { it.friend.name })
        assertEquals(listOf(1612u, 1433u, 1284u, 978u), rows.map { it.value })
        assertEquals(listOf(1, 0, 2, -3), rows.map { it.moved })
    }

    @Test fun byArtistsRanksOnArtistsWithTiesByNameAndNoMovement() {
        val rows = ranking(entries, RankBy.Artists)
        assertEquals(listOf("rj", "Sam", "Leo", "Maya"), rows.map { it.friend.name })
        assertEquals(listOf(1, 2, 3, 4), rows.map { it.rank })
        assertEquals(listOf(null, null, null, null), rows.map { it.moved })
    }

    @Test fun theStandingSaysWhoIsAheadAndHowFar() {
        val s = standing(ranking(entries, RankBy.Scrobbles), RankBy.Scrobbles, StatsPeriodKind.WEEK, 0u)!!
        assertEquals("3rd", s.place)
        assertEquals("You’re 3rd of 4", s.headline)
        assertEquals("Up 2 places since last week", s.movement)
        assertEquals("149 scrobbles behind Maya", s.gap)
    }

    @Test fun theLeaderIsAheadOfTheSecond() {
        val s = standing(ranking(entries, RankBy.Artists), RankBy.Artists, StatsPeriodKind.MONTH, 0u)!!
        assertEquals("1st", s.place)
        assertNull(s.movement)
        assertEquals("Ahead of Sam by 24 artists", s.gap)
    }

    @Test fun aTieSaysSo() {
        val tied = listOf(friend("Ana", 10, 5, 1, 1), friend("rj", 10, 5, 2, 3, you = true))
        val s = standing(ranking(tied, RankBy.Scrobbles), RankBy.Scrobbles, StatsPeriodKind.WEEK, 0u)!!
        assertEquals("Tied with Ana", s.gap)
        assertEquals("Up 1 place since last week", s.movement)
    }

    @Test fun aloneThereIsNobodyToCompareWith() {
        val s = standing(ranking(listOf(friend("rj", 10, 5, 1, 1, you = true)), RankBy.Scrobbles), RankBy.Scrobbles, StatsPeriodKind.WEEK, 0u)!!
        assertEquals("Same place as last week", s.movement)
        assertNull(s.gap)
    }

    @Test fun anEarlierPeriodsMovementIsSinceThePeriodBeforeIt() {
        val s = standing(ranking(entries, RankBy.Scrobbles), RankBy.Scrobbles, StatsPeriodKind.WEEK, 3u)!!
        assertEquals("Up 2 places since previous week", s.movement)
    }

    @Test fun thePreviewKeepsTheUserInItsLastRow() {
        val many = (1..8).map { friend("f$it", 100 - it, 1, it, it, you = it == 7) }
        assertEquals(listOf("f1", "f2", "f3", "f7"), friendsPreview(ranking(many, RankBy.Scrobbles)).map { it.friend.name })
        val near = (1..8).map { friend("f$it", 100 - it, 1, it, it, you = it == 2) }
        assertEquals(listOf("f1", "f2", "f3", "f4"), friendsPreview(ranking(near, RankBy.Scrobbles)).map { it.friend.name })
    }
}
