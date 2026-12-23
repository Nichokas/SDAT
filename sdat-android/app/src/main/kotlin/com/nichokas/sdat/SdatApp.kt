package com.nichokas.sdat

import android.app.Application
import android.os.Build
import coil3.ImageLoader
import coil3.PlatformContext
import coil3.SingletonImageLoader
import coil3.disk.DiskCache
import coil3.network.okhttp.OkHttpNetworkFetcherFactory
import com.nichokas.sdat.core.AudioCache
import com.nichokas.sdat.core.Connectivity
import com.nichokas.sdat.core.CrashReporting
import com.nichokas.sdat.core.DiagLog
import com.nichokas.sdat.core.Downloads
import com.nichokas.sdat.core.Handoff
import com.nichokas.sdat.core.Live
import com.nichokas.sdat.core.Playback
import com.nichokas.sdat.core.Preferences
import com.nichokas.sdat.core.Recents
import com.nichokas.sdat.core.SdatHttp
import com.nichokas.sdat.core.Secrets
import com.nichokas.sdat.core.SentryReporter
import com.nichokas.sdat.core.Session
import com.nichokas.sdat.core.Settings
import java.io.File
import okio.Path.Companion.toOkioPath
import uniffi.tonearm_ffi.diagInit
import uniffi.tonearm_ffi.initialize
import uniffi.tonearm_ffi.lastfmStatsOpen

class SdatApp : Application(), SingletonImageLoader.Factory {
    lateinit var session: Session
        private set
    lateinit var playback: Playback
        private set
    lateinit var prefs: Preferences
        private set
    lateinit var secrets: Secrets
        private set
    lateinit var crashReporting: CrashReporting
        private set

    override fun onCreate() {
        super.onCreate()
        diagInit(File(filesDir, "diag").path, DiagLog)
        session = Session(this)
        prefs = Preferences(this)
        crashReporting = CrashReporting(BuildConfig.SENTRY_DSN, prefs.crashReports, { prefs.crashReports = it }, SentryReporter(this))
        Downloads.init(this, prefs) { DownloadService.start(this) }
        AudioCache.open(this, prefs)
        lastfmStatsOpen(File(cacheDir, "lastfm-stats.json").path)
        secrets = Secrets(this)
        Recents.open(File(filesDir, "recents"))
        Connectivity.attach(this)
        val settings = Settings(filesDir.path, prefs)
        initialize(session, settings)
        playback = Playback(this, prefs, secrets)
        Live.attach(this, playback, prefs, ::deviceName)
        Handoff.attach(playback, prefs, session, ::deviceName)
    }

    override fun newImageLoader(context: PlatformContext): ImageLoader =
        ImageLoader.Builder(context)
            .components { add(OkHttpNetworkFetcherFactory(callFactory = { SdatHttp.client })) }
            .diskCache {
                DiskCache.Builder()
                    .directory(File(cacheDir, "image_cache").toOkioPath())
                    .maxSizeBytes(128L * 1024 * 1024)
                    .build()
            }
            .build()

    private fun deviceName() =
        android.provider.Settings.Global.getString(contentResolver, android.provider.Settings.Global.DEVICE_NAME) ?: Build.MODEL
}
