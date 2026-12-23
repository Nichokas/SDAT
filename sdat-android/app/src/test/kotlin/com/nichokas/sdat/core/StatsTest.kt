package com.nichokas.sdat.core

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.tonearm_ffi.Decade
import uniffi.tonearm_ffi.Discoveries
import uniffi.tonearm_ffi.Leaderboard
import uniffi.tonearm_ffi.Mainstream
import uniffi.tonearm_ffi.StatsCount
import uniffi.tonearm_ffi.StatsDiscovery
import uniffi.tonearm_ffi.StatsGenres
import uniffi.tonearm_ffi.StatsListening
import uniffi.tonearm_ffi.StatsOverview
import uniffi.tonearm_ffi.StatsPeriod
import uniffi.tonearm_ffi.StatsPeriodKind
import uniffi.tonearm_ffi.StatsRange
import uniffi.tonearm_ffi.StatsSource

private val range = StatsRange(0, 7 * 86_400)
private val none = StatsCount(0u, 0u)
private val overview = StatsOverview(range, range, StatsCount(5u, 0u), none, none, none, emptyList(), emptyList(), emptyList(), emptyList())
private val listening = StatsListening(emptyList(), false, 0u, 0u)
private val genres = StatsGenres(emptyList(), emptyList())
private val discovery = StatsDiscovery(Discoveries(0f, 0f, 0f, null), emptyList())
private val decades = emptyList<Decade>()
private val mainstream = Mainstream(0f, null, null)
private val board = Leaderboard(range, emptyList(), emptyList())
private val belowTheOverview = listOf("listening", "genres", "discovery", "decades", "mainstream", "leaderboard")

/** Answers each call from its queue; an exception in the queue is thrown, and every call is logged. */
private class FakeSource : StatsApi {
    val calls = mutableListOf<String>()
    val overviews = ArrayDeque<Any>()
    val failures = mutableMapOf<String, ArrayDeque<Exception>>()
    var overviewGate: CompletableDeferred<Unit>? = null
    val gates = mutableMapOf<String, CompletableDeferred<Unit>>()

    fun fail(section: String, e: Exception = IllegalStateException()) = failures.getOrPut(section) { ArrayDeque() }.add(e)

    private suspend fun <T> answer(section: String, value: T): T {
        calls += section
        gates[section]?.await()
        failures[section]?.removeFirstOrNull()?.let { throw it }
        return value
    }

    override suspend fun overview(source: StatsSource, period: StatsPeriod): StatsOverview {
        val who = (source as? StatsSource.LastFm)?.user ?: "device"
        calls += "overview $who ${period.kind} ${period.offset}"
        overviewGate?.await()
        return when (val v = overviews.removeFirstOrNull() ?: overview) {
            is Exception -> throw v
            else -> v as StatsOverview
        }
    }

    override suspend fun listening(source: StatsSource, period: StatsPeriod) = answer("listening", listening)
    override suspend fun genres(user: String, period: StatsPeriod) = answer("genres", genres)
    override suspend fun discovery(source: StatsSource, period: StatsPeriod) = answer("discovery", discovery)
    override suspend fun decades(source: StatsSource, period: StatsPeriod) = answer("decades", decades)
    override suspend fun mainstream(user: String, period: StatsPeriod) = answer("mainstream", mainstream)
    override suspend fun leaderboard(user: String, period: StatsPeriod) = answer("leaderboard", board)
}

private val rj = StatsSource.LastFm("rj")

class StatsTest {
    private val flashes = mutableListOf<String>()
    private val source = FakeSource()
    private var now = 1_000L
    private fun CoroutineScope.store() = StatsStore(this, { source }, { flashes += it }, clock = { now })

    @Test fun loadsTheOverviewThenTheRestTopToBottom() = runBlocking {
        val stats = store().period(rj, utcOffsetSecs = 0)
        stats.load()?.join()
        assertEquals(listOf("overview rj WEEK 0") + belowTheOverview, source.calls)
        val all = StatsSections(
            Load.Ready(overview), Load.Ready(listening), Load.Ready(genres), Load.Ready(discovery), Load.Ready(decades),
            Load.Ready(mainstream), Load.Ready(board), 1_000L,
        )
        assertEquals(all, stats.sections)
    }

