package com.nichokas.sdat.core

import android.content.Context
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.core.content.edit
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.Quality
import uniffi.tonearm_ffi.StreamRequest
import uniffi.tonearm_ffi.VolumeNormalization
import uniffi.tonearm_ffi.audioCacheLimitDefault
import uniffi.tonearm_ffi.diagClear
import uniffi.tonearm_ffi.handoffNewInstallationKey
import uniffi.tonearm_ffi.lastfmStatsForget
import uniffi.tonearm_ffi.statsDriveForget
import uniffi.tonearm_ffi.statsHistoryForget

/** Picker order, keys and copy as on iOS. */
val qualities = listOf(Quality.HI_FI, Quality.CD, Quality.AAC)

val Quality.key: String
    get() = when (this) {
        Quality.HI_FI -> "hifi"
        Quality.CD -> "cd"
        Quality.AAC -> "aac"
    }

fun qualityOf(key: String?): Quality? = qualities.firstOrNull { it.key == key }

val Quality.label: String
    get() = when (this) {
        Quality.HI_FI -> "Hi-Res"
        Quality.CD -> "CD"
        Quality.AAC -> "AAC"
    }

val Quality.detail: String
    get() = when (this) {
        Quality.HI_FI -> "Up to 24-bit/192 kHz FLAC"
        Quality.CD -> "16-bit/44.1 kHz FLAC"
        Quality.AAC -> "Up to 320 kbps AAC"
    }

/** A plain E-AC-3 decoder would play only the mix's 5.1 bed, without its objects. */
val hasAtmosDecoder: Boolean by lazy {
    MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.any { codec ->
        !codec.isEncoder && codec.supportedTypes.any { it.equals(MediaFormat.MIMETYPE_AUDIO_EAC3_JOC, true) }
    }
}

/** Keys and copy as on iOS. */
val VolumeNormalization.key: String
    get() = when (this) {
        VolumeNormalization.OFF -> "off"
        VolumeNormalization.AUTO -> "auto"
        VolumeNormalization.ALBUM -> "album"
        VolumeNormalization.TRACK -> "track"
    }

val VolumeNormalization.label: String
    get() = when (this) {
        VolumeNormalization.OFF -> "Off"
        VolumeNormalization.AUTO -> "Automatic"
        VolumeNormalization.ALBUM -> "Album"
        VolumeNormalization.TRACK -> "Track"
    }

/** The app's accent: the wallpaper's Material You colour, or a fixed one. */
enum class Accent(val key: String, val label: String) {
    System("system", "Wallpaper"),
    Blue("blue", "Blue"),
    Green("green", "Green"),
    Rose("rose", "Rose"),
}

