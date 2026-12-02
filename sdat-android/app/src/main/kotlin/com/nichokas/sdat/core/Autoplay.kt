package com.nichokas.sdat.core

import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.firstOrNull
import kotlinx.coroutines.flow.takeWhile
import kotlinx.coroutines.launch

/** The play a queue ends with. [entry] is [Playback.entry], which tells two plays of the same track apart. */
internal data class QueueEnd<T>(val track: T, val entry: Int)

/** The play Autoplay continues from; null while it is off or something else decides what comes next: a queued track, a
 * repeat, Discover's own source ([endless]), the host a Listen Together guest is [following], or the tracks a handoff
 * still owes ([awaitingUpNext]). */
internal fun <T> queueEnd(
    queue: PlayQueue<T>,
    entry: Int,
    on: Boolean,
    endless: Boolean,
    following: Boolean,
    awaitingUpNext: Boolean,
): QueueEnd<T>? {
    val last = queue.current ?: return null
    if (!on || endless || following || awaitingUpNext) return null
    if (queue.repeat != Repeat.Off || queue.upNext.isNotEmpty() || queue.userQueue.isNotEmpty()) return null
    return QueueEnd(last, entry)
}

/** Keeps the music going when a fixed queue ends: appends songs from its last track's radio, once per play of it, while
 * that track still plays. An answer applies only while [end] still is the play it was asked for.
 * [radio]: a track's radio, page by page. [extended]: songs were appended. */
internal class Autoplay<T>(
    private val queue: PlayQueue<T>,
    private val scope: CoroutineScope,
    private val end: () -> QueueEnd<T>?,
    private val online: () -> Boolean,
    private val radio: (T) -> Flow<List<T>>,
    private val extended: () -> Unit,
) {
    private class Play<T>(val end: QueueEnd<T>) {
        var tries = TRIES
        var fetch: Job? = null
        val fetching get() = fetch?.isActive == true
    }

    /** Kept while the queue goes on after it, so songs the user removed are not replaced by others. */
    private var play: Play<T>? = null

    val fetching get() = play?.fetching == true

    /** Follows the queue: fetches once it ends, also again after a failure, and stops once it does not. Idempotent. */
    fun sync() {
        val end = end()
        if (end == null) {
            play?.fetch?.cancel()
            return
        }
        if (play?.end != end) {
            drop()
            play = Play(end)
        }
        play?.takeIf { !it.fetching && it.tries > 0 && online() }?.let { it.fetch = fetch(it) }
    }

    private fun fetch(play: Play<T>) = scope.launch {
        val added = try {
            radio(play.end.track).takeWhile { end() == play.end }.firstOrNull { queue.appendNew(it) }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            play.tries--
            return@launch
        }
        play.tries = 0
        if (added != null) extended()
    }

    /** Waits for the songs, asking once more after a failure. */
    suspend fun await() {
        sync()
        while (fetching) {
            play?.fetch?.join()
            sync()
        }
    }

    /** Forgets the play and its fetch: playing on from here asks again. */
    fun drop() {
        play?.fetch?.cancel()
        play = null
    }

    private companion object {
        const val TRIES = 2
    }
}
