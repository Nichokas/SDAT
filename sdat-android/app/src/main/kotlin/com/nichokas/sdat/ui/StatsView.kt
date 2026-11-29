package com.nichokas.sdat.ui

import android.text.format.DateFormat
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.core.Chrome
import com.nichokas.sdat.core.Fmt
import com.nichokas.sdat.core.Load
import com.nichokas.sdat.core.Preferences
import com.nichokas.sdat.core.RankBy
import com.nichokas.sdat.core.RankedFriend
import com.nichokas.sdat.core.Route
import com.nichokas.sdat.core.Secrets
import com.nichokas.sdat.core.Stats
import com.nichokas.sdat.core.StatsFmt
import com.nichokas.sdat.core.StatsSections
import com.nichokas.sdat.core.StatsSelection
import com.nichokas.sdat.core.friendsPreview
import com.nichokas.sdat.core.ranking
import com.nichokas.sdat.core.statsUser
import com.nichokas.sdat.core.value
import com.nichokas.sdat.ui.kit.Button
import com.nichokas.sdat.ui.kit.ButtonSize
import com.nichokas.sdat.ui.kit.Emphasis
import com.nichokas.sdat.ui.kit.IconButton
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import com.nichokas.sdat.ui.kit.SegmentedControl
import com.nichokas.sdat.ui.kit.SheetPage
import com.nichokas.sdat.ui.kit.capsule
import java.time.Instant
import java.time.ZoneId
import java.time.ZoneOffset
import kotlin.math.round
import uniffi.tonearm_ffi.Decade
import uniffi.tonearm_ffi.Leaderboard
import uniffi.tonearm_ffi.Mainstream
import uniffi.tonearm_ffi.MatchKind
import uniffi.tonearm_ffi.MusicalMatch
import uniffi.tonearm_ffi.StatsDiscovery
import uniffi.tonearm_ffi.StatsGenres
import uniffi.tonearm_ffi.StatsItem
import uniffi.tonearm_ffi.StatsListening
import uniffi.tonearm_ffi.StatsOverview
import uniffi.tonearm_ffi.StatsPeriodKind

/** What the Stats screens format with: the time now, the periods' zone and the device's clock style. */
data class StatsClock(val nowMs: Long, val zone: ZoneId, val is24Hour: Boolean) {
    val today get() = Instant.ofEpochMilli(nowMs).atZone(zone).toLocalDate()
}

@Composable
internal fun rememberStatsClock(utcOffsetSecs: Int): StatsClock {
    val is24 = DateFormat.is24HourFormat(LocalContext.current)
    return StatsClock(System.currentTimeMillis(), ZoneOffset.ofTotalSeconds(utcOffsetSecs), is24)
}

/** The Stats tab root: Connect until a Last.fm name is stored, then the selected period. */
@Composable
fun StatsView(prefs: Preferences, secrets: Secrets) {
    val connect = rememberLastFmConnect(prefs, secrets)
    val name = statsUser(secrets.lastFmUser) ?: return StatsConnectPage(connect.pending, connect.error, connect::start)
    val stats = Stats.period(name)
    LaunchedEffect(stats) { stats.load() }
    StatsPage(
        selection = Stats.selection,
        sections = stats.sections,
        clock = rememberStatsClock(stats.period.utcOffsetSecs),
        refreshing = stats.refreshing,
        onSelect = { Stats.selection = it },
        onRetry = { stats.reload() },
        onRefresh = { stats.reload(refresh = true) },
        onLeaderboard = { Chrome.push(Route.Leaderboard) },
    )
}

internal val periodKinds = listOf(StatsPeriodKind.WEEK, StatsPeriodKind.MONTH, StatsPeriodKind.YEAR)

internal fun StatsPeriodKind.label() = StatsFmt.unit(this).replaceFirstChar { it.uppercase() }

