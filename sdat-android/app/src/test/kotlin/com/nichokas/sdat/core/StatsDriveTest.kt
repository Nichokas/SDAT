package com.nichokas.sdat.core

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.tonearm_ffi.DriveLoginInterface
import uniffi.tonearm_ffi.FfiException

private class FakeLogin : DriveLoginInterface {
    val approval = CompletableDeferred<String>()
    var stopped = false

    override fun userCode() = "ABCD-EFGH"
    override fun verificationUrl() = "https://www.google.com/device"
    override suspend fun wait() = approval.await()
    override fun cancel() { stopped = true }
}

class StatsDriveTest {
    private var connection: String? = "old"
    private var forgotten = 0
    private var reloads = 0
    private val told = mutableListOf<String>()

    private suspend fun sync(answer: suspend (String) -> Boolean) =
        syncStats({ connection }, { connection = null; forgotten++ }, { reloads++ }, { told += it }, answer)

    @Test fun aRejectedConnectionIsForgottenAndTheUserToldOnce() = runBlocking {
        sync { throw FfiException.NotSignedIn() }
        assertNull(connection)
        assertEquals(1, forgotten)
        assertEquals(1, reloads)
        assertEquals(listOf("Google Drive was disconnected. Connect it again in Settings"), told)
        sync { error("synced while disconnected") }
        assertEquals(1, told.size)
    }

    @Test fun aRejectedConnectionLeavesTheOneMadeMeanwhile() = runBlocking {
        sync {
            connection = "new"
            throw FfiException.NotSignedIn()
        }
        assertEquals("new", connection)
        assertEquals(0, forgotten)
        assertEquals(emptyList<String>(), told)
    }

    @Test fun otherSyncFailuresAreQuietAndKeepTheConnection() = runBlocking {
        sync { throw FfiException.Network("offline") }
        assertEquals("old", connection)
        assertEquals(0, reloads)
        assertEquals(emptyList<String>(), told)
    }

    private val logins = mutableListOf<FakeLogin>()
    private val saved = mutableListOf<String>()
    private var syncs = 0
    private fun CoroutineScope.connect() = DriveConnect(this) { FakeLogin().also { logins += it } }
    private fun DriveConnect.start() = start({ saved += it }, { syncs++ })

    private suspend fun DriveConnect.untilCode() { while (login == null) yield() }
    private suspend fun DriveConnect.untilDone() { while (pending) yield() }

    @Test fun anApprovedCodeIsSavedClosesTheDialogAndSyncs() = runBlocking {
        val connect = connect()
        connect.start()
        connect.untilCode()
        assertEquals("ABCD-EFGH", connect.login?.userCode())
        logins.single().approval.complete("connection")
        connect.untilDone()
        assertEquals(1, syncs)
        assertEquals(listOf("connection"), saved)
        assertNull(connect.login)
        assertFalse(connect.pending)
        assertNull(connect.error)
    }

    @Test fun cancelStopsThePollSavesNothingAndAllowsAnotherAttempt() = runBlocking {
        val connect = connect()
        connect.start()
        connect.untilCode()
        logins.single().approval.complete("late")
        connect.cancel()
        connect.untilDone()
        assertTrue(logins.single().stopped)
        assertNull(connect.login)
        assertNull(connect.error)
        assertEquals(emptyList<String>(), saved)

        connect.start()
        connect.untilCode()
        logins.last().approval.complete("second")
        connect.untilDone()
        assertEquals(listOf("second"), saved)
    }

    @Test fun aConnectionThatCannotBeSavedSaysSoAndDoesNotSync() = runBlocking {
        val connect = connect()
        connect.start({ error("no keystore") }, { syncs++ })
        connect.untilCode()
        logins.single().approval.complete("connection")
        connect.untilDone()
        assertEquals("Couldn't save the Google Drive connection", connect.error)
        assertNull(connect.login)
        yield()
        assertEquals(0, syncs)
    }

    @Test fun anExpiredCodeClosesTheDialogWithAnError() = runBlocking {
        val connect = connect()
        connect.start()
        connect.untilCode()
        logins.single().approval.completeExceptionally(FfiException.Other("linking session expired"))
        connect.untilDone()
        assertNull(connect.login)
        assertNotNull(connect.error)
        assertEquals(emptyList<String>(), saved)
    }
}
