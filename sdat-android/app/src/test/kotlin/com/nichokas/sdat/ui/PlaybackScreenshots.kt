package com.nichokas.sdat.ui

import android.app.Application
import android.os.Looper
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.core.Accent
import com.nichokas.sdat.core.AppTab
import com.nichokas.sdat.core.Favs
import com.nichokas.sdat.core.NavState
import com.nichokas.sdat.core.Playback
import com.nichokas.sdat.core.PlaybackStore
import com.nichokas.sdat.core.Preferences
import com.nichokas.sdat.core.Repeat
import com.nichokas.sdat.core.SavedQueue
import com.nichokas.sdat.core.SavedState
import com.nichokas.sdat.core.Secrets
import com.nichokas.sdat.ui.kit.SdatTheme
import org.junit.After
import org.junit.Before
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import uniffi.tonearm_ffi.Track

/** Screens that need a player: one that restored its queue, as after a restart. */
abstract class PlaybackScreenshots : Screenshots() {
    private val context: Application = RuntimeEnvironment.getApplication()
    protected var playback: Playback? = null

    @Before fun art() = SampleArt.install(context)

    @After fun release() { playback?.stop() }

    /** A player that restored [track] and a queue behind it. */
    protected fun restore(track: Track, shuffle: Boolean = false, repeat: Repeat = Repeat.Off): Playback {
        val tracks = listOf(track) + SampleArt.queue.filter { it.id != track.id }
        Favs.mark(tracks.map { it.id })
        val store = PlaybackStore(context.filesDir)
        store.saveQueue(SavedQueue(1, 0, tracks, tracks.indices.toList(), emptyList(), endless = false, source = track.album?.title))
        store.saveState(SavedState(1, track, 0, 96.0, repeat, shuffle))
        return Playback(context, Preferences(context, { 1_000_000uL }, { false }), Secrets(context)).also {
            playback = it
            settle { it.track != null }
        }
    }

    private fun settle(done: () -> Boolean) {
        repeat(100) {
            if (done()) return
            Thread.sleep(20)
            shadowOf(Looper.getMainLooper()).idle()
        }
        check(done()) { "The player did not restore its queue" }
    }

    /** The player's pages on the sheet's colour: Robolectric does not capture the window of a bottom sheet. */
    protected fun playerPage(name: String, dark: Boolean, playback: Playback, act: () -> Unit = {}, content: @Composable () -> Unit) = snap(name, act) {
        SdatTheme(Accent.Blue, isDark = dark) {
            CoverTheme(playback.track?.album?.coverUrl) {
                CompositionLocalProvider(LocalTrackPlayer provides playback) {
                    // The room of the system bars, 24 dp each, and of the sheet's handle.
                    Box(Modifier.fillMaxSize().background(SdatTheme.colors.sheet).padding(top = 45.dp, bottom = 24.dp)) { content() }
                }
            }
        }
    }

    /** LyricsScreenshots still passes the `showQueue` the page took before it had the queue itself. */
    @Composable
    internal fun NowPlayingPage(playback: Playback, track: Track, onDismiss: () -> Unit, @Suppress("unused") showQueue: () -> Unit, lyrics: LyricsCache) =
        NowPlayingPage(playback, track, onDismiss, lyrics)

    /** A pushed page or a tab's root as the app shows it, above the bottom bar. */
    protected fun appPage(name: String, dark: Boolean, playing: Track = SampleArt.queue[1], act: () -> Unit = {}, content: @Composable () -> Unit) {
        val playback = restore(playing)
        snap(name, act) {
            SdatTheme(Accent.Blue, isDark = dark) {
                CompositionLocalProvider(LocalTrackPlayer provides playback) {
                    Column(Modifier.fillMaxSize()) {
                        Box(Modifier.weight(1f)) { content() }
                        BottomBar(playback, NavState(tab = AppTab.Collection))
                    }
                }
            }
        }
    }
}