/** User preferences. Secrets never go here; see [Secrets]. */
class Preferences(
    context: Context,
    private val cacheLimitDefault: () -> ULong = ::audioCacheLimitDefault,
    private val atmosDecoder: () -> Boolean = { hasAtmosDecoder },
) {
    private val d = context.getSharedPreferences("preferences", Context.MODE_PRIVATE)

    private val quality = mutableStateOf(Quality.HI_FI)
    private val atmos = mutableStateOf(false)
    private val bitPerfectOn = mutableStateOf(false)
    private val cellular = mutableStateOf(false)
    private val preload = mutableStateOf(true)
    private val autoplayOn = mutableStateOf(true)
    private val normalization = mutableStateOf(VolumeNormalization.AUTO)
    private val cacheLimit = mutableLongStateOf(0)
    private val lastFm = mutableStateOf(false)
    private val listenBrainz = mutableStateOf(false)
    private val statsLastFm = mutableStateOf(false)
    private val liveDelay = mutableIntStateOf(0)
    private val crash = mutableStateOf(CrashReports.Unset)
    private val accentState = mutableStateOf(Accent.System)
    private val sorts = mutableStateMapOf<String, String>()

    var streamingQuality: Quality
        get() = quality.value
        set(q) { quality.value = q; d.edit { putString("streamingQuality", q.key) } }
    var dolbyAtmos: Boolean
        get() = atmos.value
        set(on) { atmos.value = on; d.edit { putBoolean("dolbyAtmos", on) } }
    /** Set through [Playback.setBitPerfect]. Keeps [dolbyAtmos] and [volumeNormalization] as chosen; playback leaves
     * both off while it is on. */
    var bitPerfect: Boolean
        get() = Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE && bitPerfectOn.value
        set(on) { bitPerfectOn.value = on; d.edit { putBoolean("bitPerfect", on) } }
    /** What every stream and cache lookup asks for; set through [Playback.setStreamingQuality], [Playback.setDolbyAtmos]
     * and [Playback.setBitPerfect]. */
    val streamRequest get() = StreamRequest(streamingQuality, dolbyAtmos && atmosSupported && !bitPerfect)
    /** Read only when needed: listing the codecs is too slow for app start. */
    val atmosSupported get() = atmosDecoder()
    var downloadOverCellular: Boolean
        get() = cellular.value
        set(on) { cellular.value = on; d.edit { putBoolean("downloadOverCellular", on) } }
    var preloadNext: Boolean
        get() = preload.value
        set(on) { preload.value = on; d.edit { putBoolean("preloadNext", on) } }
    /** Set through [Playback.setAutoplay]. */
    var autoplay: Boolean
        get() = autoplayOn.value
        set(on) { autoplayOn.value = on; d.edit { putBoolean("autoplay", on) } }
    /** Set through [Playback.setVolumeNormalization]. */
    var volumeNormalization: VolumeNormalization
        get() = normalization.value
        set(n) { normalization.value = n; d.edit { putString("volumeNormalization", n.key) } }
    /** Bytes of tracks the audio cache keeps; 0 turns it off. Set through [AudioCache.setLimit]. */
    var audioCacheLimit: Long
        get() = cacheLimit.longValue
        set(bytes) { cacheLimit.longValue = bytes; d.edit { putLong("audioCacheLimit", bytes) } }
    var scrobbleLastFm: Boolean
        get() = lastFm.value
        set(on) { lastFm.value = on; d.edit { putBoolean("scrobbleLastFm", on) } }
    var scrobbleListenBrainz: Boolean
        get() = listenBrainz.value
        set(on) { listenBrainz.value = on; d.edit { putBoolean("scrobbleListenBrainz", on) } }
    var statsFromLastFm: Boolean
        get() = statsLastFm.value
        set(on) { statsLastFm.value = on; d.edit { putBoolean("statsFromLastFm", on) } }

    /** Listen Together guest's manual output delay, in ms (iOS key). */
    var liveExtraLatencyMs: Int
        get() = liveDelay.intValue
        set(ms) { liveDelay.intValue = ms; d.edit { putInt("liveExtraLatencyMsV2", ms) } }

    var accent: Accent
        get() = accentState.value
        set(a) { accentState.value = a; d.edit { putString("accent", a.key) } }

    var crashReports: CrashReports
        get() = crash.value
        set(c) { crash.value = c; d.edit { if (c.key == null) remove("crash_reports") else putString("crash_reports", c.key) } }

    fun <K : Enum<K>> sort(list: CollectionSorting<K>): Sort<K> = list.restore(sorts[list.key])

    fun <K : Enum<K>> setSort(list: CollectionSorting<K>, sort: Sort<K>) {
        val saved = list.save(sort)
        sorts[list.key] = saved
        d.edit { putString(list.key, saved) }
    }

    /** This install as a player of the TIDAL account (Handoff), made once. */
    val handoffInstallationKey: String
        get() = d.getString("handoffInstallationKey", null)
            ?: handoffNewInstallationKey().also { d.edit { putString("handoffInstallationKey", it) } }

    init { load() }

    private fun load() {
        quality.value = qualityOf(d.getString("streamingQuality", null)) ?: Quality.HI_FI
        atmos.value = d.getBoolean("dolbyAtmos", false)
        bitPerfectOn.value = d.getBoolean("bitPerfect", false)
        cellular.value = d.getBoolean("downloadOverCellular", false)
        preload.value = d.getBoolean("preloadNext", true)
        autoplayOn.value = d.getBoolean("autoplay", true)
        normalization.value = d.getString("volumeNormalization", null).let { key -> VolumeNormalization.entries.firstOrNull { it.key == key } }
            ?: VolumeNormalization.AUTO
        cacheLimit.longValue = d.getLong("audioCacheLimit", cacheLimitDefault().toLong())
        lastFm.value = d.getBoolean("scrobbleLastFm", false)
        listenBrainz.value = d.getBoolean("scrobbleListenBrainz", false)
        statsLastFm.value = d.getBoolean("statsFromLastFm", false)
        liveDelay.intValue = d.getInt("liveExtraLatencyMsV2", 0)
        crash.value = CrashReports.of(d.getString("crash_reports", null))
        accentState.value = d.getString("accent", null).let { key -> Accent.entries.firstOrNull { it.key == key } } ?: Accent.System
        sorts.clear()
        listOf(songSorting, albumSorting, artistSorting, playlistSorting).forEach { list -> d.getString(list.key, null)?.let { sorts[list.key] = it } }
    }

    fun clear() { d.edit(commit = true) { clear() }; load() }
}

