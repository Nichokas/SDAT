package com.nichokas.sdat.core

import android.app.Application
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import uniffi.tonearm_ffi.Quality
import uniffi.tonearm_ffi.StreamRequest

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = Application::class)
class StreamRequestTest {
    private val context = RuntimeEnvironment.getApplication()

    private fun preferences(atmosSupported: Boolean) = Preferences(context, cacheLimitDefault = { 0u }, atmosDecoder = { atmosSupported })

    @Test fun atmosIsOffUntilTurnedOn() {
        assertEquals(StreamRequest(Quality.HI_FI, atmos = false), preferences(atmosSupported = true).streamRequest)
    }

    @Test fun atmosIsAskedForOnceOnAndKeptAcrossLaunches() {
        preferences(atmosSupported = true).apply { streamingQuality = Quality.CD; dolbyAtmos = true }
        val relaunched = Preferences(context, cacheLimitDefault = { 0u }, atmosDecoder = { true })
        assertEquals(StreamRequest(Quality.CD, atmos = true), relaunched.streamRequest)
    }

    @Test fun aDeviceWithoutADecoderNeverAsksForAtmos() {
        val prefs = preferences(atmosSupported = false).apply { dolbyAtmos = true }
        assertEquals(StreamRequest(Quality.HI_FI, atmos = false), prefs.streamRequest)
    }

    @Config(sdk = [33])
    @Test fun restoredBitPerfectDoesNotDisableAtmosOnAndroid13() {
        preferences(atmosSupported = true).apply { dolbyAtmos = true; bitPerfect = true }
        val restored = preferences(atmosSupported = true)
        assertEquals(false, restored.bitPerfect)
        assertEquals(StreamRequest(Quality.HI_FI, atmos = true), restored.streamRequest)
    }

    @Test fun bitPerfectAsksForTheStereoMixAndKeepsTheAtmosChoice() {
        val prefs = preferences(atmosSupported = true).apply { dolbyAtmos = true; bitPerfect = true }
        assertEquals(StreamRequest(Quality.HI_FI, atmos = false), prefs.streamRequest)
        prefs.bitPerfect = false
        assertEquals(StreamRequest(Quality.HI_FI, atmos = true), prefs.streamRequest)
    }
}
