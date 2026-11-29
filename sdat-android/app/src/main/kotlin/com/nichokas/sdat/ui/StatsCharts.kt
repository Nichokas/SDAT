package com.nichokas.sdat.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.core.StatsFmt
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import kotlin.math.cos
import kotlin.math.sin

/** A thin rounded track filled to [fraction]; [marker] draws the previous period's value as an upright tick. */
@Composable
fun Meter(fraction: Float, modifier: Modifier = Modifier, height: Dp = 6.dp, marker: Float? = null, minFill: Dp = 0.dp) {
    val colors = SdatTheme.colors
    val tick = if (marker != null) 10.dp else 0.dp
    Canvas(modifier.fillMaxWidth().height(height + tick)) {
        val top = tick.toPx() / 2
        val h = height.toPx()
        val r = CornerRadius(h / 2)
        drawRoundRect(colors.fill, Offset(0f, top), Size(size.width, h), r)
        val f = fraction.coerceIn(0f, 1f)
        if (f > 0f) drawRoundRect(colors.accent, Offset(0f, top), Size((size.width * f).coerceAtLeast(minFill.toPx()), h), r)
        if (marker != null) {
            val x = size.width * marker.coerceIn(0f, 1f)
            val w = 4.dp.toPx()
            val ring = 2.dp.toPx()
            drawRoundRect(colors.elevatedBackground, Offset(x - w / 2 - ring, 0f), Size(w + 2 * ring, size.height), CornerRadius(w / 2 + ring))
            drawRoundRect(colors.content, Offset(x - w / 2, ring), Size(w, size.height - 2 * ring), CornerRadius(w / 2))
        }
    }
}

/** One bar per bucket under its [labels]; the busiest bar is in the accent and carries its count. */
@Composable
fun PeriodBars(values: List<UInt>, labels: List<String>, description: String, modifier: Modifier = Modifier) {
    val colors = SdatTheme.colors
    val measurer = rememberTextMeasurer()
    val valueStyle = SdatType.caption1.copy(fontWeight = FontWeight.SemiBold, color = colors.content)
    val labelStyle = SdatType.caption1.copy(color = colors.secondaryContent)
    val max = values.maxOrNull() ?: 0u
    val peak = if (max > 0u) values.indexOf(max) else -1
    val dim = lerp(colors.elevatedBackground, colors.accent, 0.55f)
    Canvas(modifier.fillMaxWidth().height(152.dp).semantics { contentDescription = description }) {
        if (values.isEmpty()) return@Canvas
        val gap = (if (values.size > 12) 3.dp else 8.dp).toPx()
        val column = (size.width - gap * (values.size - 1)) / values.size
        val bar = column.coerceAtMost(30.dp.toPx())
        val labelHeight = 16.dp.toPx()
        val floor = size.height - labelHeight - 8.dp.toPx()
        val tallest = floor - labelHeight - 4.dp.toPx()
        values.forEachIndexed { i, v ->
            val centre = i * (column + gap) + column / 2
            val h = if (max == 0u) 0f else (tallest * v.toFloat() / max.toFloat()).coerceAtLeast(if (v > 0u) 4.dp.toPx() else 0f)
            val stub = if (h == 0f) 3.dp.toPx() else h
            drawRoundRect(
                if (i == peak) colors.accent else if (h == 0f) colors.fill else dim,
                Offset(centre - bar / 2, floor - stub),
                Size(bar, stub),
                CornerRadius((bar / 2).coerceAtMost(8.dp.toPx())),
            )
            if (i == peak) centredText(measurer.measure(StatsFmt.count(v), valueStyle), centre, floor - h - 4.dp.toPx() - labelHeight)
            val label = labels.getOrNull(i).orEmpty()
            if (label.isNotEmpty()) centredText(measurer.measure(label, labelStyle), centre, size.height - labelHeight)
        }
    }
}

private fun DrawScope.centredText(layout: TextLayoutResult, x: Float, top: Float) =
    drawText(layout, topLeft = Offset(x - layout.size.width / 2f, top))

// A 300-unit clock face: hour wedges grow from the inner ring towards the outer one.
private const val FACE = 300f
private const val INNER = 46f
private const val OUTER = 124f

