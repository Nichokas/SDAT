package com.nichokas.sdat.core

import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.UnstableApi
import androidx.media3.extractor.FlacStreamMetadata
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.round

/** The integer samples a USB DAC's bit-perfect mixer takes. [encoding] is both Media3's and AudioFormat's constant. */
enum class PcmContainer(val bits: Int, val bytes: Int, val encoding: Int) {
    Int16(16, 2, C.ENCODING_PCM_16BIT),
    Packed24(24, 3, C.ENCODING_PCM_24BIT),
    Int32(32, 4, C.ENCODING_PCM_32BIT);

    companion object {
        fun of(encoding: Int) = entries.firstOrNull { it.encoding == encoding }
    }
}

/** A format a DAC's bit-perfect mixer offers. */
data class MixerFormat(val container: PcmContainer, val sampleRate: Int, val channelMask: Int) {
    val channels: Int get() = Integer.bitCount(channelMask)
}

val MixerFormat.label: String
    get() {
        val khz = sampleRate / 1000.0
        val rate = if (khz % 1.0 == 0.0) khz.toInt().toString() else khz.toString()
        return "${container.bits}-bit · $rate kHz"
    }

/** A lossless stream's sample depth, carried from its input format to the audio output as Format.customData. */
data class LosslessBits(val bits: Int)

/** The offered format that takes [bits]-deep samples unchanged: the narrowest container that holds them, so a DAC
 * that offers 16-bit receives a CD track as 16-bit. None above 24 bits: the decoder's float keeps only 24. */
fun bitPerfectFormat(offered: Collection<MixerFormat>, bits: Int, sampleRate: Int, channelMask: Int): MixerFormat? =
    if (bits > FLOAT_EXACT_BITS) null
    else offered.filter { it.sampleRate == sampleRate && it.channelMask == channelMask && it.container.bits >= bits }.minByOrNull { it.container.bits }

private const val FLOAT_EXACT_BITS = 24

/** The depth in a FLAC stream's STREAMINFO. Media3 keeps that block in the initialization data after `fLaC` and the
 * block header, from an MP4 `dfLa` box as from a FLAC file. */
@OptIn(UnstableApi::class)
fun flacBits(format: Format): Int? {
    if (format.sampleMimeType != MimeTypes.AUDIO_FLAC) return null
    val data = format.initializationData.firstOrNull() ?: return null
    if (data.size < STREAMINFO_OFFSET + STREAMINFO_SIZE) return null
    return FlacStreamMetadata(data, STREAMINFO_OFFSET).bitsPerSample.takeIf { it in 4..32 }
}

private const val STREAMINFO_OFFSET = 8
private const val STREAMINFO_SIZE = 34

/**
 * Writes [src]'s native-order float samples to [dst] as [container] integers, little-endian as AudioTrack takes them,
 * without moving [src]. Android's FLAC decoder makes each float as `(s << (32 - bits)) * 2^-31`, which is exact up to
 * 24 bits, so scaling back gives the decoded integer.
 */
fun floatToPcm(src: ByteBuffer, dst: ByteBuffer, container: PcmContainer) {
    val samples = src.duplicate().order(ByteOrder.nativeOrder())
    dst.order(ByteOrder.LITTLE_ENDIAN)
    val full = (1L shl (container.bits - 1)).toDouble()
    val min = -(1L shl (container.bits - 1))
    val max = (1L shl (container.bits - 1)) - 1
    while (samples.remaining() >= Float.SIZE_BYTES) {
        val v = round(samples.getFloat() * full).toLong().coerceIn(min, max)
        when (container) {
            PcmContainer.Int16 -> dst.putShort(v.toInt().toShort())
            PcmContainer.Packed24 -> {
                dst.put(v.toByte())
                dst.put((v shr 8).toByte())
                dst.put((v shr 16).toByte())
            }
            PcmContainer.Int32 -> dst.putInt(v.toInt())
        }
    }
}

/** Media3 1.11.1's float PCM path passes the decoder buffer straight to the output, except for the startup ramp.
 * The ramp consumes the input and writes a same-sized copy. Keep a view of the original while the sink handles it. */
internal class UnrampedPcm {
    private var input: ByteBuffer? = null
    private var original: ByteBuffer? = null

    fun <T> withInput(buffer: ByteBuffer, handle: () -> T): T {
        input = buffer
        original = buffer.duplicate()
        try {
            return handle()
        } finally {
            input = null
            original = null
        }
    }

    fun samples(buffer: ByteBuffer): ByteBuffer {
        val source = input ?: return buffer
        val view = original ?: return buffer
        return if (source !== buffer && !source.hasRemaining() && view.remaining() == buffer.remaining()) view else buffer
    }
}
