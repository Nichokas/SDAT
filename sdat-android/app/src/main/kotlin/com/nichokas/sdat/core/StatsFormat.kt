package com.nichokas.sdat.core

import java.text.NumberFormat
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.TextStyle
import java.util.Locale
import kotlin.math.roundToInt
import uniffi.tonearm_ffi.FingerprintKind
import uniffi.tonearm_ffi.FriendStats
import uniffi.tonearm_ffi.StatsPeriodKind
import uniffi.tonearm_ffi.StatsRange

/** The Stats screen's words and numbers, in English like the rest of the app. */
object StatsFmt {
    private val en = Locale.ENGLISH
    private val dayMonth = DateTimeFormatter.ofPattern("d MMM", en)
    private val dayMonthYear = DateTimeFormatter.ofPattern("d MMM yyyy", en)
    private val weekdayDay = DateTimeFormatter.ofPattern("EEE d MMM", en)

    fun count(n: UInt): String = NumberFormat.getIntegerInstance(en).format(n.toLong())

    /** Percent change from [previous], or null when there is nothing to compare with. */
    fun change(value: UInt, previous: UInt): Int? =
        if (previous == 0u) null else ((value.toDouble() - previous.toDouble()) / previous.toDouble() * 100).roundToInt()

    fun signed(percent: Int): String = when {
        percent > 0 -> "+$percent%"
        percent < 0 -> "−${-percent}%"
        else -> "0%"
    }

    fun unit(kind: StatsPeriodKind): String = when (kind) {
        StatsPeriodKind.WEEK -> "week"
        StatsPeriodKind.MONTH -> "month"
        StatsPeriodKind.YEAR -> "year"
    }

    /** The period every comparison on the screen is with: "Last week" from this week, else "Previous week", since the core compares each period with the one before it. */
    fun previous(kind: StatsPeriodKind, offset: UInt): String = "${if (offset == 0u) "Last" else "Previous"} ${unit(kind)}"

    /** The navigator's title: "This week", "Last month", "3 weeks ago", "September", "2024". */
    fun title(kind: StatsPeriodKind, offset: UInt, today: LocalDate): String {
        val n = offset.toLong()
        return when {
            n == 0L -> "This ${unit(kind)}"
            n == 1L -> "Last ${unit(kind)}"
            kind == StatsPeriodKind.WEEK -> "$n weeks ago"
            kind == StatsPeriodKind.MONTH -> today.withDayOfMonth(1).minusMonths(n).month.getDisplayName(TextStyle.FULL_STANDALONE, en)
            else -> today.minusYears(n).year.toString()
        }
    }

    /** The days of [range], last day included: "23 – 29 Nov 2026", "30 Nov – 6 Dec 2026", "29 Dec 2025 – 4 Jan 2026". */
    fun range(range: StatsRange, zone: ZoneId): String {
        val first = date(range.from, zone)
        val last = date(range.to, zone).minusDays(1)
        return when {
            first.year != last.year -> "${first.format(dayMonthYear)} – ${last.format(dayMonthYear)}"
            first.month != last.month -> "${first.format(dayMonth)} – ${last.format(dayMonthYear)}"
            else -> "${first.dayOfMonth} – ${last.format(dayMonthYear)}"
        }
    }

    /** When the current period's leaderboard starts over: "resets Monday", "resets 1 Dec". */
    fun resets(kind: StatsPeriodKind, range: StatsRange, zone: ZoneId): String =
        if (kind == StatsPeriodKind.WEEK) "resets Monday" else "resets ${date(range.to, zone).format(dayMonth)}"

    fun duration(secs: ULong): String {
        val mins = (secs / 60u).toLong()
        val days = mins / (24 * 60)
        val hours = mins / 60 % 24
        return when {
            days > 0 -> "$days d $hours h"
            hours > 0 -> "$hours h ${mins % 60} min"
            else -> "$mins min"
        }
    }

    /** "7 PM", or "19:00" on a 24-hour clock. */
    fun hour(h: Int, is24: Boolean): String = if (is24) "%02d:00".format(en, h) else "${twelve(h)} ${meridiem(h)}"

    /** The hour from [h] to the next: "7–8 PM", "11 AM–12 PM", or "19–20". */
    fun hourSpan(h: Int, is24: Boolean): String {
        val next = (h + 1) % 24
        return when {
            is24 -> "%02d–%02d".format(en, h, next)
            meridiem(h) == meridiem(next) -> "${twelve(h)}–${twelve(next)} ${meridiem(h)}"
            else -> "${twelve(h)} ${meridiem(h)}–${twelve(next)} ${meridiem(next)}"
        }
    }

    private fun twelve(h: Int) = if (h % 12 == 0) 12 else h % 12
    private fun meridiem(h: Int) = if (h < 12) "AM" else "PM"

    fun ordinal(n: Int): String {
        val suffix = if (n % 100 in 11..13) "th" else when (n % 10) {
            1 -> "st"
            2 -> "nd"
            3 -> "rd"
            else -> "th"
        }
        return "$n$suffix"
    }

    /** Under a bar of the period chart: the weekday, every seventh day of a month, or a month's initial. */
    fun bucketLabel(kind: StatsPeriodKind, from: Long, zone: ZoneId): String {
        val day = date(from, zone)
        return when (kind) {
            StatsPeriodKind.WEEK -> day.dayOfWeek.getDisplayName(TextStyle.SHORT, en)
            StatsPeriodKind.MONTH -> if (day.dayOfMonth % 7 == 1) day.dayOfMonth.toString() else ""
            StatsPeriodKind.YEAR -> day.month.getDisplayName(TextStyle.NARROW, en)
        }
    }

