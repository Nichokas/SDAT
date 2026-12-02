package com.nichokas.sdat.core

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.IOException
import java.time.DayOfWeek
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.ZoneOffset
import java.time.temporal.TemporalAdjusters
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.Decade
import uniffi.tonearm_ffi.FfiException
import uniffi.tonearm_ffi.Leaderboard
import uniffi.tonearm_ffi.Mainstream
import uniffi.tonearm_ffi.StatsDiscovery
import uniffi.tonearm_ffi.StatsGenres
import uniffi.tonearm_ffi.StatsListening
import uniffi.tonearm_ffi.StatsOverview
import uniffi.tonearm_ffi.StatsPeriod
import uniffi.tonearm_ffi.StatsPeriodKind
import uniffi.tonearm_ffi.lastfmLeaderboard
import uniffi.tonearm_ffi.lastfmStatsDecades
import uniffi.tonearm_ffi.lastfmStatsDiscovery
import uniffi.tonearm_ffi.lastfmStatsGeneration
import uniffi.tonearm_ffi.lastfmStatsGenres
import uniffi.tonearm_ffi.lastfmStatsListening
import uniffi.tonearm_ffi.lastfmStatsMainstream
import uniffi.tonearm_ffi.lastfmStatsOverview

/** One section of the Stats screen: each loads, fails and retries on its own. */
sealed interface Load<out T> {
    data object Loading : Load<Nothing>
    data class Failed(val message: String) : Load<Nothing>
    data class Ready<out T>(val value: T) : Load<T>
}

val <T> Load<T>.value: T? get() = (this as? Load.Ready)?.value

private fun <T> Load<T>.orFailed(failure: Load.Failed): Load<T> = if (this is Load.Ready) this else failure

/** What the Stats screen shows for one period, in page order. [updatedAt] is when the overview last arrived, in ms. */
data class StatsSections(
    val overview: Load<StatsOverview> = Load.Loading,
    val listening: Load<StatsListening> = Load.Loading,
    val genres: Load<StatsGenres> = Load.Loading,
    val discovery: Load<StatsDiscovery> = Load.Loading,
    val decades: Load<List<Decade>> = Load.Loading,
    val mainstream: Load<Mainstream> = Load.Loading,
    val leaderboard: Load<Leaderboard> = Load.Loading,
    val updatedAt: Long? = null,
)

interface StatsSource {
    suspend fun overview(user: String, period: StatsPeriod): StatsOverview
    suspend fun listening(user: String, period: StatsPeriod): StatsListening
    suspend fun genres(user: String, period: StatsPeriod): StatsGenres
    suspend fun discovery(user: String, period: StatsPeriod): StatsDiscovery
    suspend fun decades(user: String, period: StatsPeriod): List<Decade>
    suspend fun mainstream(user: String, period: StatsPeriod): Mainstream
    suspend fun leaderboard(user: String, period: StatsPeriod): Leaderboard
}

private class LastFmStats : StatsSource {
    private val generation = lastfmStatsGeneration()

    override suspend fun overview(user: String, period: StatsPeriod) = lastfmStatsOverview(generation, user, period)
    override suspend fun listening(user: String, period: StatsPeriod) = lastfmStatsListening(generation, user, period)
    override suspend fun genres(user: String, period: StatsPeriod) = lastfmStatsGenres(generation, user, period)
    override suspend fun discovery(user: String, period: StatsPeriod) = lastfmStatsDiscovery(generation, user, period)
    override suspend fun decades(user: String, period: StatsPeriod) = lastfmStatsDecades(generation, user, period)
    override suspend fun mainstream(user: String, period: StatsPeriod) = lastfmStatsMainstream(generation, user, period)
    override suspend fun leaderboard(user: String, period: StatsPeriod) = lastfmLeaderboard(generation, user, period)
}

/** The period picked on the Stats screen and its leaderboard; [offset] 0 is the current one. */
data class StatsSelection(val kind: StatsPeriodKind = StatsPeriodKind.WEEK, val offset: UInt = 0u) {
    val canGoLater: Boolean get() = offset > 0u

    fun select(kind: StatsPeriodKind) = if (kind == this.kind) this else StatsSelection(kind)
    fun earlier() = copy(offset = offset + 1u)
    fun later() = if (canGoLater) copy(offset = offset - 1u) else this
}

/**
 * One period of one Last.fm user: the overview first, then the other sections one after the other in page order.
 * The core sends only a few Last.fm requests at a time, so the cards further up would otherwise wait for lookups
 * made for the ones below. A reload fetches only the sections that are not ready, unless forced by a refresh, which keeps what is shown
 * until the new data arrives and reports a failure through [onRefreshError] instead of replacing it.
 */
