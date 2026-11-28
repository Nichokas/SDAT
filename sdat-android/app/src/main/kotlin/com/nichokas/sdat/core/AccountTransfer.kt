package com.nichokas.sdat.core

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.DeviceLogin
import uniffi.tonearm_ffi.FfiException
import uniffi.tonearm_ffi.LibraryTransfer
import uniffi.tonearm_ffi.TransferDirection
import uniffi.tonearm_ffi.TransferListener
import uniffi.tonearm_ffi.TransferProgress
import uniffi.tonearm_ffi.TransferReport
import uniffi.tonearm_ffi.libraryTransfer
import uniffi.tonearm_ffi.startDeviceLogin

/**
 * iOS AccountTransfer: one library transfer with another TIDAL account at a time, from that account's device login to
 * the report, which keeps running while its sheet is closed.
 */
object AccountTransfer {
    sealed interface State {
        data object Idle : State
        /** [code] and [url] are null until TIDAL hands out the device code. */
        data class SigningIn(val direction: TransferDirection, val code: String?, val url: String?) : State
        /** [progress] is null until the core reports its first step. */
        data class Running(val direction: TransferDirection, val progress: TransferProgress?, val cancelling: Boolean = false) : State
        data class Done(val direction: TransferDirection, val report: TransferReport) : State
        data class Failed(val message: String) : State
    }

    /** What a cancel or a sign-out has to stop; touched on the main thread only. */
    private class Attempt {
        var login: DeviceLogin? = null
        var transfer: LibraryTransfer? = null
        var cancelled = false

        fun cancel() {
            cancelled = true
            login?.cancel()
            transfer?.cancel()
        }
    }

    var state by mutableStateOf<State>(State.Idle)
        private set
    private val scope = MainScope()
    private var current: Attempt? = null

    fun start(direction: TransferDirection) {
        if (current != null) return
        val attempt = Attempt()
        current = attempt
        state = State.SigningIn(direction, null, null)
        scope.launch {
            var wrote = false
            val result = try {
                val tokens = startDeviceLogin().use { login ->
                    attempt.login = login
                    try {
                        if (attempt.cancelled) return@use null
                        state = State.SigningIn(direction, login.userCode(), login.verificationUrl())
                        login.wait()
                    } finally {
                        attempt.login = null
                    }
                }
                if (tokens == null || attempt.cancelled) {
                    State.Idle
                } else {
                    // The other account's token lives only as long as this transfer: it is never stored.
                    libraryTransfer(tokens.refreshToken, direction).use { transfer ->
                        attempt.transfer = transfer
                        state = State.Running(direction, null)
                        val listener = object : TransferListener {
                            override fun onProgress(progress: TransferProgress) {
                                scope.launch {
                                    val running = state as? State.Running
                                    if (current === attempt && running != null) state = running.copy(progress = progress)
                                }
                            }
                        }
                        wrote = true
                        try {
                            State.Done(direction, transfer.run(listener))
                        } finally {
                            attempt.transfer = null
                        }
                    }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (_: FfiException.Cancelled) {
                State.Idle
            } catch (e: FfiException.Other) {
                // The core words the transfer's own failures, such as signing in with the same account, for the user.
                State.Failed(e.detail)
            } catch (e: Exception) {
                State.Failed(friendlyMessage(e))
            }
            // A transfer the account's sign-out cleared reports nothing to the next account.
            if (current !== attempt) return@launch
            current = null
            state = result
            // Even a cancelled or failed import may have added to this account.
            if (wrote && direction == TransferDirection.IMPORT) {
                Favs.forget()
                OwnPlaylists.load(force = true)
            }
        }
    }

    /** Sign-out: stops the transfer and forgets its result, which belong to the account. */
    fun clear() {
        current?.cancel()
        current = null
        state = State.Idle
    }

    fun cancel() {
        val attempt = current ?: return
        attempt.cancel()
        (state as? State.Running)?.let { state = it.copy(cancelling = true) }
    }

    /** Forgets a finished transfer, so the sheet offers both directions again. */
    fun reset() {
        if (current == null) state = State.Idle
    }
}