    /** The busiest bar: "Mon 24 Nov", or "March" for a year. */
    fun bucketName(kind: StatsPeriodKind, from: Long, zone: ZoneId): String {
        val day = date(from, zone)
        return if (kind == StatsPeriodKind.YEAR) day.month.getDisplayName(TextStyle.FULL_STANDALONE, en) else day.format(weekdayDay)
    }

    /** Scrobbles per day over the part of [range] that has passed by [now], in Unix seconds. */
    fun dailyAverage(scrobbles: UInt, range: StatsRange, now: Long): UInt {
        val days = ((minOf(now, range.to) - range.from + DAY - 1) / DAY).coerceAtLeast(1)
        return (scrobbles.toDouble() / days).roundToInt().toUInt()
    }

    /** "Last 8 weeks": the span of the genre chart. */
    fun genreSpan(kind: StatsPeriodKind, points: Int): String = "Last $points ${unit(kind)}s"

    fun fingerprintLabel(kind: FingerprintKind): String = when (kind) {
        FingerprintKind.CONSISTENCY -> "Consistency"
        FingerprintKind.DISCOVERY_RATE -> "Discovery rate"
        FingerprintKind.VARIANCE -> "Variance"
        FingerprintKind.CONCENTRATION -> "Concentration"
        FingerprintKind.REPLAY_RATE -> "Replay rate"
    }

    fun fingerprintNote(kind: FingerprintKind, period: StatsPeriodKind): String = when (kind) {
        FingerprintKind.CONSISTENCY -> "How evenly you listen across the ${unit(period)}"
        FingerprintKind.DISCOVERY_RATE -> "Share of scrobbles from artists new to you"
        FingerprintKind.VARIANCE -> "How much your ${if (period == StatsPeriodKind.YEAR) "months" else "days"} differ from each other"
        FingerprintKind.CONCENTRATION -> "How much your top artists dominate"
        FingerprintKind.REPLAY_RATE -> "How often you play the same track again"
    }

    /** "Same as last week", "Up 5 from last week"; null with nothing to compare with. */
    fun scoreChange(score: Float, previous: Float?, kind: StatsPeriodKind, offset: UInt): String? {
        if (previous == null) return null
        val delta = score.roundToInt() - previous.roundToInt()
        val last = previous(kind, offset).lowercase(en)
        return when {
            delta > 0 -> "Up $delta from $last"
            delta < 0 -> "Down ${-delta} from $last"
            else -> "Same as $last"
        }
    }

    fun plural(n: UInt, one: String): String = "${count(n)} ${if (n == 1u) one else "${one}s"}"

    private fun date(secs: Long, zone: ZoneId): LocalDate = Instant.ofEpochSecond(secs).atZone(zone).toLocalDate()

    private const val DAY = 86_400L
}

enum class RankBy(val label: String, val unit: String) { Scrobbles("Scrobbles", "scrobble"), Artists("Artists", "artist") }

/** A leaderboard row. [moved] is the places gained since the previous period; Last.fm has previous ranks by scrobbles only. */
data class RankedFriend(val friend: FriendStats, val rank: Int, val value: UInt, val moved: Int?)

fun ranking(entries: List<FriendStats>, by: RankBy): List<RankedFriend> = when (by) {
    RankBy.Scrobbles -> entries.sortedBy { it.rank }.map {
        RankedFriend(it, it.rank.toInt(), it.scrobbles, it.previousRank.toInt() - it.rank.toInt())
    }
    RankBy.Artists -> entries.sortedWith(compareByDescending<FriendStats> { it.artists }.thenBy { it.name })
        .mapIndexed { i, it -> RankedFriend(it, i + 1, it.artists, null) }
}

/** The user's place in [rows], as the leaderboard's top card says it. */
data class Standing(val place: String, val headline: String, val moved: Int?, val movement: String?, val gap: String?)

fun standing(rows: List<RankedFriend>, by: RankBy, kind: StatsPeriodKind, offset: UInt): Standing? {
    val i = rows.indexOfFirst { it.friend.isYou }
    if (i < 0) return null
    val you = rows[i]
    val place = StatsFmt.ordinal(you.rank)
    val since = StatsFmt.previous(kind, offset).lowercase(Locale.ENGLISH)
    val movement = you.moved?.let {
        when {
            it > 0 -> "Up ${placesText(it)} since $since"
            it < 0 -> "Down ${placesText(-it)} since $since"
            else -> "Same place as $since"
        }
    }
    val next = rows.getOrNull(if (i > 0) i - 1 else 1)
    val gap = when {
        next == null -> null
        next.value == you.value -> "Tied with ${next.friend.name}"
        i > 0 -> "${StatsFmt.plural(next.value - you.value, by.unit)} behind ${next.friend.name}"
        else -> "Ahead of ${next.friend.name} by ${StatsFmt.plural(you.value - next.value, by.unit)}"
    }
    return Standing(place, "You’re $place of ${rows.size}", you.moved, movement, gap)
}

private fun placesText(n: Int) = if (n == 1) "1 place" else "$n places"

/** The Stats screen's friends card: the top [limit], with the user in the last row when they rank below it. */
fun friendsPreview(rows: List<RankedFriend>, limit: Int = 4): List<RankedFriend> {
    val you = rows.indexOfFirst { it.friend.isYou }
    return if (you < limit) rows.take(limit) else rows.take(limit - 1) + rows[you]
}
