package com.nichokas.sdat.core

import android.app.Application
import android.media.AudioFormat
import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.audio.AudioSink
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowAudioTrack

@OptIn(UnstableApi::class)
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = Application::class)
class BitPerfectOutputTest {
    @Test fun highResolutionPcmReachesTheAudioTrackWithBitPerfectOff() {
        checkPcm(C.ENCODING_PCM_24BIT, 3)
        checkPcm(C.ENCODING_PCM_32BIT, 4)
    }

    private fun checkPcm(encoding: Int, sampleBytes: Int) {
        val context = RuntimeEnvironment.getApplication()
        val sink = BitPerfectRenderers(context, BitPerfectOutput(context, wanted = false))
            .buildAudioSink(context, enableFloatOutput = false, enableAudioOutputPlaybackParams = false)
        val rate = 96_000
        val pcm = Format.Builder()
            .setSampleMimeType(MimeTypes.AUDIO_RAW)
            .setSampleRate(rate)
            .setChannelCount(2)
            .setPcmEncoding(encoding)
            .build()
        val output = ByteArrayOutputStream()
        val formats = mutableSetOf<Int>()
        val listener = ShadowAudioTrack.OnAudioDataWrittenListener { _, bytes, format ->
            output.write(bytes)
            formats += format.encoding
        }
        ShadowAudioTrack.addAudioDataListener(listener)
        try {
            assertTrue(sink.supportsFormat(pcm))
            sink.configure(AudioSink.AudioSinkConfig.Builder(pcm).build())
            sink.play()

            // Put the samples after Media3's startup fade.
            val frames = rate * 20 / 1000 + 1
            val input = ByteBuffer.allocateDirect(frames * 2 * sampleBytes).order(ByteOrder.LITTLE_ENDIAN)
            val samples = listOf(0x12345600, -0x23456700)
            input.position(input.capacity() - 2 * sampleBytes)
            for (sample in samples) {
                for (byte in (4 - sampleBytes)..3) input.put((sample shr (byte * 8)).toByte())
            }
            input.flip()
            assertTrue("The PCM buffer must be consumed", sink.handleBuffer(input, 0, 1))

            assertEquals(setOf(AudioFormat.ENCODING_PCM_FLOAT), formats)
            val written = ByteBuffer.wrap(output.toByteArray()).order(ByteOrder.LITTLE_ENDIAN)
            assertEquals(frames * 2 * Float.SIZE_BYTES, written.remaining())
            val tail = written.limit() - 2 * Float.SIZE_BYTES
            assertEquals(samples.map { it.toFloat() / 2_147_483_648f }, listOf(written.getFloat(tail), written.getFloat(tail + Float.SIZE_BYTES)))
        } finally {
            ShadowAudioTrack.removeAudioDataListener(listener)
            sink.release()
        }
    }
}
