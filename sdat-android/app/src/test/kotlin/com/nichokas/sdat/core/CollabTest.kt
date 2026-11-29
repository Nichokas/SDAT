package com.nichokas.sdat.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.tonearm_ffi.FfiException
import uniffi.tonearm_ffi.InviteLink
import uniffi.tonearm_ffi.PlaylistCollaborator
import uniffi.tonearm_ffi.PlaylistInvitePreview

class CollabTest {
    private val link = InviteLink("77649d13", "2544")
    private val preview = PlaylistInvitePreview("inv", "77649d13", "osu! beatmaps", 285, "nichokas")

    private fun person(isOwner: Boolean = false, isYou: Boolean = false) = PlaylistCollaborator("1", "Sam", isOwner, isYou)

    @Test fun subtitleNamesYouAndTheOwner() {
        assertEquals("You · Owner", collaboratorSubtitle(person(isOwner = true, isYou = true)))
        assertEquals("Owner", collaboratorSubtitle(person(isOwner = true)))
        assertEquals("You", collaboratorSubtitle(person(isYou = true)))
        assertNull(collaboratorSubtitle(person()))
    }

    @Test fun aNamelessAccountGetsAStandIn() {
        assertEquals("Sam", collaboratorName(person()))
        assertEquals("TIDAL user", collaboratorName(PlaylistCollaborator("2", " ", false, false)))
    }

    @Test fun blankTextIsEmptyAndTextWithoutALinkIsInvalid() {
        assertEquals(JoinState.Empty, joinInput("  ", null, JoinState.Invalid("x")))
        assertEquals(JoinState.Invalid("hello"), joinInput("hello", null, JoinState.Empty))
        assertEquals(JoinState.Invalid("hello"), joinInput("hello", null, JoinState.Preview(link, preview)))
    }

    @Test fun aNewLinkStartsLoading() {
        assertEquals(JoinState.Loading(link), joinInput("https://tidal.com/x", link, JoinState.Empty))
        assertEquals(JoinState.Loading(link), joinInput("https://tidal.com/x", link, JoinState.Invalid("x")))
        assertEquals(JoinState.Loading(link), joinInput("https://tidal.com/x", link, JoinState.Preview(InviteLink("other", "1"), preview)))
    }

    @Test fun theSameLinkKeepsItsPreviewAndLookup() {
        val loading = JoinState.Loading(link)
        val shown = JoinState.Preview(link, preview, error = "Can't reach TIDAL.")
        val joining = JoinState.Joining(link, preview)
        assertSame(loading, joinInput("see https://tidal.com/x", link, loading))
        assertSame(shown, joinInput("https://tidal.com/x ", link, shown))
        assertSame(joining, joinInput("https://tidal.com/x ", link, joining))
    }

    @Test fun aFailedLookupStartsOverOnTheSameLink() {
        assertEquals(JoinState.Loading(link), joinInput("https://tidal.com/x", link, JoinState.Failed(link, INVITE_GONE)))
    }

    @Test fun goneInvitationsReadAsExpired() {
        assertEquals(INVITE_GONE, collabMessage(FfiException.Http(404u, "")))
        assertEquals(INVITE_GONE, collabMessage(FfiException.Http(410u, "")))
        assertEquals("Can't reach TIDAL. Check your connection.", collabMessage(FfiException.Network("down")))
        assertEquals("TIDAL refused the request. Try signing in again.", collabMessage(FfiException.Http(403u, "")))
    }

    @Test fun previewNamesTheOwnerWhenThereIsOne() {
        assertEquals("nichokas · 285 tracks", previewSubtitle(preview))
        assertEquals("nichokas invites you to add and remove tracks.", previewFooter(preview))
        val anonymous = preview.copy(ownerName = "", trackCount = 1)
        assertEquals("1 track", previewSubtitle(anonymous))
        assertEquals("You're invited to add and remove tracks.", previewFooter(anonymous))
    }

    @Test fun summaryUnderTheSheetTitle() {
        assertEquals("osu! beatmaps · 285 tracks", playlistSummary("osu! beatmaps", 285u))
    }

    @Test fun avatarColourDependsOnlyOnTheId() {
        assertEquals(avatarTone("12345"), avatarTone("12345"))
        val tones = (1..200).map { avatarTone(it.toString()) }.toSet()
        assertTrue(tones.size > 1)
        // hashCode() is Int.MIN_VALUE, whose negation overflows.
        assertEquals(avatarTone("polygenelubricants"), avatarTone("polygenelubricants"))
    }

    @Test fun avatarShowsTheFirstLetterCapitalised() {
        assertEquals("S", avatarInitial("sam"))
        assertEquals("N", avatarInitial("  nichokas"))
        assertEquals("É", avatarInitial("émile"))
        assertEquals("🎵", avatarInitial("🎵 mix"))
        assertEquals("?", avatarInitial(" "))
    }
}