/** Last.fm, ListenBrainz and Google Drive credentials, encrypted like the TIDAL refresh token (the iOS Keychain entries). */
class Secrets(context: Context) {
    private val d = context.getSharedPreferences("secrets", Context.MODE_PRIVATE)

    fun get(key: String): String? = d.getString(key, null)?.let(Vault::decrypt)

    /** Without the Keystore decrypt of [get]. */
    fun has(key: String) = d.contains(key)

    private val lastFmName by lazy { mutableStateOf(get(LASTFM_USER)) }

    /** Observable, so Settings and Stats follow a connect, a disconnect and the scrobbler forgetting a rejected session. */
    val lastFmUser: String? get() = lastFmName.value

    private val drive by lazy { mutableStateOf(get(DRIVE_CONNECTION)) }

    /** What the stats sync signs in to Google Drive with; null when disconnected. Observable, like [lastFmUser]. */
    val driveConnection: String? get() = drive.value

    fun set(key: String, value: String?) {
        d.edit { if (value == null) remove(key) else putString(key, Vault.encrypt(value)) }
        if (key == LASTFM_USER) lastFmName.value = value
        if (key == DRIVE_CONNECTION) drive.value = value
    }

    fun disconnectLastFm() {
        d.edit {
            remove(LASTFM_SESSION)
            remove(LASTFM_USER)
        }
        lastFmName.value = null
        Stats.reset()
        lastfmStatsForget()
    }

    fun disconnectDrive() {
        set(DRIVE_CONNECTION, null)
        statsDriveForget()
    }

    fun clear() {
        d.edit(commit = true) { clear() }
        lastFmName.value = null
        drive.value = null
    }

    companion object {
        const val LASTFM_SESSION = "lastfm.session"
        const val LASTFM_USER = "lastfm.user"
        const val LISTENBRAINZ_TOKEN = "listenbrainz.token"
        const val DRIVE_CONNECTION = "drive.connection"
    }
}

// Outlives Settings, which leaves the composition as soon as the sign-out lands.
private val eraseScope = MainScope()

/**
 * Erase all app data: TIDAL session, Last.fm, ListenBrainz and Google Drive credentials, their Keystore key, settings, caches and stored files.
 * Signs out first, so nothing in the core still uses the files when they go.
 */
fun eraseAll(context: Context, session: Session, prefs: Preferences, secrets: Secrets, crashReporting: CrashReporting) {
    session.signOut()
    secrets.clear()
    prefs.clear()
    AudioCache.setLimit(prefs.audioCacheLimit)
    crashReporting.reset()
    diagClear()
    statsHistoryForget()
    Vault.forget()
    Region.select(null)
    eraseScope.launch(Dispatchers.IO) {
        // diagClear emptied the diagnostics files; the core keeps diag.log open, so its directory stays.
        val diag = File(context.filesDir, "diag")
        listOf(context.cacheDir, context.filesDir).forEach { dir -> dir.listFiles()?.filter { it != diag }?.forEach { it.deleteRecursively() } }
    }
}