    @Test fun aFailedSectionDoesNotStopTheOnesBelow() = runBlocking {
        source.fail("genres")
        val stats = store().period(rj, 0)
        stats.load()?.join()
        assertEquals(listOf("overview rj WEEK 0") + belowTheOverview, source.calls)
        assertTrue(stats.sections.genres is Load.Failed)
        assertEquals(Load.Ready(discovery), stats.sections.discovery)
        assertEquals(Load.Ready(board), stats.sections.leaderboard)
    }

    @Test fun showsNothingButPlaceholdersWhileTheOverviewLoads() = runBlocking {
        source.overviewGate = CompletableDeferred()
        val stats = store().period(rj, 0)
        val job = stats.load()
        yield()
        assertEquals(StatsSections(), stats.sections)
        assertNull(stats.load())
        source.overviewGate!!.complete(Unit)
        job?.join()
        assertTrue(stats.sections.leaderboard is Load.Ready)
    }

    @Test fun resetStopsAQueuedLoadAndAnOverviewThatFinishesAfterSignOut() = runBlocking {
        val gate = CompletableDeferred<Unit>()
        source.overviewGate = gate
        val blockedSource = object : StatsApi by source {
            override suspend fun overview(source: StatsSource, period: StatsPeriod) =
                withContext(NonCancellable) { this@StatsTest.source.overview(source, period) }
        }
        val store = StatsStore(this, { blockedSource }, {})
        val old = store.period(rj, 0)
        val running = old.load()!!
        yield()
        assertEquals(listOf("overview rj WEEK 0"), source.calls)
        store.selection = store.selection.earlier()
        val queued = store.period(rj, 0).load()!!

        store.reset()
        gate.complete(Unit)
        running.join()
        queued.join()
        assertTrue(running.isCancelled)
        assertTrue(queued.isCancelled)
        assertEquals(listOf("overview rj WEEK 0"), source.calls)
        assertEquals(StatsSections(), old.sections)
        assertNull(old.reload())

        val fresh = store.period(rj, 0)
        assertNotSame(old, fresh)
        source.calls.clear()
        fresh.load()!!.join()
        assertEquals(listOf("overview rj WEEK 0") + belowTheOverview, source.calls)
        assertEquals(Load.Ready(board), fresh.sections.leaderboard)
    }

    @Test fun aFailedOverviewFailsTheRestWithoutAskingForIt() = runBlocking {
        source.overviews += IllegalStateException()
        val stats = store().period(rj, 0)
        stats.load()?.join()
        val failed = Load.Failed("Something went wrong. Please try again.")
        assertEquals(StatsSections(failed, failed, failed, failed, failed, failed, failed), stats.sections)
        assertEquals(listOf("overview rj WEEK 0"), source.calls)
    }

    @Test fun retryFetchesOnlyTheSectionsThatFailed() = runBlocking {
        source.fail("leaderboard")
        val stats = store().period(rj, 0)
        stats.load()?.join()
        assertTrue(stats.sections.leaderboard is Load.Failed)
        assertEquals(Load.Ready(mainstream), stats.sections.mainstream)
        source.calls.clear()
        stats.reload()!!.join()
        assertEquals(listOf("leaderboard"), source.calls)
        assertEquals(Load.Ready(board), stats.sections.leaderboard)
    }

    @Test fun aRetryDoesNotWaitForTheSectionsStillLoading() = runBlocking {
        source.fail("genres")
        val decadesGate = CompletableDeferred<Unit>().also { source.gates["decades"] = it }
        val stats = store().period(rj, 0)
        val first = stats.load()!!
        while ("decades" !in source.calls) yield()
        assertTrue(stats.sections.genres is Load.Failed)
        source.calls.clear()
        val retry = stats.reload()!!
        while ("decades" !in source.calls) yield()
        decadesGate.complete(Unit)
        retry.join()
        assertTrue(first.isCancelled)
        assertEquals(listOf("genres", "decades", "mainstream", "leaderboard"), source.calls)
        assertEquals(Load.Ready(genres), stats.sections.genres)
        assertEquals(Load.Ready(board), stats.sections.leaderboard)
    }

    @Test fun aFailedRefreshKeepsWhatIsShownAndSaysWhy() = runBlocking {
        val stats = store().period(rj, 0)
        stats.load()?.join()
        source.calls.clear()
        source.fail("listening")
        stats.reload(refresh = true)!!.join()
        assertEquals(listOf("overview rj WEEK 0") + belowTheOverview, source.calls)
        assertEquals(Load.Ready(listening), stats.sections.listening)
        assertEquals(listOf("Something went wrong. Please try again."), flashes)
        assertTrue(!stats.refreshing)
    }

