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
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.FfiException
import uniffi.tonearm_ffi.Leaderboard
import uniffi.tonearm_ffi.StatsDetails
import uniffi.tonearm_ffi.StatsOverview
import uniffi.tonearm_ffi.StatsPeriod
import uniffi.tonearm_ffi.StatsPeriodKind
import uniffi.tonearm_ffi.lastfmLeaderboard
import uniffi.tonearm_ffi.lastfmStatsDetails
import uniffi.tonearm_ffi.lastfmStatsOverview

/** One section of the Stats screen: each loads, fails and retries on its own. */
sealed interface Load<out T> {
    data object Loading : Load<Nothing>
    data class Failed(val message: String) : Load<Nothing>
    data class Ready<out T>(val value: T) : Load<T>
}

val <T> Load<T>.value: T? get() = (this as? Load.Ready)?.value

private fun <T> Load<T>.orFailed(failure: Load.Failed): Load<T> = if (this is Load.Ready) this else failure

/** What the Stats screen shows for one period. [updatedAt] is when the overview last arrived, in ms. */
data class StatsSections(
    val overview: Load<StatsOverview> = Load.Loading,
    val details: Load<StatsDetails> = Load.Loading,
    val leaderboard: Load<Leaderboard> = Load.Loading,
    val updatedAt: Long? = null,
)

interface StatsSource {
    suspend fun overview(user: String, period: StatsPeriod): StatsOverview
    suspend fun details(user: String, period: StatsPeriod): StatsDetails
    suspend fun leaderboard(user: String, period: StatsPeriod): Leaderboard
}

private object LastFmStats : StatsSource {
    override suspend fun overview(user: String, period: StatsPeriod) = lastfmStatsOverview(user, period)
    override suspend fun details(user: String, period: StatsPeriod) = lastfmStatsDetails(user, period)
    override suspend fun leaderboard(user: String, period: StatsPeriod) = lastfmLeaderboard(user, period)
}

/** The period picked on the Stats screen and its leaderboard; [offset] 0 is the current one. */
data class StatsSelection(val kind: StatsPeriodKind = StatsPeriodKind.WEEK, val offset: UInt = 0u) {
    val canGoLater: Boolean get() = offset > 0u

    fun select(kind: StatsPeriodKind) = if (kind == this.kind) this else StatsSelection(kind)
    fun earlier() = copy(offset = offset + 1u)
    fun later() = if (canGoLater) copy(offset = offset - 1u) else this
}

/**
 * One period of one Last.fm user: the overview first, then the details and the leaderboard side by side.
 * A reload fetches only the sections that are not ready, unless forced by a refresh, which keeps what is shown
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

    /** Does nothing while a load runs. */
    fun load(refresh: Boolean = false): Job? {
        if (job?.isActive == true) return null
        refreshing = refresh
        return scope.launch {
            try {
                val shown = sections.overview
                val overview = section(shown, refresh, { sections = sections.copy(overview = it) }) { source.overview(user, period) }
                if (overview is Load.Failed) {
                    // The rest waits for the overview, so a page showing only them (the leaderboard) gets its error too.
                    sections = sections.copy(details = sections.details.orFailed(overview), leaderboard = sections.leaderboard.orFailed(overview))
                }
                // A failed refresh hands back what was shown: it keeps its time, and the rest would fail the same way.
                if (overview !is Load.Ready || (refresh && overview === shown)) return@launch
                if (overview !== shown || sections.updatedAt == null) sections = sections.copy(updatedAt = clock())
                coroutineScope {
                    launch { section(sections.details, refresh, { sections = sections.copy(details = it) }) { source.details(user, period) } }
                    launch { section(sections.leaderboard, refresh, { sections = sections.copy(leaderboard = it) }) { source.leaderboard(user, period) } }
                }
            } finally {
                refreshing = false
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
            val message = lastFmMessage(e)
            if (current is Load.Ready) {
                onRefreshError(message)
                current
            } else {
                Load.Failed(message)
            }
        }
        set(next)
        return next
    }
}

/** Every period opened while the app runs stays in memory, so switching back to one shows it at once. */
class StatsStore(
    private val scope: CoroutineScope,
    private val source: StatsSource,
    private val onRefreshError: (String) -> Unit,
    private val clock: () -> Long = System::currentTimeMillis,
) {
    var selection by mutableStateOf(StatsSelection())
    private val periods = mutableMapOf<Triple<String, StatsPeriod, LocalDate>, PeriodStats>()

    /**
     * The selected period of [user]; the caller starts its [PeriodStats.load]. Keyed by when the current period
     * started too, because an offset names a different week, month or year once a new one begins.
     */
    fun period(user: String, utcOffsetSecs: Int = localUtcOffset()): PeriodStats {
        val period = StatsPeriod(selection.kind, selection.offset, utcOffsetSecs)
        val today = Instant.ofEpochMilli(clock()).atOffset(ZoneOffset.ofTotalSeconds(utcOffsetSecs)).toLocalDate()
        return periods.getOrPut(Triple(user, period, currentStart(selection.kind, today))) {
            PeriodStats(user, period, scope, source, onRefreshError, clock)
        }
    }

    private fun currentStart(kind: StatsPeriodKind, today: LocalDate): LocalDate = when (kind) {
        StatsPeriodKind.WEEK -> today.with(TemporalAdjusters.previousOrSame(DayOfWeek.MONDAY))
        StatsPeriodKind.MONTH -> today.withDayOfMonth(1)
        StatsPeriodKind.YEAR -> today.withDayOfYear(1)
    }
}

val Stats: StatsStore by lazy { StatsStore(MainScope(), LastFmStats, Chrome::flash) }

fun localUtcOffset(): Int = ZoneId.systemDefault().rules.getOffset(Instant.now()).totalSeconds

/** [friendlyMessage] names TIDAL for network trouble; these calls go to Last.fm. */
private fun lastFmMessage(e: Exception): String = when (e) {
    is FfiException.Network, is IOException -> "Can't reach Last.fm. Check your connection.".also { recordShownError(e) }
    is FfiException.Http -> "Last.fm is having trouble right now. Try again later.".also { recordShownError(e) }
    else -> friendlyMessage(e)
}

/** The stored Last.fm name, or null when the user has to connect: `Last.fm` was the fallback for an unknown name. */
fun statsUser(stored: String?): String? = stored?.takeUnless { it.isBlank() || it == "Last.fm" }
