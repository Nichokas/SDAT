package com.nichokas.sdat.core

import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.DriveLoginInterface
import uniffi.tonearm_ffi.FfiException
import uniffi.tonearm_ffi.statsDriveConnect
import uniffi.tonearm_ffi.statsDriveGeneration
import uniffi.tonearm_ffi.statsDriveSync

/** The Google Drive sign-in for Settings. */
@Stable
class DriveConnect(private val scope: CoroutineScope, private val begin: suspend () -> DriveLoginInterface) {
    private var attempt by mutableStateOf<Job?>(null)
    val pending: Boolean get() = attempt != null

    /** The code to show, while Google waits for it. */
    var login by mutableStateOf<DriveLoginInterface?>(null)
        private set
    var error by mutableStateOf<String?>(null)
        private set

    /** Hands the connection to [save], then runs [sync]. Ignored while an attempt is pending. */
    fun start(save: (String) -> Unit, sync: suspend () -> Unit) {
        if (pending) return
        error = null
        attempt = scope.launch {
            try {
                val connection = begin().also { login = it }.wait()
                // Cancellation can race with the native poll's last check.
                ensureActive()
                try {
                    save(connection)
                } catch (_: Exception) {
                    error = "Couldn't save the Google Drive connection"
                    return@launch
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                recordShownError(e)
                error = if (e is FfiException.Network) "Can't reach Google. Check your connection." else "Couldn't connect Google Drive. Please try again."
                return@launch
            } finally {
                // The native poll outlives the coroutine unless told to stop.
                login?.cancel()
                login = null
                attempt = null
            }
            sync()
        }
    }

    fun cancel() {
        attempt?.cancel()
    }
}

/** Not in the composition's scope: the activity can be recreated while the user is in the browser. */
val GoogleDrive: DriveConnect by lazy { DriveConnect(MainScope(), ::statsDriveConnect) }

/** Shares the plays on this device through Google Drive, when it is connected, and shows the ones it brings. */
suspend fun syncStats(secrets: Secrets) {
    val generation = statsDriveGeneration()
    syncStats({ secrets.driveConnection }, secrets::disconnectDrive, { Stats.reloadDevice() }, Chrome::flash) { statsDriveSync(generation, it) }
}

internal suspend fun syncStats(
    connection: () -> String?,
    disconnect: () -> Unit,
    reload: () -> Unit,
    tell: (String) -> Unit,
    sync: suspend (String) -> Boolean,
) {
    val used = connection() ?: return
    try {
        if (sync(used)) reload()
    } catch (e: CancellationException) {
        throw e
    } catch (_: FfiException.NotSignedIn) {
        // The user may have disconnected, or connected again, meanwhile.
        if (connection() != used) return
        disconnect()
        reload()
        tell("Google Drive was disconnected. Connect it again in Settings")
    } catch (_: Exception) {
    }
}
