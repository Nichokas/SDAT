package com.nichokas.sdat.ui

import android.content.Context
import androidx.compose.runtime.Composable
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.compose.LifecycleResumeEffect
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
    /** From the tap until the browser hands back and the session is checked. */
    val pending: Boolean get() = token.value != null
    var error by mutableStateOf<String?>(null)
        private set

    fun start() {
        error = null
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
            }
        }
    }

    internal fun paused() {
        if (token.value != null) browserOpened.value = true
    }

    /** After the browser: stores the session and name, or says why there is none. */
    internal fun resumed(secrets: Secrets, onConnected: (String) -> Unit) {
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
                    error = null
                    onConnected(session.name)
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

/** [onConnected] gets the Last.fm name once the session is stored. */
@Composable
fun rememberLastFmConnect(secrets: Secrets, onConnected: (String) -> Unit): LastFmConnect {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val token = rememberSaveable { mutableStateOf<String?>(null) }
    val browserOpened = rememberSaveable { mutableStateOf(false) }
    val connect = remember(context, scope) { LastFmConnect(token, browserOpened, scope, context) }
    val connected by rememberUpdatedState(onConnected)
    // Reads the state live: the browser can pause the app before a recomposition would restart a keyed effect.
    LifecycleResumeEffect(connect) {
        connect.resumed(secrets) { connected(it) }
        onPauseOrDispose { connect.paused() }
    }
    return connect
}
