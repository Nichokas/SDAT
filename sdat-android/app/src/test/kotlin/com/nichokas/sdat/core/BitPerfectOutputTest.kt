package com.nichokas.sdat.core

import android.app.Application
import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.audio.DefaultAudioSink
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

@OptIn(UnstableApi::class)
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = Application::class)
class BitPerfectOutputTest {
    @Test fun highResolutionPcmStillPlaysWithBitPerfectOff() {
        val context = RuntimeEnvironment.getApplication()
        val sink = DefaultAudioSink.Builder(context)
            .setEnableFloatOutput(true)
            .setAudioOutputProvider(BitPerfectOutput(context, wanted = false))
            .build()

        for (encoding in listOf(C.ENCODING_PCM_24BIT, C.ENCODING_PCM_32BIT)) {
            val pcm = Format.Builder()
                .setSampleMimeType(MimeTypes.AUDIO_RAW)
                .setSampleRate(96_000)
                .setChannelCount(2)
                .setPcmEncoding(encoding)
                .build()
            assertTrue("PCM encoding $encoding must play with bit-perfect off", sink.supportsFormat(pcm))
        }
    }
}
