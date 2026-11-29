package com.nichokas.sdat.core

import uniffi.tonearm_ffi.FfiException
import uniffi.tonearm_ffi.InviteLink
import uniffi.tonearm_ffi.PlaylistCollaborator
import uniffi.tonearm_ffi.PlaylistInvitePreview

/** The join sheet: what the pasted text is, and how far the invitation has got. Each state past [Loading] keeps its link. */
sealed interface JoinState {
    data object Empty : JoinState
    data class Invalid(val text: String) : JoinState
    data class Loading(val link: InviteLink) : JoinState
    /** [error] is why the last join attempt failed; joining again is harmless. */
    data class Preview(val link: InviteLink, val preview: PlaylistInvitePreview, val error: String? = null) : JoinState
    data class Failed(val link: InviteLink, val message: String) : JoinState
    data class Joining(val link: InviteLink, val preview: PlaylistInvitePreview) : JoinState
}

/**
 * The state after the field changed to [text], whose invitation link is [link]. The same invitation keeps its
 * preview; a failed lookup starts over, which is how a retry works.
 */
fun joinInput(text: String, link: InviteLink?, current: JoinState): JoinState {
    val sameInvite = when (current) {
        is JoinState.Loading -> current.link == link
        is JoinState.Preview -> current.link == link
        is JoinState.Joining -> current.link == link
        else -> false
    }
    return when {
        text.isBlank() -> JoinState.Empty
        link == null -> JoinState.Invalid(text)
        sameInvite -> current
        else -> JoinState.Loading(link)
    }
}

const val NOT_A_LINK = "This isn't a TIDAL invitation link."
const val INVITE_GONE = "This invitation has expired or was removed."

/** TIDAL answers an unknown invitation with 404 and a revoked one with 410. */
fun collabMessage(error: Throwable): String =
    if (error is FfiException.Http && error.status.toInt() in intArrayOf(404, 410)) INVITE_GONE else friendlyMessage(error)

private fun tracks(count: Long) = "$count ${if (count == 1L) "track" else "tracks"}"

/** "nichokas · 285 tracks", or just the count when TIDAL names no owner. */
fun previewSubtitle(p: PlaylistInvitePreview): String = joinDot(p.ownerName.ifEmpty { null }, tracks(p.trackCount))

fun previewFooter(p: PlaylistInvitePreview): String =
    if (p.ownerName.isEmpty()) "You're invited to add and remove tracks." else "${p.ownerName} invites you to add and remove tracks."

/** "osu! beatmaps · 285 tracks" under the collaborators sheet's title. */
fun playlistSummary(name: String, trackCount: UInt): String = joinDot(name, tracks(trackCount.toLong()))

/** TIDAL leaves some accounts without a name. */
fun collaboratorName(c: PlaylistCollaborator): String = c.name.ifBlank { "TIDAL user" }

/** "You · Owner", "Owner" or "You"; nothing for the others. */
fun collaboratorSubtitle(c: PlaylistCollaborator): String? =
    joinDot("You".takeIf { c.isYou }, "Owner".takeIf { c.isOwner }).ifEmpty { null }

/** What tapping "Share invitation link" has done. */
sealed interface InviteAction {
    data object Idle : InviteAction
    data object Creating : InviteAction
    data class Failed(val message: String) : InviteAction
}

private val avatarTones = longArrayOf(0xFF46557A, 0xFF3F6F73, 0xFF8A5A2B, 0xFF8C2F5A, 0xFF2B4C7E, 0xFF5B4B8A)

/** The same person always gets the same avatar colour (ARGB, dark enough for white text). */
fun avatarTone(id: String): Long = avatarTones[Math.floorMod(id.hashCode(), avatarTones.size)]

/** The name's first letter, capitals up; "?" for a blank name. */
fun avatarInitial(name: String): String {
    val trimmed = name.trim()
    if (trimmed.isEmpty()) return "?"
    return String(Character.toChars(trimmed.codePointAt(0))).uppercase()
}
