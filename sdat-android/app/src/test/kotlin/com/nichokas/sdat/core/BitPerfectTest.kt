package com.nichokas.sdat.core

import android.media.AudioFormat
import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.audio.PcmAudioUtil
import java.nio.ByteBuffer
import java.nio.ByteOrder
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class BitPerfectTest {
    private val stereo = AudioFormat.CHANNEL_OUT_STEREO
    private val mono = AudioFormat.CHANNEL_OUT_MONO
    private val dac = listOf(
        MixerFormat(PcmContainer.Int16, 44_100, stereo),
        MixerFormat(PcmContainer.Packed24, 44_100, stereo),
        MixerFormat(PcmContainer.Int32, 44_100, stereo),
        MixerFormat(PcmContainer.Int32, 96_000, stereo),
    )

    @Test fun aCdTrackGoesToTheDacsSixteenBitMixer() {
        assertEquals(MixerFormat(PcmContainer.Int16, 44_100, stereo), bitPerfectFormat(dac, bits = 16, sampleRate = 44_100, channelMask = stereo))
    }

    @Test fun aHiResTrackTakesTheNarrowestContainerThatHoldsIt() {
        assertEquals(MixerFormat(PcmContainer.Packed24, 44_100, stereo), bitPerfectFormat(dac, bits = 24, sampleRate = 44_100, channelMask = stereo))
        assertEquals(MixerFormat(PcmContainer.Int32, 96_000, stereo), bitPerfectFormat(dac, bits = 24, sampleRate = 96_000, channelMask = stereo))
    }

    @Test fun aSixteenBitTrackFitsAWiderContainerWhenThatIsAllTheDacOffers() {
        assertEquals(MixerFormat(PcmContainer.Int32, 96_000, stereo), bitPerfectFormat(dac, bits = 16, sampleRate = 96_000, channelMask = stereo))
    }

    @Test fun noMixerTakesAnotherRateFewerBitsOrOtherChannels() {
        assertNull(bitPerfectFormat(dac, bits = 16, sampleRate = 48_000, channelMask = stereo))
        assertNull(bitPerfectFormat(listOf(MixerFormat(PcmContainer.Int16, 96_000, stereo)), bits = 24, sampleRate = 96_000, channelMask = stereo))
        assertNull(bitPerfectFormat(dac, bits = 16, sampleRate = 44_100, channelMask = mono))
    }

    @Test fun matchesSpeakerPositionsBeforeContainerDepth() {
        val rear = AudioFormat.CHANNEL_OUT_BACK_LEFT or AudioFormat.CHANNEL_OUT_BACK_RIGHT
        val rearMixer = MixerFormat(PcmContainer.Int16, 44_100, rear)
        val stereoMixer = MixerFormat(PcmContainer.Packed24, 44_100, stereo)
        assertEquals(stereoMixer, bitPerfectFormat(listOf(rearMixer, stereoMixer), 16, 44_100, stereo))
        assertNull(bitPerfectFormat(listOf(rearMixer), 16, 44_100, stereo))
    }

    @Test fun aThirtyTwoBitTrackIsNeverBitPerfectThroughFloat() {
        assertNull(bitPerfectFormat(dac, bits = 32, sampleRate = 44_100, channelMask = stereo))
    }

    @Test fun labelsTheFormatTheDacReceives() {
        assertEquals("16-bit · 44.1 kHz", MixerFormat(PcmContainer.Int16, 44_100, stereo).label)
        assertEquals("32-bit · 192 kHz", MixerFormat(PcmContainer.Int32, 192_000, stereo).label)
    }

    @Test fun readsTheDepthOfAFlacStream() {
        assertEquals(16, flacBits(flac(bits = 16)))
        assertEquals(24, flacBits(flac(bits = 24)))
        assertNull(flacBits(Format.Builder().setSampleMimeType(MimeTypes.AUDIO_AAC).build()))
        assertNull(flacBits(Format.Builder().setSampleMimeType(MimeTypes.AUDIO_FLAC).build()))
    }

    @Test fun everyTwentyFourBitSampleComesBackExactly() {
        roundTrip(bits = 24, PcmContainer.Packed24) { it }
        roundTrip(bits = 24, PcmContainer.Int32) { it shl 8 }
    }

    @Test fun everySixteenBitSampleComesBackExactly() {
        roundTrip(bits = 16, PcmContainer.Int16) { it }
        roundTrip(bits = 16, PcmContainer.Packed24) { it shl 8 }
        roundTrip(bits = 16, PcmContainer.Int32) { it shl 16 }
    }

    @OptIn(UnstableApi::class)
    @Test fun startupRampDoesNotChangeTheSamplesSentToTheDac() {
        val decoded = ByteBuffer.allocateDirect(2 * Float.SIZE_BYTES).order(ByteOrder.nativeOrder())
        decoded.putFloat(0.5f).putFloat(-0.5f).flip()
        val original = UnrampedPcm()

        original.withInput(decoded) {
            val ramped = PcmAudioUtil.rampUpVolume(decoded, C.ENCODING_PCM_FLOAT, Float.SIZE_BYTES, 0, 960)
            val output = ByteBuffer.allocate(2 * Short.SIZE_BYTES)
            floatToPcm(original.samples(ramped), output, PcmContainer.Int16)
            output.flip()
            assertEquals(16_384, output.getShort().toInt())
            assertEquals(-16_384, output.getShort().toInt())
        }
    }

    @Test fun fullScaleFloatClipsInsteadOfWrapping() {
        val out = convert(floatArrayOf(1f, -1f, 2f), PcmContainer.Int16)
        assertEquals(listOf(Short.MAX_VALUE.toInt(), Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()), List(3) { out.getShort().toInt() })
    }

    @Test fun leavesTheSourceWhereItWas() {
        val src = floats(floatArrayOf(0.5f, -0.5f))
        floatToPcm(src, ByteBuffer.allocate(8), PcmContainer.Int32)
        assertEquals(0, src.position())
    }

    /** Feeds every [bits]-deep sample through the decoder's float and back, and checks the integer [container] holds. */
    private fun roundTrip(bits: Int, container: PcmContainer, expected: (Int) -> Int) {
        val chunk = 1 shl 16
        var s = -(1 shl (bits - 1))
        val end = 1 shl (bits - 1)
        while (s < end) {
            val n = minOf(chunk, end - s)
            val out = convert(FloatArray(n) { decoderFloat(s + it, bits) }, container)
            for (i in 0 until n) {
                val got = when (container) {
                    PcmContainer.Int16 -> out.getShort().toInt()
                    PcmContainer.Packed24 -> (out.get().toInt() and 0xFF) or ((out.get().toInt() and 0xFF) shl 8) or (out.get().toInt() shl 16)
                    PcmContainer.Int32 -> out.getInt()
                }
                if (got != expected(s + i)) assertEquals("sample ${s + i}", expected(s + i), got)
            }
            s += n
        }
    }

    /** Android's FLAC decoder: `float_from_i32(sample << (32 - bits))`. */
    private fun decoderFloat(sample: Int, bits: Int) = (sample shl (32 - bits)).toFloat() * (1f / (1L shl 31).toFloat())

    private fun convert(samples: FloatArray, container: PcmContainer): ByteBuffer {
        val out = ByteBuffer.allocate(samples.size * container.bytes)
        floatToPcm(floats(samples), out, container)
        out.flip()
        return out.order(ByteOrder.LITTLE_ENDIAN)
    }

    private fun floats(samples: FloatArray) = ByteBuffer.allocateDirect(samples.size * 4).order(ByteOrder.nativeOrder()).apply {
        samples.forEach { putFloat(it) }
        flip()
    }

    /** A FLAC format as Media3's MP4 extractor makes it: `fLaC`, a STREAMINFO header, then the block. */
    private fun flac(bits: Int): Format {
        val info = BitWriter()
        info.put(4096, 16).put(4096, 16).put(0, 24).put(0, 24)
        info.put(44_100, 20).put(2 - 1, 3).put(bits - 1, 5).put(0, 36)
        repeat(16) { info.put(0, 8) }
        val data = byteArrayOf(0x66, 0x4C, 0x61, 0x43, 0x80.toByte(), 0, 0, 34) + info.bytes()
        return Format.Builder().setSampleMimeType(MimeTypes.AUDIO_FLAC).setInitializationData(listOf(data)).build()
    }

    private class BitWriter {
        private val bits = mutableListOf<Boolean>()

        fun put(value: Long, count: Int) = apply { for (i in count - 1 downTo 0) bits += (value shr i) and 1L == 1L }

        fun put(value: Int, count: Int) = put(value.toLong(), count)

        fun bytes() = ByteArray(bits.size / 8) { b -> (0 until 8).fold(0) { acc, i -> (acc shl 1) or if (bits[b * 8 + i]) 1 else 0 }.toByte() }
    }
}
