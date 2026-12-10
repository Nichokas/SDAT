package com.nichokas.sdat.core

import android.content.Context
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.media.AudioMixerAttributes
import android.media.AudioRouting
import android.media.AudioTrack
import android.media.MediaCrypto
import android.media.MediaFormat
import android.os.Build
import android.os.Handler
import android.os.Looper
import androidx.annotation.OptIn
import androidx.annotation.RequiresApi
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.DecoderReuseEvaluation
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.FormatHolder
import androidx.media3.exoplayer.Renderer
import androidx.media3.exoplayer.audio.AudioOutput
import androidx.media3.exoplayer.audio.AudioOutputProvider.FormatConfig
import androidx.media3.exoplayer.audio.AudioOutputProvider.InitializationException
import androidx.media3.exoplayer.audio.AudioOutputProvider.OutputConfig
import androidx.media3.exoplayer.audio.AudioRendererEventListener
import androidx.media3.exoplayer.audio.AudioSink
import androidx.media3.exoplayer.audio.AudioTrackAudioOutputProvider
import androidx.media3.exoplayer.audio.DefaultAudioSink
import androidx.media3.exoplayer.audio.ForwardingAudioOutput
import androidx.media3.exoplayer.audio.ForwardingAudioOutputProvider
import androidx.media3.exoplayer.audio.ForwardingAudioSink
import androidx.media3.exoplayer.audio.MediaCodecAudioRenderer
import androidx.media3.exoplayer.mediacodec.MediaCodecAdapter
import androidx.media3.exoplayer.mediacodec.MediaCodecInfo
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
internal class BitPerfectOutput(
    context: Context,
    wanted: Boolean,
    private val tracks: AudioTrackAudioOutputProvider = AudioTrackAudioOutputProvider.Builder(context).build(),
) : ForwardingAudioOutputProvider(tracks) {
    private val audio = context.getSystemService(AudioManager::class.java)
    private val main = Handler(Looper.getMainLooper())

    /** Read on the playback thread; set through [setWanted]. */
    @Volatile var wanted = wanted
        private set
    @Volatile private var dac: Dac? = null
    @Volatile private var outputTrack: AudioTrack? = null
    val pcm = UnrampedPcm()
    private var dacName by mutableStateOf<String?>(null)
    private var active by mutableStateOf<MixerFormat?>(null)

    /** On the main thread, when a DAC with a bit-perfect mixer is plugged in. */
    var onDacArrived: (() -> Unit)? = null
    var onRouteChanged: (() -> Unit)? = null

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

    private fun publishActive(format: MixerFormat?) {
        if (active == format) return
        active = format
        onRouteChanged?.invoke()
    }

    /** Main thread. The current track has to be set up again for decoders and the AudioTrack to follow. */
    fun setWanted(on: Boolean) {
        wanted = on
        if (!on) {
            outputTrack = null
            prefer(null)
            publishActive(null)
        }
    }

    override fun getOutputConfig(formatConfig: FormatConfig): OutputConfig =
        super.getOutputConfig(formatConfig).also { planned = planFor(formatConfig, it.channelMask) }

    override fun getAudioOutput(config: OutputConfig): AudioOutput {
        outputTrack = null
        main.post { publishActive(null) }
        val plan = planned?.takeIf { it.fits(config) && prefer(it) }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE && plan != null) {
            val output = try {
                tracks.getAudioOutput(plan.trackConfig(config))
            } catch (_: InitializationException) {
                null
            }
            if (output != null) {
                val track = output.audioTrack
                if (wanted && plan.device.id == dac?.device?.id && track.setPreferredDevice(plan.device)) {
                    outputTrack = track
                    return PlannedOutput(output, plan, track)
                }
                output.release()
            }
        }
        prefer(null)
        return object : ForwardingAudioOutput(tracks.getAudioOutput(config)) {
            override fun canReuseAudioOutput(currentConfig: OutputConfig, newFormat: FormatConfig, newConfig: OutputConfig) =
                super.canReuseAudioOutput(currentConfig, newFormat, newConfig) && planFor(newFormat, newConfig.channelMask) == null
        }
    }

    private fun planFor(formatConfig: FormatConfig, channelMask: Int): Plan? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) return null
        val format = formatConfig.format
        val dac = dac ?: return null
        if (!wanted || format.pcmEncoding != C.ENCODING_PCM_FLOAT || Integer.bitCount(channelMask) != format.channelCount) return null
        val bits = (format.customData as? LosslessBits)?.bits ?: return null
        val target = bitPerfectFormat(dac.mixers.keys, bits, format.sampleRate, channelMask) ?: return null
        val mixer = dac.mixers.getValue(target)
        return Plan(dac.device, mixer, target, formatConfig.audioAttributes.platformAudioAttributes)
    }

    /** Makes [plan]'s mixer the preferred one, or none; false when the system refuses it. */
    @Synchronized
    private fun prefer(plan: Plan?): Boolean {
        if (plan != null && (!wanted || plan.device.id != dac?.device?.id)) return false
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
        publishActive(null)
        if (found != null && wanted) onDacArrived?.invoke()
    }

    @RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
    private fun bitPerfectDac(device: AudioDeviceInfo): Dac? {
        val mixers = buildMap {
            for (m in audio.getSupportedMixerAttributes(device)) {
                if (m.mixerBehavior != AudioMixerAttributes.MIXER_BEHAVIOR_BIT_PERFECT) continue
                val container = PcmContainer.of(m.format.encoding) ?: continue
                putIfAbsent(MixerFormat(container, m.format.sampleRate, m.format.channelMask), m)
            }
        }
        return if (mixers.isEmpty()) null else Dac(device, mixers)
    }

    private class Dac(val device: AudioDeviceInfo, val mixers: Map<MixerFormat, AudioMixerAttributes>)

    private data class Plan(
        val device: AudioDeviceInfo,
        val mixer: AudioMixerAttributes,
        val format: MixerFormat,
        val attributes: android.media.AudioAttributes,
    ) {
        fun fits(config: OutputConfig) = config.encoding == C.ENCODING_PCM_FLOAT && !config.isOffload && !config.isTunneling &&
            config.sampleRate == format.sampleRate && config.channelMask == format.channelMask

        /** The AudioTrack in the mixer's own format, buffering as long as the float one would. */
        fun trackConfig(config: OutputConfig): OutputConfig {
            val frames = config.bufferSize / (Float.SIZE_BYTES * format.channels)
            return config.buildUpon()
                .setEncoding(format.container.encoding)
                .setBufferSize(frames * format.container.bytes * format.channels)
                .build()
        }
    }

    @RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
    private inner class PlannedOutput(output: AudioOutput, private val plan: Plan, private val track: AudioTrack) :
        ForwardingAudioOutput(output) {
        private var scratch: ByteBuffer = ByteBuffer.allocateDirect(0)
        private var converted: ByteBuffer? = null
        private var silence: ByteBuffer = ByteBuffer.allocateDirect(0)
        private var requestedVolume = 1f
        private val routeChanged = AudioRouting.OnRoutingChangedListener { updateRoute() }

        init {
            track.addOnRoutingChangedListener(routeChanged, main)
        }

        override fun play() {
            super.play()
            main.post { updateRoute() }
        }

        private fun updateRoute() {
            if (outputTrack !== track) return
            val direct = wanted && track.routedDevice?.id == plan.device.id &&
                audio.getPreferredMixerAttributes(plan.attributes, plan.device) == plan.mixer
            publishActive(plan.format.takeIf { direct })
        }

        override fun setVolume(volume: Float) {
            requestedVolume = volume
            // The USB mixer bypasses this gain, but Android can send the same track to the speaker.
            super.setVolume(volume)
        }

        override fun flush() {
            converted = null
            super.flush()
        }

        override fun release() {
            track.removeOnRoutingChangedListener(routeChanged)
            if (outputTrack === track) {
                outputTrack = null
                prefer(null)
                main.post { if (outputTrack == null) publishActive(null) }
            }
            super.release()
        }

        override fun write(buffer: ByteBuffer, encodedAccessUnitCount: Int, presentationTimeUs: Long): Boolean {
            val container = plan.format.container
            if (converted !== buffer) {
                val input = pcm.samples(buffer)
                val size = input.remaining() / Float.SIZE_BYTES * container.bytes
                if (scratch.capacity() < size) scratch = ByteBuffer.allocateDirect(size)
                scratch.clear()
                floatToPcm(input, scratch, container)
                scratch.flip()
                converted = buffer
            }
            val before = scratch.position() / container.bytes
            val handled = if (requestedVolume == 0f) {
                // The bit-perfect mixer ignores AudioTrack volume. Mute still advances playback.
                val size = scratch.remaining()
                if (silence.capacity() < size) silence = ByteBuffer.allocateDirect(size)
                silence.clear().limit(size)
                val done = super.write(silence, encodedAccessUnitCount, presentationTimeUs)
                scratch.position(scratch.position() + silence.position())
                done
            } else {
                super.write(scratch, encodedAccessUnitCount, presentationTimeUs)
            }
            val samplesWritten = scratch.position() / container.bytes - before
            buffer.position(buffer.position() + samplesWritten * Float.SIZE_BYTES)
            if (handled) converted = null
            return handled
        }

        // A next track that needs another mixer, or none, gets an AudioTrack of its own.
        override fun canReuseAudioOutput(currentConfig: OutputConfig, newFormat: FormatConfig, newConfig: OutputConfig) =
            super.canReuseAudioOutput(currentConfig, newFormat, newConfig) && planFor(newFormat, newConfig.channelMask) == plan
    }
}

