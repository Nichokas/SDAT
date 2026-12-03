package com.nichokas.sdat.core

import java.io.IOException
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
import uniffi.tonearm_ffi.FfiException

class PlaylistDetailsTest {
    private fun problem(name: String = "Road trip", description: String = "", before: PlaylistDetails = PlaylistDetails()) =
        PlaylistDetails(name, description).problem(before)

    @Test fun namesAndDescriptionsFollowTheCoreLimits() {
        assertNull(problem(name = "n".repeat(250)))
        assertNotNull(problem(name = "n".repeat(251)))
        assertNull(problem(description = "d".repeat(500)))
        assertNotNull(problem(description = "d".repeat(501)))
        // Spaces around them are cut before they are counted.
        assertNull(problem(name = "  ${"n".repeat(250)}  ", description = "  ${"d".repeat(500)}\n"))
    }

    @Test fun anEmojiIsOneCharacter() {
        assertNull(problem(name = "🎵".repeat(250)))
        assertNotNull(problem(name = "🎵".repeat(251)))
    }

    @Test fun anOldLongDescriptionOnlyMattersOnceItChanges() {
        val old = PlaylistDetails("Road trip", "d".repeat(900))
        assertNull(problem(name = "Holidays", description = old.description, before = old))
        assertNull(PlaylistDetails("Holidays", old.description).newDescription(old))
        assertNotNull(problem(description = old.description + "!", before = old))
        assertEquals("Short", PlaylistDetails("Holidays", " Short ").newDescription(old))
        assertEquals("", PlaylistDetails("Holidays", "").newDescription(old))
    }

    private fun form(
        scope: CoroutineScope,
        original: PlaylistDetails = PlaylistDetails(),
        save: suspend (PlaylistDetails, String?) -> Unit,
    ) = PlaylistForm(original, scope, save)

    @Test fun anEmptyNameCanNotBeSaved() = runBlocking<Unit> {
        var saves = 0
        val form = form(this) { _, _ -> saves++ }
        assertFalse(form.canSave)
        form.edit(PlaylistDetails("   "))
        assertFalse(form.canSave)
        assertNull(form.error)
        assertNull(form.submit())
        yield()
        assertEquals(0, saves)
    }

    @Test fun aDoubleTapSavesOnce() = runBlocking<Unit> {
        var saves = 0
        val answer = CompletableDeferred<Unit>()
        val form = form(this) { _, _ -> saves++; answer.await() }
        form.edit(PlaylistDetails("Road trip"))
        val first = form.submit()
        assertNull(form.submit())
        yield()
        assertTrue(form.saving)
        assertFalse(form.canSave)
        assertNull(form.submit())
        answer.complete(Unit)
        first?.join()
        // The sheet is about to close; a tap in between must not create a second playlist.
        assertNull(form.submit())
        assertEquals(1, saves)
    }

    @Test fun aFailedSaveKeepsWhatWasTypedAndSaysWhy() = runBlocking<Unit> {
        var fail = true
        val form = form(this) { _, _ -> if (fail) throw FfiException.Other("A playlist needs a name.") }
        form.edit(PlaylistDetails("Road trip", "Summer"))
        form.submit()?.join()
        assertEquals("A playlist needs a name.", form.error)
        assertEquals(PlaylistDetails("Road trip", "Summer"), form.details)
        fail = false
        assertTrue(form.canSave)
        form.submit()?.join()
        assertNull(form.error)
    }

    @Test fun typingDuringASaveChangesNothing() = runBlocking<Unit> {
        val answer = CompletableDeferred<Unit>()
        val form = form(this) { _, _ -> answer.await() }
        form.edit(PlaylistDetails("Road trip"))
        val save = form.submit()
        form.edit(PlaylistDetails("Something else"))
        assertEquals("Road trip", form.details.name)
        answer.complete(Unit)
        save?.join()
    }

    @Test fun onlyAChangedDescriptionIsSent() = runBlocking<Unit> {
        val sent = mutableListOf<String?>()
        val original = PlaylistDetails("Road trip", "Summer")
        for (typed in listOf("Summer", "Summer ", "Winter", "")) {
            val form = form(this, original) { _, description -> sent += description }
            form.edit(PlaylistDetails("Holidays", typed))
            form.submit()?.join()
        }
        assertEquals(listOf(null, null, "Winter", ""), sent)
    }

    @Test fun theCoreWordsItsOwnRefusals() {
        assertEquals("The signed-in account changed. Try again.", playlistMessage(FfiException.Other("The signed-in account changed. Try again.")))
        assertEquals("Can't reach TIDAL. Check your connection.", playlistMessage(IOException("down")))
    }

    @Test fun searchIgnoresCaseAndAccents() {
        assertTrue(nameMatches("Música de verano", "MUSICA"))
        assertTrue(nameMatches("musica", "músi"))
        assertTrue(nameMatches("Straße", "STRASSE"))
        assertTrue(nameMatches("İstanbul", "istanbul"))
        assertTrue(nameMatches("Café", "café"))
        assertTrue(nameMatches("Road trip", "  trip "))
        assertTrue(nameMatches("Road trip", ""))
        assertFalse(nameMatches("Road trip", "roadtrip"))
    }
}
