package com.nichokas.sdat.ui

import android.content.Context
import android.content.Intent
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.core.Chrome
import com.nichokas.sdat.core.Load
import com.nichokas.sdat.core.Preferences
import com.nichokas.sdat.core.RankBy
import com.nichokas.sdat.core.RankedFriend
import com.nichokas.sdat.core.Secrets
import com.nichokas.sdat.core.Standing
import com.nichokas.sdat.core.Stats
import com.nichokas.sdat.core.StatsFmt
import com.nichokas.sdat.core.StatsSelection
import com.nichokas.sdat.core.ranking
import com.nichokas.sdat.core.standing
import com.nichokas.sdat.core.statsSource
import com.nichokas.sdat.ui.kit.IconButton
import com.nichokas.sdat.ui.kit.Menu
import com.nichokas.sdat.ui.kit.MenuAction
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import com.nichokas.sdat.ui.kit.SegmentedControl
import com.nichokas.sdat.ui.kit.capsule
import java.time.LocalDate
import kotlin.math.abs
import uniffi.tonearm_ffi.Leaderboard
import uniffi.tonearm_ffi.StatsSource

/** The friends leaderboard for the Stats tab's selected period, pushed from its header and friends card. */
@Composable
fun LeaderboardView(prefs: Preferences, secrets: Secrets) {
    val source = statsSource(prefs.statsFromLastFm, secrets.lastFmUser) as? StatsSource.LastFm
    if (source == null) {
        LaunchedEffect(Unit) { Chrome.pop() }
        return
    }
    val user = source.user
    val context = LocalContext.current
    val stats = Stats.period(source)
    LaunchedEffect(stats) { stats.load() }
    var rankBy by rememberSaveable { mutableStateOf(RankBy.Scrobbles) }
    LeaderboardPage(
        selection = Stats.selection,
        leaderboard = stats.sections.leaderboard,
        clock = rememberStatsClock(stats.period.utcOffsetSecs),
        rankBy = rankBy,
        onRankBy = { rankBy = it },
        onSelect = { Stats.selection = it },
        onRetry = { stats.load() },
        onBack = Chrome::pop,
        onAddFriend = { context.open("https://www.last.fm/user/$user/following") },
        onShare = { board -> context.share(shareText(board, rankBy, Stats.selection)) },
    )
}