@Composable
fun StatsPage(
    selection: StatsSelection,
    sections: StatsSections,
    clock: StatsClock,
    refreshing: Boolean,
    onSelect: (StatsSelection) -> Unit,
    onRetry: () -> Unit,
    onRefresh: () -> Unit,
    onLeaderboard: () -> Unit,
) {
    SdatPage(
        "Stats",
        isRefreshing = refreshing,
        onRefresh = onRefresh,
        actions = { IconButton(onLeaderboard) { SdatIcon("trophy", "Friends leaderboard", size = 20.dp) } },
    ) {
        item(key = "period") { PeriodPicker(selection, sections.overview.value, clock, onSelect) }
        when (val overview = sections.overview) {
            Load.Loading -> item(key = "loading") { OverviewSkeleton() }
            is Load.Failed -> item(key = "failed") { PageError(overview.message, onRetry) }
            is Load.Ready -> statsSections(selection, overview.value, sections, clock, onRetry, onLeaderboard)
        }
    }
}

private fun LazyListScope.statsSections(
    selection: StatsSelection,
    overview: StatsOverview,
    sections: StatsSections,
    clock: StatsClock,
    onRetry: () -> Unit,
    onLeaderboard: () -> Unit,
) {
    val kind = selection.kind
    item(key = "summary") { Summary(selection, overview, clock) }
    item(key = "facts") { Facts(selection, overview, sections.listening, clock) }
    item(key = "clock") { Section(sections.listening, "Listening clock", 270.dp, onRetry) { ClockCard(kind, it, clock) } }
    item(key = "genres") { Section(sections.genres, "Genres", 150.dp, onRetry) { GenresCard(kind, it) } }
    if (overview.topArtists.isNotEmpty()) item(key = "artists") { TopList("Top artists", overview.topArtists) { ArtistItem(it) } }
    if (overview.topAlbums.isNotEmpty()) item(key = "albums") { AlbumShelf(overview.topAlbums) }
    if (overview.topTracks.isNotEmpty()) item(key = "tracks") { TopList("Top tracks", overview.topTracks) { TrackItem(it) } }
    item(key = "discoveries") { Section(sections.discovery, "Discoveries", 120.dp, onRetry) { DiscoveriesCard(kind, it) } }
    item(key = "fingerprint") { Section(sections.discovery, "Listening fingerprint", 260.dp, onRetry) { FingerprintCard(selection, it) } }
    item(key = "decades") { Section(sections.decades, "Music by decade", 160.dp, onRetry) { DecadesCard(it) } }
    item(key = "mainstream") { Section(sections.mainstream, "Mainstream score", 90.dp, onRetry) { MainstreamCard(selection, it) } }
    item(key = "friends") { Section(sections.leaderboard, "Friends", 210.dp, onRetry) { FriendsCard(it, onLeaderboard) } }
    val matches = sections.leaderboard
    if (matches !is Load.Ready || matches.value.matches.isNotEmpty()) {
        item(key = "matches") { Section(matches, "Musical matches", 100.dp, onRetry) { MatchesCard(it.matches) } }
    }
    item(key = "footer") { Footer(sections.updatedAt, clock) }
}

@Composable
private fun PeriodPicker(selection: StatsSelection, overview: StatsOverview?, clock: StatsClock, onSelect: (StatsSelection) -> Unit) {
    val colors = SdatTheme.colors
    val unit = StatsFmt.unit(selection.kind)
    Column(Modifier.padding(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        SegmentedControl(periodKinds, selection.kind, { onSelect(selection.select(it)) }, { it.label() })
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            StepButton("chevron.left", "Previous $unit", enabled = true) { onSelect(selection.earlier()) }
            Column(Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally) {
                Text(StatsFmt.title(selection.kind, selection.offset, clock.today), style = SdatType.headline, color = colors.content)
                if (overview != null) {
                    Text(StatsFmt.range(overview.range, clock.zone), style = SdatType.footnote, color = colors.secondaryContent)
                } else {
                    Skeleton(Modifier.padding(vertical = 3.dp), width = 110.dp, height = 12.dp)
                }
            }
            StepButton("chevron.right", "Next $unit", enabled = selection.canGoLater) { onSelect(selection.later()) }
        }
    }
}

@Composable
private fun StepButton(symbol: String, label: String, enabled: Boolean, onClick: () -> Unit) {
    val colors = SdatTheme.colors
    Box(
        Modifier.size(40.dp).clip(CircleShape).background(colors.fill)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        SdatIcon(symbol, null, size = 22.dp, tint = if (enabled) colors.content else colors.tertiaryContent)
    }
}

