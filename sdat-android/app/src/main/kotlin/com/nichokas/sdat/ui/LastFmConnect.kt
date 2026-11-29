package com.nichokas.sdat.ui

import android.content.Context
import androidx.compose.runtime.Composable
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.compose.LifecycleResumeEffect
import com.nichokas.sdat.core.Preferences
import com.nichokas.sdat.core.Secrets
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.lastfmBeginAuth
import uniffi.tonearm_ffi.lastfmFinishAuth

/** Last.fm's web auth, shared by Settings and the Stats tab. The token outlives the activity while the browser is open. */
@Stable
class LastFmConnect internal constructor(
    private val token: MutableState<String?>,
    private val browserOpened: MutableState<Boolean>,
    private val scope: CoroutineScope,
    private val context: Context,
) {
    private var starting by mutableStateOf(false)

    /** From the tap until the browser hands back and the session is checked. */
    val pending: Boolean get() = starting || token.value != null
    var error by mutableStateOf<String?>(null)
        private set

    /** Ignored while an attempt is pending: a second one would clear the first one's token when it fails. */
    fun start() {
        if (pending) return
        error = null
        starting = true
        scope.launch {
            try {
                val auth = lastfmBeginAuth()
                browserOpened.value = false
                token.value = auth.token
                if (!context.open(auth.url)) token.value = null
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = e.message ?: e.javaClass.simpleName
                token.value = null
            } finally {
                starting = false
            }
        }
    }

    internal fun paused() {
        if (token.value != null) browserOpened.value = true
    }

    /** After the browser: stores the session and name and turns Last.fm scrobbling on, or says why there is none. */
    internal fun resumed(prefs: Preferences, secrets: Secrets) {
        val pending = token.value
        if (pending == null || !browserOpened.value) return
        browserOpened.value = false
        scope.launch {
            try {
                val session = lastfmFinishAuth(pending)
                if (session == null) {
                    error = "Last.fm access wasn't approved."
                } else {
                    secrets.set(Secrets.LASTFM_SESSION, session.sessionKey)
                    secrets.set(Secrets.LASTFM_USER, session.name)
                    prefs.scrobbleLastFm = true
                    error = null
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = e.message ?: e.javaClass.simpleName
            } finally {
                token.value = null
            }
        }
    }
}

@Composable
fun rememberLastFmConnect(prefs: Preferences, secrets: Secrets): LastFmConnect {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val token = rememberSaveable { mutableStateOf<String?>(null) }
    val browserOpened = rememberSaveable { mutableStateOf(false) }
    val connect = remember(context, scope) { LastFmConnect(token, browserOpened, scope, context) }
    // Reads the state live: the browser can pause the app before a recomposition would restart a keyed effect.
    LifecycleResumeEffect(connect) {
        connect.resumed(prefs, secrets)
        onPauseOrDispose { connect.paused() }
    }
    return connect
}