@Composable
fun LeaderboardPage(
    selection: StatsSelection,
    leaderboard: Load<Leaderboard>,
    clock: StatsClock,
    rankBy: RankBy,
    onRankBy: (RankBy) -> Unit,
    onSelect: (StatsSelection) -> Unit,
    onRetry: () -> Unit,
    onBack: () -> Unit,
    onAddFriend: () -> Unit,
    onShare: (Leaderboard) -> Unit,
) {
    val colors = SdatTheme.colors
    val board = (leaderboard as? Load.Ready)?.value
    SdatPage(
        "Friends",
        onBack = onBack,
        actions = {
            IconButton(onAddFriend) { SdatIcon("person.badge.plus", "Find friends on Last.fm", size = 20.dp) }
            IconButton({ board?.let(onShare) }, enabled = board != null) { SdatIcon("square.and.arrow.up", "Share ranking", size = 20.dp) }
        },
    ) {
        item(key = "controls") {
            Column(Modifier.padding(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                SegmentedControl(periodKinds, selection.kind, { onSelect(selection.select(it)) }, { it.label() })
                Row(verticalAlignment = Alignment.CenterVertically) {
                    val caption = board?.let {
                        val range = StatsFmt.range(it.range, clock.zone)
                        if (selection.offset == 0u) "$range · ${StatsFmt.resets(selection.kind, it.range, clock.zone)}" else range
                    } ?: StatsFmt.title(selection.kind, selection.offset, clock.today)
                    Text(caption, Modifier.weight(1f), style = SdatType.footnote, color = colors.secondaryContent, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    RankByMenu(rankBy, onRankBy)
                }
            }
        }
        when (leaderboard) {
            Load.Loading -> item(key = "loading") {
                Column(Modifier.padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Skeleton(height = 88.dp, radius = 26.dp)
                    repeat(6) { RowSkeleton() }
                }
            }
            is Load.Failed -> item(key = "failed") { PageError(leaderboard.message, onRetry) }
            is Load.Ready -> {
                val rows = ranking(leaderboard.value.entries, rankBy)
                standing(rows, rankBy, selection.kind, selection.offset)?.let { s -> item(key = "standing") { StandingCard(s) } }
                val lead = rows.firstOrNull()?.value?.takeIf { it > 0u } ?: 1u
                // Prefixed: a Last.fm name like "standing" would collide with the section keys and crash the list.
                rows.forEach { row -> item(key = "friend:${row.friend.name}") { RankRow(row, lead, rankBy) } }
            }
        }
    }
}

@Composable
private fun RankByMenu(rankBy: RankBy, onRankBy: (RankBy) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Menu(
        expanded = open,
        onExpandedChange = { open = it },
        actions = RankBy.entries.map { MenuAction(it.label, systemName = if (it == rankBy) "checkmark" else null, onClick = { onRankBy(it) }) },
        anchor = { toggle ->
            Row(
                Modifier.heightIn(min = 34.dp).clip(capsule).background(SdatTheme.colors.fill)
                    .clickable(role = Role.Button, onClickLabel = "Rank by", onClick = toggle)
                    .padding(start = 14.dp, end = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Text(rankBy.label, style = SdatType.subheadline.copy(fontWeight = FontWeight.SemiBold))
                SdatIcon("chevron.up.chevron.down", null, size = 18.dp)
            }
        },
    )
}

@Composable
private fun StandingCard(standing: Standing) {
    val colors = SdatTheme.colors
    Row(
        Modifier.padding(start = 16.dp, end = 16.dp, bottom = 12.dp).fillMaxWidth()
            .clip(RoundedCornerShape(26.dp)).background(colors.elevatedBackground).padding(16.dp),
        horizontalArrangement = Arrangement.spacedBy(14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(56.dp).clip(CircleShape).background(colors.accent), contentAlignment = Alignment.Center) {
            Text(standing.place, style = SdatType.title2, color = colors.onAccent)
        }
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(standing.headline, style = SdatType.headline)
            standing.movement?.let { text ->
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    val down = (standing.moved ?: 0) < 0
                    SdatIcon(if (down) "chart.line.downtrend.xyaxis" else "chart.line.uptrend.xyaxis", null, size = 16.dp, tint = colors.accent)
                    Text(text, style = SdatType.subheadline, color = colors.secondaryContent)
                }
            }
            standing.gap?.let { Text(it, style = SdatType.footnote, color = colors.secondaryContent) }
        }
    }
}

@Composable
private fun RankRow(row: RankedFriend, lead: UInt, rankBy: RankBy) {
    val colors = SdatTheme.colors
    val friend = row.friend
    val listening = friend.nowPlaying
    Row(
        Modifier.padding(horizontal = 8.dp).fillMaxWidth().heightIn(min = 62.dp).clip(RoundedCornerShape(20.dp))
            .then(if (friend.isYou) Modifier.background(colors.fill) else Modifier)
            .padding(start = 8.dp, end = 12.dp, top = 4.dp, bottom = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(row.rank.toString(), Modifier.width(22.dp), style = SdatType.headline.copy(fontWeight = FontWeight.Bold), color = colors.secondaryContent, textAlign = TextAlign.Center)
        Avatar(friend.name, friend.imageUrl, 40.dp, friend.isYou)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(
                if (friend.isYou) "You" else friend.name,
                style = SdatType.body.copy(fontWeight = if (friend.isYou) FontWeight.SemiBold else FontWeight.Normal),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            val sub = when {
                listening != null -> "Listening now · $listening"
                friend.topArtist != null -> "Top artist: ${friend.topArtist}"
                else -> null
            }
            sub?.let { Text(it, style = SdatType.footnote, color = if (listening != null) colors.accent else colors.secondaryContent, maxLines = 1, overflow = TextOverflow.Ellipsis) }
            Meter((row.value.toFloat() / lead.toFloat()).coerceAtLeast(0.02f), height = 4.dp)
        }
        Column(Modifier.widthIn(min = 56.dp), horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(StatsFmt.count(row.value), style = SdatType.headline)
            row.moved?.let { moved ->
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(2.dp)) {
                    if (moved != 0) SdatIcon(if (moved > 0) "arrowtriangle.up.fill" else "arrowtriangle.down.fill", if (moved > 0) "Up" else "Down", size = 14.dp, tint = colors.secondaryContent)
                    Text(if (moved == 0) "no change" else "${abs(moved)}", style = SdatType.caption1, color = colors.secondaryContent)
                }
            }
            if (rankBy == RankBy.Artists) Text("artists", style = SdatType.caption1, color = colors.secondaryContent)
        }
    }
}

internal fun shareText(board: Leaderboard, rankBy: RankBy, selection: StatsSelection): String {
    val rows = ranking(board.entries, rankBy)
    val title = StatsFmt.title(selection.kind, selection.offset, LocalDate.now())
    val lines = rows.joinToString("\n") { "${it.rank}. ${if (it.friend.isYou) "Me" else it.friend.name} · ${StatsFmt.plural(it.value, rankBy.unit)}" }
    return "My Last.fm friends, ${title.lowercase()}:\n$lines"
}

private fun Context.share(text: String) {
    val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, text)
    startActivity(Intent.createChooser(send, null))
}
