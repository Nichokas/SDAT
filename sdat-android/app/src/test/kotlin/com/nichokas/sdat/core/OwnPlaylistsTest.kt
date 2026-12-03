package com.nichokas.sdat.core

import java.io.File
import java.io.IOException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.tonearm_ffi.OwnPlaylist
import uniffi.tonearm_ffi.Playlist

class OwnPlaylistsTest {
    @get:Rule val dir = TemporaryFolder()

    private fun playlist(id: String, title: String = "Old $id", description: String = "About $id") =
        Playlist(id, title, description, false, "Sam", null, null, 3u, 600u, null)

    private fun own(id: String, owned: Boolean = true) = OwnPlaylist(id, "Old $id", 3, owned)

    @After fun signOut() {
        OwnPlaylists.clear()
        Recents.clear()
    }

    @Test fun onlyAnOwnedPlaylistCanBeEditedOrDeleted() {
        assertEquals(PlaylistAction.entries, playlistActions(isMix = false, editable = true, owned = true))
        assertEquals(
            listOf(PlaylistAction.Reorder, PlaylistAction.Collaborators),
            playlistActions(isMix = false, editable = true, owned = false),
        )
        assertEquals(emptyList<PlaylistAction>(), playlistActions(isMix = false, editable = false, owned = false))
        assertEquals(emptyList<PlaylistAction>(), playlistActions(isMix = true, editable = true, owned = true))
    }

    @Test fun aNewPlaylistComesFirstUntilTidalListsIt() {
        val changes = PlaylistChanges().created(playlist("n1")).created(playlist("n2"))
        assertEquals(listOf("n2", "n1", "a"), changes.collection(listOf(playlist("a"))).map { it.id })
        assertEquals(listOf("n2", "a", "n1"), changes.collection(listOf(playlist("a"), playlist("n1"))).map { it.id })
        assertEquals(listOf("n2", "n1", "j"), changes.own(listOf(own("j", owned = false))).map { it.id })
        assertTrue(changes.own(emptyList()).all { it.owned })
    }

    @Test fun anEditShowsInEveryListAndKeepsAnUntouchedDescription() {
        val changes = PlaylistChanges().edited("a", "New", null)
        val lists = changes.apply(listOf(playlist("a"), playlist("b")))
        assertEquals(listOf("New", "Old b"), lists.map { it.title })
        assertEquals("About a", lists[0].description)
        assertEquals("New", changes.own(listOf(own("a"))).single().name)
        assertEquals("Newer text", changes.edited("a", "New", "Newer text").edited("a", "Newest", null).apply(playlist("a")).description)
    }

    @Test fun aDeletedPlaylistIsInNoList() {
        val changes = PlaylistChanges().created(playlist("n")).deleted("n").deleted("a")
        assertEquals(listOf("b"), changes.collection(listOf(playlist("a"), playlist("b"))).map { it.id })
        assertEquals(listOf("b"), changes.apply(listOf(playlist("a"), playlist("b"))).map { it.id })
        assertEquals(listOf("b"), changes.own(listOf(own("a"), own("b"))).map { it.id })
    }

    @Test fun creatingMakesItOwnedAtOnce() = runBlocking {
        val made = OwnPlaylists.create(PlaylistDetails("  Road trip ", " Summer ")) { name, _ -> OwnPlaylist("n", name.trim(), 0, true) }
        assertEquals("n", made.id)
        assertTrue(OwnPlaylists.owns("n"))
        val shown = OwnPlaylists.changes.collection(emptyList()).single()
        assertEquals("Road trip" to "Summer", shown.title to shown.description)
    }

    @Test fun aFailedRequestChangesNoList() {
        assertThrows(IOException::class.java) { runBlocking { OwnPlaylists.create(PlaylistDetails("x")) { _, _ -> throw IOException() } } }
        assertThrows(IOException::class.java) { runBlocking { OwnPlaylists.update("a", "x", null) { _, _, _ -> throw IOException() } } }
        assertThrows(IOException::class.java) { runBlocking { OwnPlaylists.delete("a") { throw IOException() } } }
        assertEquals(PlaylistChanges(), OwnPlaylists.changes)
    }

    @Test fun deletingForgetsTheRecentOnThisDevice() = runBlocking {
        val file = File(dir.root, "recents")
        Recents.open(file)
        Recents.add(LocalRecent(LocalRecent.Kind.Playlist, "a", "Old a", "", null))
        Recents.add(LocalRecent(LocalRecent.Kind.Album, "a", "Album", "", null))
        OwnPlaylists.delete("a") {}
        assertEquals(listOf(LocalRecent.Kind.Album), Recents.items.map { it.kind })
    }

    @Test fun anAnswerAfterSignOutLeavesTheNextAccountAlone() = runBlocking {
        Recents.open(File(dir.root, "recents"))
        val answer = CompletableDeferred<Unit>()
        val requests = listOf(
            launch { OwnPlaylists.create(PlaylistDetails("Mine")) { _, _ -> answer.await(); OwnPlaylist("n", "Mine", 0, true) } },
            launch { OwnPlaylists.update("a", "Mine", null) { _, _, _ -> answer.await() } },
            launch { OwnPlaylists.delete("b") { answer.await() } },
        )
        yield()
        OwnPlaylists.clear()
        Recents.add(LocalRecent(LocalRecent.Kind.Playlist, "b", "Theirs", "", null))
        answer.complete(Unit)
        requests.forEach { it.join() }
        assertEquals(PlaylistChanges(), OwnPlaylists.changes)
        assertFalse(OwnPlaylists.contains("n"))
        assertEquals(listOf("b"), Recents.items.map { it.id })
        assertTrue(requests.all { it.isCancelled })
    }

    @Test fun aFailureAfterSignOutIsNotReported() = runBlocking {
        val answer = CompletableDeferred<Unit>()
        var reported = false
        val request = launch {
            try {
                OwnPlaylists.delete("a") { answer.await() }
            } catch (_: IOException) {
                reported = true
            }
        }
        yield()
        OwnPlaylists.clear()
        answer.completeExceptionally(IOException())
        request.join()
        assertFalse(reported)
    }

    @Test fun aWaitingRequestIsNotSentAsTheNextAccount() = runBlocking {
        val asked = OwnPlaylists.session
        OwnPlaylists.clear()
        var sent = false
        launch { OwnPlaylists.inSession(asked) { sent = true } }.join()
        assertFalse(sent)
    }
}