@Composable
internal fun StatsCard(
    title: String?,
    modifier: Modifier = Modifier,
    trailing: String? = null,
    padding: PaddingValues = PaddingValues(16.dp),
    content: @Composable ColumnScope.() -> Unit,
) {
    Column(
        modifier.padding(start = 16.dp, end = 16.dp, bottom = 12.dp).fillMaxWidth()
            .clip(RoundedCornerShape(26.dp)).background(SdatTheme.colors.elevatedBackground).padding(padding),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        if (title != null) CardHeader(title, trailing)
        content()
    }
}

@Composable
private fun CardHeader(title: String, trailing: String?) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(title, Modifier.weight(1f), style = SdatType.headline, color = SdatTheme.colors.content)
        if (trailing != null) Text(trailing, style = SdatType.footnote, color = SdatTheme.colors.secondaryContent, maxLines = 1)
    }
}

/** A card that waits for its part of the screen: a placeholder of [placeholder] height, or the error and Retry. */
@Composable
internal fun <T> Section(load: Load<T>, title: String, placeholder: Dp, onRetry: () -> Unit, content: @Composable (T) -> Unit) {
    when (load) {
        Load.Loading -> StatsCard(title) { Skeleton(height = placeholder, radius = 14.dp) }
        is Load.Failed -> StatsCard(title) { SectionError(load.message, onRetry) }
        is Load.Ready -> content(load.value)
    }
}

@Composable
internal fun SectionError(message: String, onRetry: () -> Unit) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(message, Modifier.weight(1f), style = SdatType.subheadline, color = SdatTheme.colors.secondaryContent)
        Button(onRetry, size = ButtonSize.Small) { Text("Retry", style = SdatType.subheadline.copy(fontWeight = FontWeight.SemiBold)) }
    }
}

@Composable
internal fun PageError(message: String, onRetry: () -> Unit) {
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 32.dp, vertical = 48.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        SdatIcon("wifi.exclamationmark", null, size = 40.dp, tint = SdatTheme.colors.secondaryContent)
        Text("Couldn't load your stats", style = SdatType.title2, textAlign = TextAlign.Center)
        Text(message, style = SdatType.body, color = SdatTheme.colors.secondaryContent, textAlign = TextAlign.Center)
        Chip("Retry", onClick = onRetry)
    }
}

