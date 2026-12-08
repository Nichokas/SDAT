package com.nichokas.sdat.core

import android.content.Context
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.media.AudioMixerAttributes
import android.os.Build
import android.os.Handler
import android.os.Looper
import androidx.annotation.OptIn
import androidx.annotation.RequiresApi
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.media3.common.C
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.DecoderReuseEvaluation
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.FormatHolder
import androidx.media3.exoplayer.Renderer
import androidx.media3.exoplayer.audio.AudioOutput
import androidx.media3.exoplayer.audio.AudioOutputProvider.FormatConfig
import androidx.media3.exoplayer.audio.AudioOutputProvider.FormatSupport
import androidx.media3.exoplayer.audio.AudioOutputProvider.OutputConfig
import androidx.media3.exoplayer.audio.AudioRendererEventListener
import androidx.media3.exoplayer.audio.AudioSink
import androidx.media3.exoplayer.audio.AudioTrackAudioOutputProvider
import androidx.media3.exoplayer.audio.DefaultAudioSink
import androidx.media3.exoplayer.audio.ForwardingAudioOutput
import androidx.media3.exoplayer.audio.ForwardingAudioOutputProvider
import androidx.media3.exoplayer.audio.MediaCodecAudioRenderer
import androidx.media3.exoplayer.mediacodec.MediaCodecSelector
import java.nio.ByteBuffer

/** What the bit-perfect switch achieves right now. */
sealed interface BitPerfectState {
    data object Off : BitPerfectState
    /** Apps reach a DAC's bit-perfect mixer from Android 14. */
    data object Unavailable : BitPerfectState
    data object NoDac : BitPerfectState
    /** A DAC is connected, but nothing has played to it yet or what plays isn't lossless in a format it offers. */
    data class Ready(val dac: String) : BitPerfectState
    data class Active(val dac: String, val format: MixerFormat) : BitPerfectState
}

/**
 * Bit-perfect output to a USB DAC. While [wanted], decoders hand over float, which holds a lossless sample exactly.
 * For a FLAC stream whose depth and rate the DAC's bit-perfect mixer offers, this makes that mixer the preferred one
 * and opens the AudioTrack in its integer format, turning the floats back into the decoded integers on write.
 */
