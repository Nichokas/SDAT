package com.nichokas.sdat.core

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.text.Normalizer
import java.util.Locale
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.FfiException

const val MAX_PLAYLIST_NAME = 250
const val MAX_PLAYLIST_DESCRIPTION = 500

/** What the user can write about a playlist. */
data class PlaylistDetails(val name: String = "", val description: String = "") {
    /** Null while it is still [original]'s, which may be an old one that TIDAL now finds too long. */
    fun newDescription(original: PlaylistDetails): String? =
        description.trim().takeIf { it != original.description.trim() }

    /** Why the core would refuse this in place of [original]. An empty name needs no explanation. */
    fun problem(original: PlaylistDetails): String? = when {
        name.trim().characters > MAX_PLAYLIST_NAME -> "A playlist name can have at most $MAX_PLAYLIST_NAME characters."
        (newDescription(original)?.characters ?: 0) > MAX_PLAYLIST_DESCRIPTION ->
            "A playlist description can have at most $MAX_PLAYLIST_DESCRIPTION characters."
        else -> null
    }

    /** As the core counts them: an emoji is one, not two UTF-16 units. */
    private val String.characters get() = codePointCount(0, length)
}

/**
 * The form that creates a playlist or edits one. A save runs in [scope], so it outlives the form; [save] gets what was
 * typed, and the description again only if it changed. Once saved, the form never saves again.
 */
class PlaylistForm(
    private val original: PlaylistDetails,
    private val scope: CoroutineScope,
    private val save: suspend (details: PlaylistDetails, newDescription: String?) -> Unit,
) {
    private enum class Step { Editing, Saving, Saved }

    private var step by mutableStateOf(Step.Editing)
    private var failure by mutableStateOf<String?>(null)
    var details by mutableStateOf(original)
        private set

    val saving get() = step == Step.Saving
    val error get() = details.problem(original) ?: failure
    val canSave get() = step == Step.Editing && details.name.isNotBlank() && details.problem(original) == null

    fun edit(next: PlaylistDetails) {
        if (step != Step.Editing) return
        details = next
        failure = null
    }

    fun submit(): Job? {
        if (!canSave) return null
        step = Step.Saving
        failure = null
        return scope.launch {
            try {
                save(details, details.newDescription(original))
                step = Step.Saved
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                failure = playlistMessage(e)
                step = Step.Editing
            }
        }
    }
}

/** The core words its own refusals for the user; other errors read as everywhere else. */
fun playlistMessage(error: Throwable): String {
    val message = friendlyMessage(error)
    return if (error is FfiException.Other) error.detail else message
}

private val accents = Regex("\\p{M}+")

private fun searchable(text: String) =
    Normalizer.normalize(text, Normalizer.Form.NFD).replace(accents, "").uppercase(Locale.ROOT)

/** Whether [name] contains [query], whatever the case and accents of either. */
fun nameMatches(name: String, query: String): Boolean = searchable(query.trim()) in searchable(name)