/** Scrobbles per hour as wedges round a 24-hour dial, midnight at the top; the busiest hour in [peakColor]. */
@Composable
fun ClockFace(hours: List<UInt>, color: Color, peakColor: Color, modifier: Modifier = Modifier, rings: List<Float> = listOf(85f, OUTER)) {
    val ringColor = SdatTheme.colors.separator
    val empty = SdatTheme.colors.fill
    Canvas(modifier) {
        val scale = size.minDimension / FACE
        val dash = PathEffect.dashPathEffect(floatArrayOf(2 * scale, 4 * scale))
        for (r in rings) drawCircle(ringColor, r * scale, center, style = Stroke(1.5f * scale, pathEffect = dash))
        val max = hours.maxOrNull() ?: 0u
        val peak = if (max > 0u) hours.indexOf(max) else -1
        hours.forEachIndexed { h, v ->
            val share = if (max == 0u) 0f else v.toFloat() / max.toFloat()
            val tint = when {
                h == peak -> peakColor
                max == 0u -> empty
                else -> color
            }
            drawPath(wedge(h, INNER + 3 + (OUTER - INNER - 3) * share, scale), tint)
        }
    }
}

private fun DrawScope.wedge(hour: Int, radius: Float, scale: Float): Path {
    val start = hour * 15 + 1.5f
    val sweep = 15 - 3f
    fun point(degrees: Float, r: Float): Offset {
        val t = Math.toRadians(degrees.toDouble())
        return Offset(center.x + r * scale * sin(t).toFloat(), center.y - r * scale * cos(t).toFloat())
    }
    fun ring(r: Float) = Rect(center, r * scale)
    return Path().apply {
        moveTo(point(start, INNER).x, point(start, INNER).y)
        point(start, radius).let { lineTo(it.x, it.y) }
        // Path angles run clockwise from 3 o'clock; the clock's run clockwise from 12.
        arcTo(ring(radius), start - 90, sweep, false)
        point(start + sweep, INNER).let { lineTo(it.x, it.y) }
        arcTo(ring(INNER), start + sweep - 90, -sweep, false)
        close()
    }
}

/** The listening clock: [ClockFace] with the busiest hour in its middle and the quarter hours round it. */
@Composable
fun ListeningClock(hours: List<UInt>, peak: String, quarters: List<String>, description: String, modifier: Modifier = Modifier) {
    val colors = SdatTheme.colors
    val small = SdatType.caption2.copy(color = colors.secondaryContent)
    Box(modifier.size(270.dp).semantics(mergeDescendants = true) { contentDescription = description }) {
        ClockFace(hours, colors.accent, colors.content, Modifier.size(270.dp))
        Column(Modifier.align(Alignment.Center), horizontalAlignment = Alignment.CenterHorizontally) {
            Text(peak, style = SdatType.title3.copy(fontWeight = FontWeight.Bold), color = colors.content)
            Text("busiest hour", style = small)
        }
        Text(quarters[0], Modifier.align(Alignment.TopCenter), style = small)
        Text(quarters[1], Modifier.align(Alignment.CenterEnd), style = small)
        Text(quarters[2], Modifier.align(Alignment.BottomCenter), style = small)
        Text(quarters[3], Modifier.align(Alignment.CenterStart), style = small)
    }
}

/** Each genre's share over the chart's points as a smooth line, the first genre drawn on top. */
@Composable
fun GenreLines(series: List<List<Float>>, colors: List<Color>, description: String, modifier: Modifier = Modifier) {
    val grid = SdatTheme.colors.separator
    Canvas(modifier.fillMaxWidth().height(120.dp).semantics { contentDescription = description }) {
        val inset = 6.dp.toPx()
        for (y in listOf(inset, size.height / 2, size.height - inset)) drawLine(grid, Offset(0f, y), Offset(size.width, y), 1.dp.toPx())
        // Shares are small parts of the whole, so the busiest genre sets the top of the chart.
        val top = series.flatten().maxOrNull()?.takeIf { it > 0f }?.times(1.1f) ?: return@Canvas
        series.indices.reversed().forEach { s ->
            val values = series[s]
            val points = values.mapIndexed { i, v ->
                val x = if (values.size == 1) size.width / 2 else i * size.width / (values.size - 1)
                Offset(x, inset + (1 - v / top) * (size.height - 2 * inset))
            }
            val color = colors[s % colors.size]
            if (points.size == 1) drawCircle(color, 3.dp.toPx(), points[0]) else drawPath(smooth(points), color, style = Stroke(2.5.dp.toPx(), cap = StrokeCap.Round))
        }
    }
}

/** A Catmull-Rom curve through [p]. */
private fun smooth(p: List<Offset>): Path = Path().apply {
    moveTo(p[0].x, p[0].y)
    for (i in 0 until p.size - 1) {
        val a = p.getOrElse(i - 1) { p[i] }
        val b = p[i]
        val c = p[i + 1]
        val d = p.getOrElse(i + 2) { c }
        cubicTo(b.x + (c.x - a.x) / 6, b.y + (c.y - a.y) / 6, c.x - (d.x - b.x) / 6, c.y - (d.y - b.y) / 6, c.x, c.y)
    }
}