class PeriodStats(
    private val user: String,
    val period: StatsPeriod,
    private val scope: CoroutineScope,
    private val source: StatsSource,
    private val onRefreshError: (String) -> Unit,
    private val clock: () -> Long,
) {
    var sections by mutableStateOf(StatsSections())
        private set
    var refreshing by mutableStateOf(false)
        private set
    private var job: Job? = null
    private var valid = true

    /** Does nothing while a load runs. */
    fun load(): Job? = if (job?.isActive == true) null else start(refresh = false)

    /** Replaces a running load: the sections load one after the other, so a retry or refresh would wait for all of them. */
    fun reload(refresh: Boolean = false): Job? {
        job?.cancel()
        return start(refresh)
    }

    internal fun invalidate() {
        valid = false
        job?.cancel()
        sections = StatsSections()
        refreshing = false
    }

    private fun start(refresh: Boolean): Job? {
        if (!valid) return null
        refreshing = refresh
        return scope.launch {
            try {
                val shown = sections.overview
                val overview = section(shown, refresh, { sections = sections.copy(overview = it) }) { source.overview(user, period) }
                if (overview is Load.Failed) {
                    // The rest waits for the overview, so a page showing only them (the leaderboard) gets its error too.
                    sections = sections.copy(
                        listening = sections.listening.orFailed(overview),
                        genres = sections.genres.orFailed(overview),
                        discovery = sections.discovery.orFailed(overview),
                        decades = sections.decades.orFailed(overview),
                        mainstream = sections.mainstream.orFailed(overview),
                        leaderboard = sections.leaderboard.orFailed(overview),
                    )
                }
                // A failed refresh hands back what was shown: it keeps its time, and the rest would fail the same way.
                if (overview !is Load.Ready || (refresh && overview === shown)) return@launch
                if (overview !== shown || sections.updatedAt == null) sections = sections.copy(updatedAt = clock())
                section(sections.listening, refresh, { sections = sections.copy(listening = it) }) { source.listening(user, period) }
                section(sections.genres, refresh, { sections = sections.copy(genres = it) }) { source.genres(user, period) }
                section(sections.discovery, refresh, { sections = sections.copy(discovery = it) }) { source.discovery(user, period) }
                section(sections.decades, refresh, { sections = sections.copy(decades = it) }) { source.decades(user, period) }
                section(sections.mainstream, refresh, { sections = sections.copy(mainstream = it) }) { source.mainstream(user, period) }
                section(sections.leaderboard, refresh, { sections = sections.copy(leaderboard = it) }) { source.leaderboard(user, period) }
            } finally {
                // A replaced load ends after its successor started, and must not end that one's refresh.
                if (job === coroutineContext.job) refreshing = false
            }
        }.also { job = it }
    }

    private suspend fun <T> section(current: Load<T>, refresh: Boolean, set: (Load<T>) -> Unit, fetch: suspend () -> T): Load<T> {
        if (current is Load.Ready && !refresh) return current
        if (current !is Load.Ready) set(Load.Loading)
        val next = try {
            Load.Ready(fetch())
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            currentCoroutineContext().ensureActive()
            val message = lastFmMessage(e)
            if (current is Load.Ready) {
                onRefreshError(message)
                current
            } else {
                Load.Failed(message)
            }
        }
        currentCoroutineContext().ensureActive()
        set(next)
        return next
    }
}

/** Every period opened in the current session stays in memory, so switching back to one shows it at once. */
class StatsStore(
    private val scope: CoroutineScope,
    private val source: () -> StatsSource,
    private val onRefreshError: (String) -> Unit,
    private val clock: () -> Long = System::currentTimeMillis,
) {
    var selection by mutableStateOf(StatsSelection())
    private var periods by mutableStateOf(mutableMapOf<Triple<String, StatsPeriod, LocalDate>, PeriodStats>())

    fun reset() {
        periods.values.forEach(PeriodStats::invalidate)
        periods = mutableMapOf()
        selection = StatsSelection()
    }

    /**
     * The selected period of [user]; the caller starts its [PeriodStats.load]. Keyed by when the current period
     * started too, because an offset names a different week, month or year once a new one begins.
     */
    fun period(user: String, utcOffsetSecs: Int = localUtcOffset()): PeriodStats {
        val period = StatsPeriod(selection.kind, selection.offset, utcOffsetSecs)
        val today = Instant.ofEpochMilli(clock()).atOffset(ZoneOffset.ofTotalSeconds(utcOffsetSecs)).toLocalDate()
        return periods.getOrPut(Triple(user, period, currentStart(selection.kind, today))) {
            PeriodStats(user, period, scope, source(), onRefreshError, clock)
        }
    }

    private fun currentStart(kind: StatsPeriodKind, today: LocalDate): LocalDate = when (kind) {
        StatsPeriodKind.WEEK -> today.with(TemporalAdjusters.previousOrSame(DayOfWeek.MONDAY))
        StatsPeriodKind.MONTH -> today.withDayOfMonth(1)
        StatsPeriodKind.YEAR -> today.withDayOfYear(1)
    }
}

val Stats: StatsStore by lazy { StatsStore(MainScope(), ::LastFmStats, Chrome::flash) }

fun localUtcOffset(): Int = ZoneId.systemDefault().rules.getOffset(Instant.now()).totalSeconds

/** [friendlyMessage] names TIDAL for network trouble; these calls go to Last.fm. */
private fun lastFmMessage(e: Exception): String = when (e) {
    is FfiException.Network, is IOException -> "Can't reach Last.fm. Check your connection.".also { recordShownError(e) }
    is FfiException.Http -> "Last.fm is having trouble right now. Try again later.".also { recordShownError(e) }
    else -> friendlyMessage(e)
}

/** The stored Last.fm name, or null when the user has to connect: `Last.fm` was the fallback for an unknown name. */
fun statsUser(stored: String?): String? = stored?.takeUnless { it.isBlank() || it == "Last.fm" }