    @Test fun aFailedRefreshKeepsTheTimeOfTheShownOverview() = runBlocking {
        val stats = store().period(rj, 0)
        stats.load()?.join()
        now = 5_000L
        source.overviews += IllegalStateException()
        source.calls.clear()
        stats.reload(refresh = true)!!.join()
        assertEquals(1_000L, stats.sections.updatedAt)
        assertEquals(listOf("overview rj WEEK 0"), source.calls)
        assertEquals(listOf("Something went wrong. Please try again."), flashes)
        stats.reload(refresh = true)!!.join()
        assertEquals(5_000L, stats.sections.updatedAt)
    }

    @Test fun aNewWeekIsNotServedFromTheLastOne() = runBlocking {
        val store = store()
        now = 1_795_996_800_000L // Monday 30 Nov 2026 00:00 UTC
        val thisWeek = store.period(rj, 0)
        now += 6 * 86_400_000L
        assertSame(thisWeek, store.period(rj, 0))
        now += 86_400_000L
        assertNotSame(thisWeek, store.period(rj, 0))
    }

    @Test fun lastFmNetworkTroubleNamesLastFm() = runBlocking {
        source.overviews += java.io.IOException("offline")
        val stats = store().period(rj, 0)
        stats.load()?.join()
        assertEquals(Load.Failed("Can't reach Last.fm. Check your connection."), stats.sections.overview)
    }

    @Test fun theDeviceSkipsWhatOnlyLastFmHas() = runBlocking {
        val stats = store().period(StatsSource.Device, 0)
        stats.load()?.join()
        assertEquals(listOf("overview device WEEK 0", "listening", "discovery", "decades"), source.calls)
        assertEquals(Load.Ready(decades), stats.sections.decades)
    }

    @Test fun theDeviceReadsItsPlaysAgainOnEachVisit() = runBlocking {
        val stats = store().period(StatsSource.Device, 0)
        stats.load()?.join()
        source.calls.clear()
        stats.load()?.join()
        assertEquals(listOf("overview device WEEK 0", "listening", "discovery", "decades"), source.calls)
        assertEquals(false, stats.refreshing)
    }

    @Test fun aSyncThatBringsPlaysReloadsTheShownStats() = runBlocking {
        val store = store()
        assertNull("never shown", store.reloadDevice())
        val stats = store.period(StatsSource.Device)
        stats.load()?.join()
        source.calls.clear()
        var reload: Job? = null
        suspend fun sync(changed: Boolean) = syncStats({ "drive" }, {}, { reload = store.reloadDevice() }, { flashes += it }) { changed }

        sync(false)
        assertNull(reload)

        val synced = overview.copy(scrobbles = StatsCount(9u, 0u))
        source.overviews += synced
        source.overviewGate = CompletableDeferred()
        sync(true)
        assertNotNull(reload)
        while (source.calls.isEmpty()) yield()
        assertEquals(Load.Ready(overview), stats.sections.overview)
        assertEquals(false, stats.refreshing)
        source.overviewGate!!.complete(Unit)
        reload!!.join()
        assertEquals(Load.Ready(synced), stats.sections.overview)
        assertEquals(emptyList<String>(), flashes)
    }

    @Test fun deviceTroubleDoesNotNameLastFm() = runBlocking {
        source.overviews += java.io.IOException("disk")
        val stats = store().period(StatsSource.Device, 0)
        stats.load()?.join()
        assertEquals(Load.Failed("Couldn't read the plays on this device."), stats.sections.overview)
    }

    @Test fun eachPeriodIsKeptAndComesBackAsItWas() = runBlocking {
        val store = store()
        val week = store.period(rj, 0)
        week.load()?.join()
        store.selection = store.selection.select(StatsPeriodKind.MONTH)
        val month = store.period(rj, 0)
        assertNotSame(week, month)
        store.selection = store.selection.select(StatsPeriodKind.WEEK)
        assertSame(week, store.period(rj, 0))
        assertEquals(Load.Ready(discovery), week.sections.discovery)
        assertNotSame(week, store.period(StatsSource.LastFm("someone else"), 0))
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
