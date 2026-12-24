package com.nichokas.sdat.ui

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import coil3.ImageLoader
import coil3.SingletonImageLoader
import coil3.annotation.DelicateCoilApi
import coil3.asImage
import coil3.decode.DataSource
import coil3.intercept.Interceptor
import coil3.request.SuccessResult
import coil3.request.crossfade
import java.io.File
import kotlinx.coroutines.Dispatchers
import uniffi.tonearm_ffi.AlbumRef
import uniffi.tonearm_ffi.ArtistRef
import uniffi.tonearm_ffi.LyricLine
import uniffi.tonearm_ffi.Lyrics
import uniffi.tonearm_ffi.Track

/** Fictional music for screenshots. Its covers are drawn here, or read from the folder in SDAT_ART as `<name>.jpg`. */
object SampleArt {
    const val SUNSET = "preview_cover1"
    const val BLACK = "preview_cover2"
    const val TEAL = "preview_cover3"
    const val LIGHT = "preview_cover4"
    const val BLUE = "preview_cover5"
    const val GREY = "preview_cover6"
    const val PORTRAIT = "preview_artist"

    /** Sky, disc and ground of each cover. */
    private val drawn = mapOf(
        SUNSET to listOf(0xFF2B2F6B, 0xFFFFD27A, 0xFFB04C66),
        BLACK to listOf(0xFF0A0B10, 0xFF1A2030, 0xFF0A0B10),
        TEAL to listOf(0xFF0F6B5C, 0xFFF4D35E, 0xFF0F6B5C),
        LIGHT to listOf(0xFFF3EFE6, 0xFFD7263D, 0xFFF3EFE6),
        BLUE to listOf(0xFF050A30, 0xFF66CCFF, 0xFF1746A2),
        GREY to listOf(0xFF1D1D1D, 0xFF7D7D7D, 0xFFD9D9D9),
        PORTRAIT to listOf(0xFF6B6862, 0xFFD9B29C, 0xFF3A2D27),
    )

    private val covers = mutableMapOf<String, Bitmap>()

    private fun cover(name: String) = covers.getOrPut(name) {
        System.getenv("SDAT_ART")?.let { BitmapFactory.decodeFile(File(it, "$name.jpg").path) }?.let { return@getOrPut it }
        val (sky, disc, ground) = drawn.getValue(name).map { it.toInt() }
        Bitmap.createBitmap(400, 400, Bitmap.Config.ARGB_8888).also { bitmap ->
            val canvas = Canvas(bitmap)
            canvas.drawPaint(Paint().apply { shader = LinearGradient(0f, 0f, 0f, 400f, sky, ground, Shader.TileMode.CLAMP) })
            canvas.drawCircle(230f, 170f, 95f, Paint(Paint.ANTI_ALIAS_FLAG).apply { color = disc })
        }
    }

    /** Every image request of the app answers with the sample its url names, at once. */
    @OptIn(DelicateCoilApi::class)
    fun install(context: Context) = SingletonImageLoader.setUnsafe(
        ImageLoader.Builder(context)
            .coroutineContext(Dispatchers.Main.immediate)
            .interceptorCoroutineContext(Dispatchers.Main.immediate)
            .components {
                add(Interceptor {
                    // A crossfade counts from its first draw, which is the capture itself.
                    val request = it.request.newBuilder().crossfade(false).build()
                    SuccessResult(cover(request.data as String).asImage(), request, DataSource.MEMORY)
                })
            }
            .build(),
    )

    fun track(id: String, title: String, artist: String, album: String, cover: String, secs: Int = 248, explicit: Boolean = false) = Track(
        id = id,
        title = title,
        version = "",
        durationSecs = secs.toUInt(),
        explicit = explicit,
        streamable = true,
        artists = listOf(ArtistRef("artist $artist", artist, PORTRAIT)),
        album = AlbumRef("album $album", album, cover, cover, null),
        bpm = null,
    )

    val alpenglow = track("1", "Alpenglow", "June Atlas", "When the Light Fades", SUNSET)
    val blackCoil = track("2", "Black Coil", "Iron Vale", "Black Coil", BLACK, 331)
    val lyrics = Lyrics.Synced(
        listOf(
            61.0 to "Snow on the ridge, a borrowed coat", 68.0 to "You said the dark would take its time", 75.0 to "",
            84.0 to "Hold the last of the light", 89.0 to "Let the valley turn to blue", 95.0 to "I can see the whole way home",
            101.0 to "Every window burning through", 108.0 to "When the light fades, leave it be", 115.0 to "",
            126.0 to "Morning owes us nothing now", 133.0 to "Only colour, only sound",
        ).map { (secs, text) -> LyricLine(secs, text) },
    )
    val queue = listOf(
        track("3", "Paper Lanterns", "June Atlas", "When the Light Fades", SUNSET, 201),
        track("4", "Tidewater", "Saltmarsh Radio", "Longshore", TEAL, 224),
        track("5", "Red Square, Black Circle", "Studio Nord", "Forms", LIGHT, 187, explicit = true),
        track("6", "Frequency Hall", "Kilohertz", "Signal", BLUE, 305),
        track("7", "Half Tone", "Greyscale", "Contrast", GREY, 176),
        track("8", "Slow Descent Into the Harbour Lights", "June Atlas", "When the Light Fades", SUNSET, 412),
        track("9", "Undertow", "Saltmarsh Radio", "Longshore", TEAL, 239),
        blackCoil,
    )
}
