package com.nichokas.sdat.core

import androidx.media3.common.Player
import uniffi.tonearm_ffi.VolumeNormalization
import uniffi.tonearm_ffi.normalizedVolume

/** [player]'s volume: the controller volume and the current stream's normalization gain. */
internal class Loudness(private val player: Player, private val prefs: Preferences) {
    private var source: Source? = null
    private var inAlbum = false
    var controllerVolume = 1f
        private set
    var unmuteVolume = 1f
        private set

    /** [inAlbum] is decided when the stream loads, not on later queue edits, so a track's level never jumps while it
     * plays. */
    fun load(src: Source, inAlbum: Boolean) {
        source = src
        this.inAlbum = inAlbum
        normalize()
    }

    fun clearSource() {
        source = null
        inAlbum = false
        normalize()
    }

    fun setControllerVolume(volume: Float) {
        controllerVolume = volume
        if (volume > 0f) unmuteVolume = volume
        normalize()
    }

    fun setMode(mode: VolumeNormalization) {
        prefs.volumeNormalization = mode
        normalize()
    }

    fun normalize() {
        player.volume = controllerVolume * if (prefs.bitPerfect) 1f else gain()
    }

    private fun gain() = source?.let { normalizedVolume(it.trackGain, it.albumGain, prefs.volumeNormalization, inAlbum).toFloat() } ?: 1f
}