@OptIn(UnstableApi::class)
internal class BitPerfectOutput(context: Context, wanted: Boolean) :
    ForwardingAudioOutputProvider(AudioTrackAudioOutputProvider.Builder(context).build()) {
    private val audio = context.getSystemService(AudioManager::class.java)
    private val main = Handler(Looper.getMainLooper())

    /** Read on the playback thread; set through [setWanted]. */
    @Volatile var wanted = wanted
        private set
    @Volatile private var dac: Dac? = null
    private var dacName by mutableStateOf<String?>(null)
    private var active by mutableStateOf<MixerFormat?>(null)

    /** On the main thread, when a DAC with a bit-perfect mixer is plugged in. */
    var onDacArrived: (() -> Unit)? = null

    /** From the last [getOutputConfig]: DefaultAudioSink builds every AudioTrack from its newest configuration, as a
     * flush promotes the pending one. Playback thread only. */
    private var planned: Plan? = null
    private var preferred: Plan? = null

    init {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) registerDacs()
    }

    fun state(on: Boolean): BitPerfectState {
        val name = dacName
        val format = active
        return when {
            Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE -> BitPerfectState.Unavailable
            !on -> BitPerfectState.Off
            name == null -> BitPerfectState.NoDac
            format == null -> BitPerfectState.Ready(name)
            else -> BitPerfectState.Active(name, format)
        }
    }

    /** Main thread. The current track has to be set up again for decoders and the AudioTrack to follow. */
    fun setWanted(on: Boolean) {
        wanted = on
        if (!on) {
            prefer(null)
            active = null
        }
    }

    // Without bit-perfect, decoders keep handing over 16-bit samples, as they did before this output existed.
    override fun getFormatSupport(formatConfig: FormatConfig): FormatSupport =
        if (!wanted && formatConfig.format.pcmEncoding == C.ENCODING_PCM_FLOAT) FormatSupport.UNSUPPORTED else super.getFormatSupport(formatConfig)

    override fun getOutputConfig(formatConfig: FormatConfig): OutputConfig =
        super.getOutputConfig(formatConfig).also { planned = planFor(formatConfig) }

    override fun getAudioOutput(config: OutputConfig): AudioOutput {
        val plan = planned?.takeIf { it.fits(config) && prefer(it) }
        if (plan == null) prefer(null)
        main.post { active = plan?.format }
        return PlannedOutput(super.getAudioOutput(plan?.trackConfig(config) ?: config), plan)
    }

    private fun planFor(formatConfig: FormatConfig): Plan? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) return null
        val format = formatConfig.format
        val dac = dac ?: return null
        if (!wanted || format.pcmEncoding != C.ENCODING_PCM_FLOAT) return null
        val bits = (format.customData as? LosslessBits)?.bits ?: return null
        val target = bitPerfectFormat(dac.mixers.keys, bits, format.sampleRate, format.channelCount) ?: return null
        val mixer = dac.mixers.getValue(target)
        return Plan(dac.device, mixer, target, mixer.format.channelMask, formatConfig.audioAttributes.platformAudioAttributes)
    }

    /** Makes [plan]'s mixer the preferred one, or none; false when the system refuses it. */
    @Synchronized
    private fun prefer(plan: Plan?): Boolean {
        if (plan == preferred) return true
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) return plan == null
        preferred?.let { old -> runCatching { audio.clearPreferredMixerAttributes(old.attributes, old.device) } }
        preferred = null
        if (plan == null) return true
        val set = runCatching { audio.setPreferredMixerAttributes(plan.attributes, plan.device, plan.mixer) }.getOrDefault(false)
        if (set) preferred = plan
        return set
    }

    @RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
    private fun registerDacs() {
        audio.registerAudioDeviceCallback(object : AudioDeviceCallback() {
            override fun onAudioDevicesAdded(added: Array<out AudioDeviceInfo>) = scan()
            override fun onAudioDevicesRemoved(removed: Array<out AudioDeviceInfo>) = scan()
        }, main)
    }

    @RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
    private fun scan() {
        val found = audio.getDevices(AudioManager.GET_DEVICES_OUTPUTS).firstNotNullOfOrNull(::bitPerfectDac)
        val before = dac
        if (found?.device?.id == before?.device?.id) return
        dac = found
        dacName = found?.device?.productName?.toString()
        active = null
        if (found != null && wanted) onDacArrived?.invoke()
    }

    @RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
    private fun bitPerfectDac(device: AudioDeviceInfo): Dac? {
        val mixers = buildMap {
            for (m in audio.getSupportedMixerAttributes(device)) {
                if (m.mixerBehavior != AudioMixerAttributes.MIXER_BEHAVIOR_BIT_PERFECT) continue
                val container = PcmContainer.of(m.format.encoding) ?: continue
                putIfAbsent(MixerFormat(container, m.format.sampleRate, m.format.channelCount), m)
            }
        }
        return if (mixers.isEmpty()) null else Dac(device, mixers)
    }

    private class Dac(val device: AudioDeviceInfo, val mixers: Map<MixerFormat, AudioMixerAttributes>)

    private data class Plan(
        val device: AudioDeviceInfo,
        val mixer: AudioMixerAttributes,
        val format: MixerFormat,
        val channelMask: Int,
        val attributes: android.media.AudioAttributes,
    ) {
        fun fits(config: OutputConfig) = config.encoding == C.ENCODING_PCM_FLOAT && !config.isOffload && !config.isTunneling &&
            config.sampleRate == format.sampleRate && Integer.bitCount(config.channelMask) == format.channels

        /** The AudioTrack in the mixer's own format, buffering as long as the float one would. */
        fun trackConfig(config: OutputConfig): OutputConfig {
            val frames = config.bufferSize / (Float.SIZE_BYTES * format.channels)
            return config.buildUpon()
                .setEncoding(format.container.encoding)
                .setChannelMask(channelMask)
                .setBufferSize(frames * format.container.bytes * format.channels)
                .build()
        }
    }

    /** DefaultAudioSink writes float; with a [plan], the AudioTrack under this takes the mixer's integers. */
    private inner class PlannedOutput(output: AudioOutput, private val plan: Plan?) : ForwardingAudioOutput(output) {
        private var scratch: ByteBuffer = ByteBuffer.allocateDirect(0)

        override fun write(buffer: ByteBuffer, encodedAccessUnitCount: Int, presentationTimeUs: Long): Boolean {
            val container = plan?.format?.container ?: return super.write(buffer, encodedAccessUnitCount, presentationTimeUs)
            val size = buffer.remaining() / Float.SIZE_BYTES * container.bytes
            if (scratch.capacity() < size) scratch = ByteBuffer.allocateDirect(size)
            scratch.clear()
            floatToPcm(buffer, scratch, container)
            scratch.flip()
            val handled = super.write(scratch, encodedAccessUnitCount, presentationTimeUs)
            buffer.position(buffer.position() + scratch.position() / container.bytes * Float.SIZE_BYTES)
            return handled
        }

        // A next track that needs another mixer, or none, gets an AudioTrack of its own.
        override fun canReuseAudioOutput(currentConfig: OutputConfig, newFormat: FormatConfig, newConfig: OutputConfig) =
            super.canReuseAudioOutput(currentConfig, newFormat, newConfig) && planFor(newFormat) == plan
    }
}

/** ExoPlayer's renderers with [output] behind the audio sink, and each FLAC stream's depth passed on to it. */
@OptIn(UnstableApi::class)
internal class BitPerfectRenderers(context: Context, private val output: BitPerfectOutput) : DefaultRenderersFactory(context) {
    override fun buildAudioSink(context: Context, enableFloatOutput: Boolean, enableAudioOutputPlaybackParams: Boolean): AudioSink =
        DefaultAudioSink.Builder(context)
            .setEnableFloatOutput(true)
            .setEnableAudioOutputPlaybackParameters(enableAudioOutputPlaybackParams)
            .setAudioOutputProvider(output)
            .build()

    override fun buildAudioRenderers(
        context: Context,
        extensionRendererMode: Int,
        mediaCodecSelector: MediaCodecSelector,
        enableDecoderFallback: Boolean,
        audioSink: AudioSink,
        eventHandler: Handler,
        eventListener: AudioRendererEventListener,
        out: ArrayList<Renderer>,
    ) {
        val adapters = codecAdapterFactory
        out += object : MediaCodecAudioRenderer(context, adapters, mediaCodecSelector, enableDecoderFallback, eventHandler, eventListener, audioSink) {
            override fun onInputFormatChanged(formatHolder: FormatHolder): DecoderReuseEvaluation? {
                formatHolder.format = formatHolder.format?.let { f -> flacBits(f)?.let { f.buildUpon().setCustomData(LosslessBits(it)).build() } ?: f }
                return super.onInputFormatChanged(formatHolder)
            }
        }
    }
}
