package com.nichokas.sdat.core

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.os.Handler
import android.os.Looper
import android.util.Log
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import uniffi.tonearm_ffi.ServiceHealth
import uniffi.tonearm_ffi.ServiceHealthListener
import uniffi.tonearm_ffi.resetServiceHealth
import uniffi.tonearm_ffi.serviceHealth
import uniffi.tonearm_ffi.setServiceHealthListener

/** The OS default network, watched from app start: the offline indicators and Listen Together's lock read it. */
object Connectivity {
    var online by mutableStateOf(true)
        private set
    var health by mutableStateOf(ServiceHealth(tidalOffline = false, lastfmOffline = false, listenbrainzOffline = false))
        private set
    private var current: Network? = null

    fun attach(context: Context) {
        val main = Handler(Looper.getMainLooper())
        setServiceHealthListener(object : ServiceHealthListener {
            override fun onChange() {
                main.post { this@Connectivity.health = serviceHealth() }
            }
        })
        health = serviceHealth()
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return
        online = cm.activeNetwork != null
        val cb = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                current = network
                online = true
                // Failures seen on the previous network say nothing about this one; the next failed call sets them again.
                resetServiceHealth()
                health = serviceHealth()
                Live.resumeDeferredWork()
            }

            override fun onLost(network: Network) {
                if (network != current) return
                current = null
                online = false
            }
        }
        try {
            cm.registerDefaultNetworkCallback(cb, main)
        } catch (e: Exception) {
            Log.w("connectivity", "network callback failed: $e")
        }
    }
}

enum class OfflineService(val label: String) {
    Tidal("TIDAL"),
    ListenTogether("Listen Together"),
    LastFm("Last.fm"),
    ListenBrainz("ListenBrainz"),
}

/** The services to show as unreachable; scrobblers only when they are on and connected. */
internal fun offlineServices(osOnline: Boolean, health: ServiceHealth, peerOffline: Boolean, lastFm: Boolean, listenBrainz: Boolean) = buildList {
    if (!osOnline || health.tidalOffline) add(OfflineService.Tidal)
    if (peerOffline) add(OfflineService.ListenTogether)
    if (lastFm && (!osOnline || health.lastfmOffline)) add(OfflineService.LastFm)
    if (listenBrainz && (!osOnline || health.listenbrainzOffline)) add(OfflineService.ListenBrainz)
}
