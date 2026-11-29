package com.nichokas.sdat.core

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.FfiException
import uniffi.tonearm_ffi.ImportListener
import uniffi.tonearm_ffi.ImportProgress
import uniffi.tonearm_ffi.ImportReport
import uniffi.tonearm_ffi.LikedSongsReport
import uniffi.tonearm_ffi.spotifyImport
import uniffi.tonearm_ffi.spotifyLikedSongsImport

/**
 * iOS SpotifyImporter: one Spotify import at a time, of a playlist or of the Liked Songs, which keeps running
 * while its sheet is closed. The pill above the bottom bar follows it and opens the sheet.
 */
object SpotifyImporter {
    enum class Kind { PLAYLIST, LIKED_SONGS }

    sealed interface Outcome {
        data class Playlist(val report: ImportReport) : Outcome
        data class LikedSongs(val report: LikedSongsReport) : Outcome
    }

    sealed interface State {
        data object Idle : State
        /** [progress] is null until the core reports its first step. */
        data class Running(val kind: Kind, val progress: ImportProgress?) : State
        data class Done(val outcome: Outcome) : State
        data class Failed(val kind: Kind, val message: String) : State
    }

    var state by mutableStateOf<State>(State.Idle)
        private set

    /** The sheet shown over the app, or null. */
    var sheet by mutableStateOf<Kind?>(null)

    private val scope = MainScope()

    /** Identifies the running import, so a cleared one reports nothing. */
    private var running: Any? = null
    private var cancelRunning: (() -> Unit)? = null

    fun startPlaylist(link: String) {
        val import = spotifyImport(link)
        start(Kind.PLAYLIST, import, import::cancel, import::close) { Outcome.Playlist(import.run(it)) }
    }

    fun startLikedSongs(library: ByteArray) {
        val import = spotifyLikedSongsImport(library)
        start(Kind.LIKED_SONGS, import, import::cancel, import::close) { Outcome.LikedSongs(import.run(it)) }
    }

    private fun start(kind: Kind, import: Any, cancel: () -> Unit, close: () -> Unit, run: suspend (ImportListener) -> Outcome) {
        if (state is State.Running) return close()
        running = import
        cancelRunning = cancel
        state = State.Running(kind, null)
        val listener = object : ImportListener {
            override fun onProgress(progress: ImportProgress) {
                scope.launch { if (running === import) state = State.Running(kind, progress) }
            }
        }
        scope.launch {
            val result = try {
                State.Done(run(listener))
            } catch (e: CancellationException) {
                throw e
            } catch (_: FfiException.Cancelled) {
                State.Idle
            } catch (e: FfiException.Other) {
                // The core words the import's own failures (a private playlist, the wrong file) for the user.
                State.Failed(kind, e.detail)
            } catch (e: Exception) {
                State.Failed(kind, friendlyMessage(e))
            }
            // An import the account's sign-out cleared reports nothing to the next account.
            val current = running === import
            if (current) {
                running = null
                cancelRunning = null
            }
            close()
            if (!current) return@launch
            state = result
            if (result is State.Idle) return@launch
            // A failed import may have written part of its result too.
            when (kind) {
                Kind.PLAYLIST -> OwnPlaylists.load(force = true)
                Kind.LIKED_SONGS -> Favs.forget()
            }
        }
    }

    /** Sign-out: stops the import and forgets its result, which belong to the account. */
    fun clear() {
        cancelRunning?.invoke()
        running = null
        cancelRunning = null
        state = State.Idle
        sheet = null
    }

    fun cancel() {
        cancelRunning?.invoke()
    }

    /** Forgets a finished import, so its sheet asks for a link or a file again. */
    fun reset() {
        if (state !is State.Running) state = State.Idle
    }
}
