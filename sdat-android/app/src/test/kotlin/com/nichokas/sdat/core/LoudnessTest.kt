package com.nichokas.sdat.core

import android.app.Application
import androidx.media3.common.Player
import java.lang.reflect.Proxy
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import uniffi.tonearm_ffi.Gain
import uniffi.tonearm_ffi.Quality

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = Application::class)
class LoudnessTest {
    private val prefs = Preferences(RuntimeEnvironment.getApplication(), cacheLimitDefault = { 0u }, atmosDecoder = { false })
    private var volume = -1f
    private val player = Proxy.newProxyInstance(Player::class.java.classLoader, arrayOf(Player::class.java)) { _, method, args ->
        if (method.name == "setVolume") volume = args[0] as Float
        null
    } as Player
    private val loudness = Loudness(player, prefs)

    @Test fun bitPerfectPlaysAtFullVolumeAndKeepsWhatControllersSet() {
        prefs.bitPerfect = true
        loudness.load(Source("", Sound.Stereo(Quality.HI_FI), Origin.NETWORK, Gain(-6.0, 0.9), null), inAlbum = false)
        loudness.setControllerVolume(0.5f)
        assertEquals(1f, volume)
        assertEquals(0.5f, loudness.controllerVolume)

        prefs.bitPerfect = false
        loudness.clearSource()
        assertEquals(0.5f, volume)
    }
}