@Composable
private fun OverviewSkeleton() {
    Column {
        StatsCard(null) {
            Skeleton(width = 120.dp, height = 34.dp, radius = 8.dp)
            Skeleton(height = 132.dp, radius = 14.dp)
            repeat(3) { Skeleton(height = 18.dp) }
        }
        Row(Modifier.padding(start = 16.dp, end = 16.dp, bottom = 12.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Skeleton(Modifier.weight(1f), height = 82.dp, radius = 20.dp)
            Skeleton(Modifier.weight(1f), height = 82.dp, radius = 20.dp)
        }
        StatsCard(null) { Skeleton(height = 270.dp, radius = 14.dp) }
    }
}

@Composable
private fun Summary(selection: StatsSelection, overview: StatsOverview, clock: StatsClock) {
    val kind = selection.kind
    val colors = SdatTheme.colors
    val scrobbles = overview.scrobbles
    StatsCard(null, padding = PaddingValues(start = 16.dp, end = 16.dp, top = 16.dp, bottom = 4.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.Bottom) {
            Column(Modifier.weight(1f)) {
                Text(StatsFmt.count(scrobbles.value), style = SdatType.largeTitle, color = colors.content)
                Text(if (scrobbles.value == 1u) "scrobble" else "scrobbles", style = SdatType.subheadline, color = colors.secondaryContent)
            }
            StatsFmt.change(scrobbles.value, scrobbles.previous)?.let { ChangePill(it, StatsFmt.previous(kind, selection.offset)) }
        }
        val labels = overview.buckets.map { StatsFmt.bucketLabel(kind, it.from, clock.zone) }
        val busiest = overview.buckets.maxByOrNull { it.scrobbles }?.takeIf { it.scrobbles > 0u }
        val description = busiest?.let { "Scrobbles per ${if (kind == StatsPeriodKind.YEAR) "month" else "day"}: ${StatsFmt.bucketName(kind, it.from, clock.zone)} was the busiest with ${StatsFmt.count(it.scrobbles)}" }
            ?: "No scrobbles in this ${StatsFmt.unit(kind)}"
        PeriodBars(overview.buckets.map { it.scrobbles }, labels, description)
        Column {
            CountRow("music.microphone", "Artists", overview.artists.value, overview.artists.previous, divider = false)
            CountRow("square.stack", "Albums", overview.albums.value, overview.albums.previous, divider = true)
            CountRow("music.note", "Tracks", overview.tracks.value, overview.tracks.previous, divider = true)
        }
    }
}

@Composable
private fun ChangePill(percent: Int, previous: String) {
    val colors = SdatTheme.colors
    Row(
        Modifier.height(32.dp).clip(capsule).background(colors.fill).padding(start = 10.dp, end = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        SdatIcon(if (percent >= 0) "chart.line.uptrend.xyaxis" else "chart.line.downtrend.xyaxis", null, size = 18.dp, tint = colors.accent)
        Text("${if (percent < 0) -percent else percent}% vs ${previous.lowercase()}", style = SdatType.subheadline.copy(fontWeight = FontWeight.Medium))
    }
}

@Composable
private fun CountRow(symbol: String, title: String, value: UInt, previous: UInt, divider: Boolean) {
    val colors = SdatTheme.colors
    Column {
        if (divider) Box(Modifier.padding(start = 40.dp).fillMaxWidth().height(0.5.dp).background(colors.separator))
        Row(Modifier.fillMaxWidth().heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically) {
            SdatIcon(symbol, null, Modifier.width(40.dp), size = 22.dp, tint = colors.accent)
            Text(title, Modifier.weight(1f), style = SdatType.body)
            val change = StatsFmt.change(value, previous)?.let { " · ${StatsFmt.signed(it)}" }.orEmpty()
            Text(StatsFmt.count(value) + change, style = SdatType.body, color = colors.secondaryContent)
        }
    }
}

@Composable
private fun Facts(selection: StatsSelection, overview: StatsOverview, listening: Load<StatsListening>, clock: StatsClock) {
    val kind = selection.kind
    val now = clock.nowMs / 1000
    val last = StatsFmt.previous(kind, selection.offset)
    val loaded = listening.value
    // Waiting for the listening shows placeholders; a failed load leaves dashes, the clock card below says why.
    val pending = listening is Load.Loading
    val busiest = overview.buckets.maxByOrNull { it.scrobbles }?.takeIf { it.scrobbles > 0u }
    val peakHour = loaded?.hours?.let { h -> h.indices.maxByOrNull { h[it] }?.takeIf { h[it] > 0u } }
    val peakSub = when {
        loaded == null || peakHour == null -> ""
        loaded.hoursSampled -> "From a sample"
        else -> StatsFmt.plural(loaded.hours[peakHour], "scrobble")
    }
    Column(Modifier.padding(start = 16.dp, end = 16.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Fact(
                Modifier.weight(1f), "clock", "Listening time", pending,
                loaded?.let { StatsFmt.duration(it.listeningSecs) } ?: "—",
                loaded?.let { "$last ${StatsFmt.duration(it.previousListeningSecs)}" }.orEmpty(),
            )
            Fact(
                Modifier.weight(1f), "chart.bar", "Daily average", false,
                StatsFmt.count(StatsFmt.dailyAverage(overview.scrobbles.value, overview.range, now)),
                "$last ${StatsFmt.count(StatsFmt.dailyAverage(overview.scrobbles.previous, overview.previousRange, now))}",
            )
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Fact(
                Modifier.weight(1f), "flame", if (kind == StatsPeriodKind.YEAR) "Most active month" else "Most active day", false,
                busiest?.let { StatsFmt.bucketName(kind, it.from, clock.zone) } ?: "—",
                busiest?.let { StatsFmt.plural(it.scrobbles, "scrobble") } ?: "No scrobbles yet",
            )
            Fact(
                Modifier.weight(1f), "clock", "Busiest hour", pending,
                peakHour?.let { StatsFmt.hour(it, clock.is24Hour) } ?: "—",
                peakSub,
            )
        }
    }
}

@Composable
private fun Fact(modifier: Modifier, symbol: String, label: String, pending: Boolean, value: String, sub: String) {
    val colors = SdatTheme.colors
    Column(
        modifier.clip(RoundedCornerShape(20.dp)).background(colors.elevatedBackground).padding(horizontal = 16.dp, vertical = 14.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            SdatIcon(symbol, null, size = 16.dp, tint = colors.accent)
            Text(label, style = SdatType.footnote, color = colors.secondaryContent, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        if (pending) {
            Skeleton(Modifier.padding(vertical = 4.dp), width = 80.dp, height = 18.dp)
            Skeleton(width = 64.dp, height = 12.dp)
        } else {
            Text(value, style = SdatType.title3.copy(fontWeight = FontWeight.Bold), maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(sub, style = SdatType.caption1, color = colors.secondaryContent, maxLines = 1)
        }
    }
}

@Composable
private fun ClockCard(kind: StatsPeriodKind, listening: StatsListening, clock: StatsClock) {
    val hours = listening.hours
    val peak = hours.indices.maxByOrNull { hours[it] }?.takeIf { hours[it] > 0u }
    val trailing = peak?.let {
        StatsFmt.hourSpan(it, clock.is24Hour).let { span -> if (listening.hoursSampled) "Busiest $span" else "Busiest $span · ${StatsFmt.count(hours[it])}" }
    }
    StatsCard("Listening clock", trailing = trailing, padding = PaddingValues(start = 16.dp, end = 16.dp, top = 16.dp, bottom = 12.dp)) {
        val quarters = listOf(0, 6, 12, 18).map { StatsFmt.hour(it, clock.is24Hour) }
        ListeningClock(
            hours,
            peak?.let { StatsFmt.hour(it, clock.is24Hour) } ?: "—",
            quarters,
            peak?.let { "Listening clock: scrobbles per hour of the day, busiest ${StatsFmt.hourSpan(it, clock.is24Hour)}" } ?: "Listening clock: no scrobbles",
            Modifier.align(Alignment.CenterHorizontally),
        )
        if (listening.hoursSampled) Text("From a sample of this ${StatsFmt.unit(kind)}’s scrobbles", style = SdatType.caption1, color = SdatTheme.colors.secondaryContent)
    }
}

@Composable
private fun GenresCard(kind: StatsPeriodKind, genres: StatsGenres) {
    val colors = SdatTheme.colors
    StatsCard("Genres", trailing = StatsFmt.genreSpan(kind, genres.points.size)) {
        if (genres.series.isEmpty()) {
            Text("Last.fm has no tags for these artists yet.", style = SdatType.subheadline, color = colors.secondaryContent)
            return@StatsCard
        }
        GenreLines(
            genres.series.map { it.shares },
            colors.chart,
            "Top genres over the ${StatsFmt.genreSpan(kind, genres.points.size).lowercase()}: " + genres.series.joinToString { it.name },
        )
        FlowLegend(genres.series.mapIndexed { i, g -> g.name to colors.chart[i % colors.chart.size] })
    }
}

@Composable
private fun FlowLegend(entries: List<Pair<String, Color>>) {
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(14.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        for ((name, color) in entries) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Box(Modifier.size(8.dp).clip(CircleShape).background(color))
                Text(name, style = SdatType.footnote, color = SdatTheme.colors.secondaryContent)
            }
        }
    }
}

private const val TOP_SHOWN = 5

@Composable
private fun TopList(title: String, items: List<StatsItem>, row: @Composable (StatsItem) -> Unit) {
    var all by rememberSaveable(title) { mutableStateOf(false) }
    Column(Modifier.padding(top = 8.dp, bottom = 8.dp)) {
        SectionHeader(title, Modifier.padding(bottom = 6.dp), style = SdatType.title2) {
            if (items.size > TOP_SHOWN) {
                Button({ all = !all }, size = ButtonSize.Small) {
                    Text(if (all) "Show less" else "See all", style = SdatType.subheadline.copy(fontWeight = FontWeight.SemiBold))
                }
            }
        }
        (if (all) items else items.take(TOP_SHOWN)).forEach { row(it) }
    }
}

@Composable
private fun ArtistItem(item: StatsItem) {
    val plays = StatsFmt.plural(item.plays, "scrobble")
    val subtitle = item.allTimePlays?.let { "$plays · ${StatsFmt.count(it)} all time" } ?: plays
    MediaRow(item.name, subtitle, item.imageUrl, Modifier.fillMaxWidth().padding(horizontal = ListGutter, vertical = 6.dp), round = true)
}

@Composable
private fun TrackItem(item: StatsItem) {
    val colors = SdatTheme.colors
    Row(
        Modifier.fillMaxWidth().padding(horizontal = ListGutter, vertical = 6.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Cover(item.imageUrl, 44.dp, radius = 6.dp)
        Column(Modifier.weight(1f)) {
            Text(item.name, style = SdatType.body, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(item.artist, style = SdatType.subheadline, color = colors.secondaryContent, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        Text(StatsFmt.plural(item.plays, "play"), style = SdatType.subheadline, color = colors.secondaryContent)
    }
}

@Composable
private fun AlbumShelf(albums: List<StatsItem>) {
    Column(Modifier.padding(top = 8.dp, bottom = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        SectionHeader("Top albums", style = SdatType.title2)
        LazyRow(contentPadding = PaddingValues(horizontal = ListGutter), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            items(albums, key = { "${it.artist}\u0000${it.name}" }) { album ->
                Column(Modifier.width(140.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Cover(album.imageUrl, 140.dp, radius = 10.dp)
                    Text(album.name, style = SdatType.subheadline, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text("${album.artist} · ${StatsFmt.count(album.plays)}", style = SdatType.caption1, color = SdatTheme.colors.secondaryContent, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
        }
    }
}

@Composable
private fun DiscoveriesCard(kind: StatsPeriodKind, discovery: StatsDiscovery) {
    val colors = SdatTheme.colors
    val d = discovery.discoveries
    StatsCard("Discoveries", trailing = "New to you this ${StatsFmt.unit(kind)}") {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            for ((share, label) in listOf(d.newArtists to "new artists", d.newAlbums to "new albums", d.newTracks to "new tracks")) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(percent(share), style = SdatType.title3.copy(fontWeight = FontWeight.Bold))
                    Text(label, style = SdatType.footnote, color = colors.secondaryContent)
                }
            }
        }
        d.topNewArtist?.let { artist ->
            Row(
                Modifier.fillMaxWidth().clip(RoundedCornerShape(20.dp)).background(colors.fill).padding(horizontal = 12.dp, vertical = 10.dp),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Cover(artist.imageUrl, 44.dp, circle = true)
                Column(Modifier.weight(1f)) {
                    Text("Top new artist", style = SdatType.footnote, color = colors.secondaryContent)
                    Text(artist.name, style = SdatType.body, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                Text(StatsFmt.plural(artist.plays, "scrobble"), style = SdatType.subheadline, color = colors.secondaryContent)
            }
        }
    }
}

private fun percent(share: Float) = "${round(share * 100).toInt()}%"

@Composable
private fun FingerprintCard(selection: StatsSelection, discovery: StatsDiscovery) {
    val kind = selection.kind
    val colors = SdatTheme.colors
    StatsCard(null, Modifier, padding = PaddingValues(16.dp)) {
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text("Listening fingerprint", style = SdatType.headline)
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
                LegendKey(DpSize(14.dp, 6.dp), colors.accent, "You")
                LegendKey(DpSize(4.dp, 14.dp), colors.content, StatsFmt.previous(kind, selection.offset))
            }
        }
        for (metric in discovery.fingerprint) {
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Row(Modifier.fillMaxWidth()) {
                    Text(StatsFmt.fingerprintLabel(metric.kind), Modifier.weight(1f), style = SdatType.subheadline)
                    Text(
                        buildAnnotatedString {
                            append("${round(metric.value).toInt()} ")
                            withStyle(SpanStyle(color = colors.secondaryContent)) { append("/ ${round(metric.previous).toInt()}") }
                        },
                        style = SdatType.subheadline,
                    )
                }
                Meter(metric.value / 100f, marker = metric.previous / 100f)
                Text(StatsFmt.fingerprintNote(metric.kind, kind), style = SdatType.caption1, color = colors.secondaryContent)
            }
        }
    }
}

@Composable
private fun LegendKey(swatch: DpSize, color: Color, label: String) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        Box(Modifier.size(swatch).clip(capsule).background(color))
        Text(label, style = SdatType.footnote, color = SdatTheme.colors.secondaryContent)
    }
}

@Composable
private fun DecadesCard(decades: List<Decade>) {
    val colors = SdatTheme.colors
    StatsCard("Music by decade", trailing = "Scrobbles") {
        if (decades.isEmpty()) {
            Text("No release years found for these albums.", style = SdatType.subheadline, color = colors.secondaryContent)
            return@StatsCard
        }
        val max = decades.maxOf { it.scrobbles }.coerceAtLeast(1u)
        for (decade in decades) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Text("${decade.startYear}s", Modifier.width(48.dp), style = SdatType.footnote, color = colors.secondaryContent)
                Meter(decade.scrobbles.toFloat() / max.toFloat(), Modifier.weight(1f), height = 16.dp, minFill = 16.dp)
                Text(StatsFmt.count(decade.scrobbles), Modifier.width(40.dp), style = SdatType.footnote, textAlign = TextAlign.End)
            }
        }
        val top = decades.maxBy { it.scrobbles }
        if (top.topAlbum.isNotEmpty()) {
            Text("Top album of the ${top.startYear}s: ${top.topAlbum}", style = SdatType.caption1, color = colors.secondaryContent)
        }
    }
}

@Composable
private fun MainstreamCard(selection: StatsSelection, m: Mainstream) {
    val colors = SdatTheme.colors
    StatsCard(null) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text("Mainstream score", Modifier.weight(1f), style = SdatType.headline)
            Text("${round(m.score).toInt()}%", style = SdatType.title3.copy(fontWeight = FontWeight.Bold))
        }
        Meter(m.score / 100f)
        Row(Modifier.fillMaxWidth()) {
            Text("Obscure", style = SdatType.caption1, color = colors.secondaryContent)
            Text(StatsFmt.scoreChange(m.score, m.previous, selection.kind, selection.offset).orEmpty(), Modifier.weight(1f), style = SdatType.caption1, color = colors.secondaryContent, textAlign = TextAlign.Center)
            Text("Mainstream", style = SdatType.caption1, color = colors.secondaryContent)
        }
        m.mostObscureArtist?.let {
            Text(
                buildAnnotatedString {
                    append("Most obscure artist: ")
                    withStyle(SpanStyle(color = colors.content)) { append(it) }
                },
                style = SdatType.subheadline,
                color = colors.secondaryContent,
            )
        }
    }
}

@Composable
private fun FriendsCard(leaderboard: Leaderboard, onLeaderboard: () -> Unit) {
    val colors = SdatTheme.colors
    val rows = ranking(leaderboard.entries, RankBy.Scrobbles)
    StatsCard(null, padding = PaddingValues(start = 8.dp, end = 8.dp, top = 16.dp, bottom = 8.dp)) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Text("Friends", Modifier.weight(1f), style = SdatType.headline)
            Button(onLeaderboard, size = ButtonSize.Small) { Text("Leaderboard", style = SdatType.subheadline.copy(fontWeight = FontWeight.SemiBold)) }
        }
        Column {
            friendsPreview(rows).forEach { FriendRow(it) }
        }
        if (rows.size <= 1) {
            Text(
                "Follow people on Last.fm to see how your listening compares.",
                Modifier.padding(horizontal = 8.dp),
                style = SdatType.subheadline,
                color = colors.secondaryContent,
            )
        }
    }
}

@Composable
private fun FriendRow(row: RankedFriend) {
    val colors = SdatTheme.colors
    val you = row.friend.isYou
    Row(
        Modifier.fillMaxWidth().heightIn(min = 52.dp).clip(RoundedCornerShape(18.dp))
            .then(if (you) Modifier.background(colors.fill) else Modifier).padding(start = 8.dp, end = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(row.rank.toString(), Modifier.width(20.dp), style = SdatType.subheadline.copy(fontWeight = FontWeight.Bold), color = colors.secondaryContent, textAlign = TextAlign.Center)
        Avatar(row.friend.name, row.friend.imageUrl, 36.dp, row.friend.isYou)
        Text(
            if (you) "You" else row.friend.name,
            Modifier.weight(1f),
            style = SdatType.body.copy(fontWeight = if (you) FontWeight.SemiBold else FontWeight.Normal),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        Text(StatsFmt.count(row.value), style = SdatType.subheadline, color = colors.secondaryContent)
    }
}

/** A Last.fm profile picture, or the name's initial; the user's in the accent. */
@Composable
internal fun Avatar(name: String, url: String?, size: Dp, you: Boolean) {
    if (url != null) return Cover(url, size, circle = true)
    val colors = SdatTheme.colors
    Box(Modifier.size(size).clip(CircleShape).background(if (you) colors.accent else colors.fill), contentAlignment = Alignment.Center) {
        Text(name.take(1).uppercase(), style = SdatType.headline, color = if (you) colors.onAccent else colors.content)
    }
}

@Composable
private fun MatchesCard(matches: List<MusicalMatch>) {
    StatsCard("Musical matches") {
        for (match in matches) {
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
                Cover(match.imageUrl, 44.dp, radius = 6.dp, circle = match.kind == MatchKind.TOP_ARTIST)
                Text(matchText(match), Modifier.weight(1f), style = SdatType.subheadline)
            }
        }
    }
}

private fun matchText(match: MusicalMatch) = buildAnnotatedString {
    val bold = SpanStyle(fontWeight = FontWeight.SemiBold)
    when (match.kind) {
        MatchKind.TOP_ARTIST -> {
            append("You and ${match.friend} both had ")
            withStyle(bold) { append(match.name) }
            append(" as top artist")
        }
        MatchKind.TOP_TRACK -> {
            withStyle(bold) { append(match.name) }
            append(" was also ${match.friend}’s top track")
        }
    }
}

@Composable
private fun Footer(updatedAt: Long?, clock: StatsClock) {
    val updated = updatedAt?.let { " · updated ${Fmt.ago(it, clock.nowMs)}" }.orEmpty()
    Text(
        "Data from Last.fm$updated",
        Modifier.padding(horizontal = 20.dp, vertical = 4.dp),
        style = SdatType.footnote,
        color = SdatTheme.colors.secondaryContent,
    )
}

/** Shown until a Last.fm name is stored: the same web auth as Settings. */
@Composable
fun StatsConnectPage(pending: Boolean, error: String?, onConnect: () -> Unit) {
    val colors = SdatTheme.colors
    SheetPage("Stats", onNavigateBack = null) {
        Column(
            // Scrolls so the Connect button stays reachable in landscape and split screen.
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 32.dp, vertical = 16.dp),
            verticalArrangement = Arrangement.spacedBy(20.dp, Alignment.CenterVertically),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            ClockFace(connectHours, colors.fill, colors.accent, Modifier.size(200.dp), rings = listOf(124f))
            Column(verticalArrangement = Arrangement.spacedBy(8.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                Text("See how you listen", style = SdatType.title1.copy(fontWeight = FontWeight.Bold), textAlign = TextAlign.Center)
                Text(
                    "Connect Last.fm and SDAT scrobbles what you play. Your week, month and year show up here, with a leaderboard of your Last.fm friends.",
                    style = SdatType.body,
                    color = colors.secondaryContent,
                    textAlign = TextAlign.Center,
                )
            }
            Button(onConnect, Modifier.fillMaxWidth(), enabled = !pending, emphasis = Emphasis.Prominent, size = ButtonSize.Large) {
                SdatIcon("link", null, size = 20.dp)
                Text(if (pending) "Connecting…" else "Connect Last.fm", Modifier.padding(start = 8.dp))
            }
            if (error != null) Text(error, style = SdatType.footnote, color = colors.destructive, textAlign = TextAlign.Center)
            Text(
                "Already scrobbling from another app? Those plays count too. You can disconnect any time in Settings.",
                style = SdatType.footnote,
                color = colors.secondaryContent,
                textAlign = TextAlign.Center,
            )
        }
    }
}

// The Connect page's decorative clock: an evening listener.
private val connectHours = listOf(8, 3, 1, 0, 0, 0, 2, 6, 14, 20, 22, 24, 28, 14, 19, 31, 52, 48, 45, 63, 57, 41, 30, 17).map { it.toUInt() }
