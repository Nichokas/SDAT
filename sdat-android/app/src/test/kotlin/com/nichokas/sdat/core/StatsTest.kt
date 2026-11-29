package com.nichokas.sdat.core

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.tonearm_ffi.Discoveries
import uniffi.tonearm_ffi.Leaderboard
import uniffi.tonearm_ffi.Mainstream
import uniffi.tonearm_ffi.StatsCount
import uniffi.tonearm_ffi.StatsDetails
import uniffi.tonearm_ffi.StatsOverview
import uniffi.tonearm_ffi.StatsPeriod
import uniffi.tonearm_ffi.StatsPeriodKind
import uniffi.tonearm_ffi.StatsRange

private val range = StatsRange(0, 7 * 86_400)
private val none = StatsCount(0u, 0u)
private val overview = StatsOverview(range, range, StatsCount(5u, 0u), none, none, none, emptyList(), emptyList(), emptyList(), emptyList())
private val details = StatsDetails(emptyList(), false, 0u, 0u, emptyList(), emptyList(), Discoveries(0f, 0f, 0f, null), emptyList(), emptyList(), Mainstream(0f, null, null))
private val board = Leaderboard(range, emptyList(), emptyList())

/** Answers each call from its queue; an exception in the queue is thrown, and every call is logged. */
private class FakeSource : StatsSource {
    val calls = mutableListOf<String>()
    val overviews = ArrayDeque<Any>()
    val details = ArrayDeque<Any>()
    val boards = ArrayDeque<Any>()
    var overviewGate: CompletableDeferred<Unit>? = null

    private fun <T> next(queue: ArrayDeque<Any>, fallback: T): T {
        @Suppress("UNCHECKED_CAST")
        return when (val v = queue.removeFirstOrNull() ?: fallback) {
            is Exception -> throw v
            else -> v as T
        }
    }

    override suspend fun overview(user: String, period: StatsPeriod): StatsOverview {
        calls += "overview $user ${period.kind} ${period.offset}"
        overviewGate?.await()
        return next(overviews, overview)
    }

    override suspend fun details(user: String, period: StatsPeriod): StatsDetails {
        calls += "details"
        return next(details, com.nichokas.sdat.core.details)
    }

    override suspend fun leaderboard(user: String, period: StatsPeriod): Leaderboard {
        calls += "leaderboard"
        return next(boards, board)
    }
}

class StatsTest {
    private val flashes = mutableListOf<String>()
    private val source = FakeSource()
    private var now = 1_000L
    private fun CoroutineScope.store() = StatsStore(this, source, { flashes += it }, clock = { now })

    @Test fun loadsTheOverviewThenTheRest() = runBlocking {
        val stats = store().period("rj", utcOffsetSecs = 0)
        stats.load()?.join()
        assertEquals(listOf("overview rj WEEK 0", "details", "leaderboard"), source.calls)
        assertEquals(Load.Ready(overview), stats.sections.overview)
        assertEquals(Load.Ready(details), stats.sections.details)
        assertEquals(Load.Ready(board), stats.sections.leaderboard)
        assertEquals(1_000L, stats.sections.updatedAt)
    }

    @Test fun showsNothingButPlaceholdersWhileTheOverviewLoads() = runBlocking {
        source.overviewGate = CompletableDeferred()
        val stats = store().period("rj", 0)
        val job = stats.load()
        yield()
        assertEquals(StatsSections(), stats.sections)
        assertNull(stats.load())
        source.overviewGate!!.complete(Unit)
        job?.join()
        assertTrue(stats.sections.details is Load.Ready)
    }

    @Test fun aFailedOverviewFailsTheRestWithoutAskingForIt() = runBlocking {
        source.overviews += IllegalStateException()
        val stats = store().period("rj", 0)
        stats.load()?.join()
        val failed = Load.Failed("Something went wrong. Please try again.")
        assertEquals(StatsSections(failed, failed, failed), stats.sections)
        assertEquals(listOf("overview rj WEEK 0"), source.calls)
    }

    @Test fun retryFetchesOnlyTheSectionsThatFailed() = runBlocking {
        source.boards += IllegalStateException()
        val stats = store().period("rj", 0)
        stats.load()?.join()
        assertTrue(stats.sections.leaderboard is Load.Failed)
        assertEquals(Load.Ready(details), stats.sections.details)
        source.calls.clear()
        stats.load()?.join()
        assertEquals(listOf("leaderboard"), source.calls)
        assertEquals(Load.Ready(board), stats.sections.leaderboard)
    }

    @Test fun aFailedRefreshKeepsWhatIsShownAndSaysWhy() = runBlocking {
        val stats = store().period("rj", 0)
        stats.load()?.join()
        source.calls.clear()
        source.details += IllegalStateException()
        stats.load(refresh = true)?.join()
        assertEquals(listOf("overview rj WEEK 0", "details", "leaderboard"), source.calls)
        assertEquals(Load.Ready(details), stats.sections.details)
        assertEquals(listOf("Something went wrong. Please try again."), flashes)
        assertTrue(!stats.refreshing)
    }

    @Test fun aFailedRefreshKeepsTheTimeOfTheShownOverview() = runBlocking {
        val stats = store().period("rj", 0)
        stats.load()?.join()
        now = 5_000L
        source.overviews += IllegalStateException()
        source.calls.clear()
        stats.load(refresh = true)?.join()
        assertEquals(1_000L, stats.sections.updatedAt)
        assertEquals(listOf("overview rj WEEK 0"), source.calls)
        assertEquals(listOf("Something went wrong. Please try again."), flashes)
        stats.load(refresh = true)?.join()
        assertEquals(5_000L, stats.sections.updatedAt)
    }

    @Test fun aNewWeekIsNotServedFromTheLastOne() = runBlocking {
        val store = store()
        now = 1_795_996_800_000L // Monday 30 Nov 2026 00:00 UTC
        val thisWeek = store.period("rj", 0)
        now += 6 * 86_400_000L
        assertSame(thisWeek, store.period("rj", 0))
        now += 86_400_000L
        assertNotSame(thisWeek, store.period("rj", 0))
    }

    @Test fun lastFmNetworkTroubleNamesLastFm() = runBlocking {
        source.overviews += java.io.IOException("offline")
        val stats = store().period("rj", 0)
        stats.load()?.join()
        assertEquals(Load.Failed("Can't reach Last.fm. Check your connection."), stats.sections.overview)
    }

    @Test fun eachPeriodIsKeptAndComesBackAsItWas() = runBlocking {
        val store = store()
        val week = store.period("rj", 0)
        week.load()?.join()
        store.selection = store.selection.select(StatsPeriodKind.MONTH)
        val month = store.period("rj", 0)
        assertNotSame(week, month)
        store.selection = store.selection.select(StatsPeriodKind.WEEK)
        assertSame(week, store.period("rj", 0))
        assertEquals(Load.Ready(details), week.sections.details)
        assertNotSame(week, store.period("someone else", 0))
    }

    @Test fun theSelectionNeverGoesPastTheCurrentPeriod() {
        val now = StatsSelection()
        assertSame(now, now.later())
        assertEquals(2u, now.earlier().earlier().offset)
        assertEquals(1u, now.earlier().earlier().later().offset)
        assertEquals(StatsSelection(StatsPeriodKind.YEAR, 0u), now.earlier().select(StatsPeriodKind.YEAR))
        assertEquals(3u, now.earlier().earlier().earlier().select(StatsPeriodKind.WEEK).offset)
    }
}