/** ExoPlayer's renderers with [output] behind the audio sink, and each FLAC stream's depth passed on to it. */
@OptIn(UnstableApi::class)
internal class BitPerfectRenderers(context: Context, private val output: BitPerfectOutput) : DefaultRenderersFactory(context) {
    public override fun buildAudioSink(context: Context, enableFloatOutput: Boolean, enableAudioOutputPlaybackParams: Boolean): AudioSink {
        val sink = DefaultAudioSink.Builder(context)
            .setEnableFloatOutput(true)
            .setEnableAudioOutputPlaybackParameters(enableAudioOutputPlaybackParams)
            .setAudioOutputProvider(output)
            .build()
        return object : ForwardingAudioSink(sink) {
            override fun handleBuffer(buffer: ByteBuffer, presentationTimeUs: Long, encodedAccessUnitCount: Int): Boolean {
                if (!output.wanted) return super.handleBuffer(buffer, presentationTimeUs, encodedAccessUnitCount)
                return output.pcm.withInput(buffer) { super.handleBuffer(buffer, presentationTimeUs, encodedAccessUnitCount) }
            }
        }
    }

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
            override fun getMediaCodecConfiguration(
                codecInfo: MediaCodecInfo,
                format: Format,
                crypto: MediaCrypto?,
                codecOperatingRate: Float,
            ): MediaCodecAdapter.Configuration {
                val config = super.getMediaCodecConfiguration(codecInfo, format, crypto, codecOperatingRate)
                // Media3 probes float support for both decoders and raw high-resolution PCM.
                if (!output.wanted || format.customData !is LosslessBits) {
                    config.mediaFormat.removeKey(MediaFormat.KEY_PCM_ENCODING)
                }
                return config
            }

            override fun onInputFormatChanged(formatHolder: FormatHolder): DecoderReuseEvaluation? {
                formatHolder.format = formatHolder.format?.let { f -> flacBits(f)?.let { f.buildUpon().setCustomData(LosslessBits(it)).build() } ?: f }
                return super.onInputFormatChanged(formatHolder)
            }
        }
    }
}
