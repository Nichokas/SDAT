package com.nichokas.sdat.ui

import android.app.Application
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasProgressBarRangeInfo
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import com.nichokas.sdat.core.AppTab
import com.nichokas.sdat.core.Chrome
import com.nichokas.sdat.core.Favs
import com.nichokas.sdat.core.PageKey
import com.nichokas.sdat.core.Preferences
import com.nichokas.sdat.ui.kit.SdatTheme
import kotlinx.coroutines.CompletableDeferred
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import uniffi.tonearm_ffi.FavouriteTrack
import uniffi.tonearm_ffi.FavouriteTracksPage
import uniffi.tonearm_ffi.FavouriteTracksPager
import uniffi.tonearm_ffi.GenreCount
import uniffi.tonearm_ffi.NoHandle
import uniffi.tonearm_ffi.SortDirection
import uniffi.tonearm_ffi.Track
import uniffi.tonearm_ffi.TrackOrder
import uniffi.tonearm_ffi.TrackSort

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = Application::class, qualifiers = "w400dp-h800dp")
class CollectionTracksTest {
    @get:Rule val compose = createComposeRule()

    private class Pager(val order: TrackOrder?) : FavouriteTracksPager(NoHandle) {
        val answers = mutableListOf<CompletableDeferred<FavouriteTracksPage?>>()

        override suspend fun nextPage() = CompletableDeferred<FavouriteTracksPage?>().also { answers += it }.await()
    }

    private class Player : TrackPlayer {
        override val current: Track? = null
        override val isPlaying = false
        val played = mutableListOf<List<String>>()

        override fun play(tracks: List<Track>, startAt: Int, from: String?) { played += tracks.drop(startAt).map { it.id } }
        override fun playInOrder(tracks: List<Track>, from: String?) { played += tracks.map { it.id } }
        override fun playShuffled(tracks: List<Track>, from: String?) = Unit
        override fun playNext(tracks: List<Track>) = Unit
        override fun addToQueue(tracks: List<Track>) = Unit
    }

    private val prefs = Preferences(RuntimeEnvironment.getApplication(), cacheLimitDefault = { 0u })
    private val pagers = mutableListOf<Pager>()
    private val player = Player()

    private var signedIn by mutableStateOf(true)

    private fun show() = compose.setContent {
        CompositionLocalProvider(LocalPage provides PageKey.Root(AppTab.Collection), LocalTrackPlayer provides player) {
            SdatTheme { if (signedIn) CollectionTracksView(prefs) { order -> Pager(order).also { pagers += it } } }
        }
    }

    private fun answer(pager: Int, call: Int, songs: List<Pair<String, String>>?, genres: List<String> = emptyList()) {
        compose.waitUntil { pagers.getOrNull(pager)?.answers?.getOrNull(call) != null }
        val page = songs?.map { (id, genre) -> FavouriteTrack(Track(id, "Song $id", "", 180u, false, true, emptyList(), null), listOf(genre)) }
        pagers[pager].answers[call].complete(page?.let { FavouriteTracksPage(it, genres.map { g -> GenreCount(g, g, 1u) }) })
        compose.waitForIdle()
    }

    private fun sort(choice: String) {
        compose.onNodeWithContentDescription("Sort").performClick()
        compose.onNodeWithText(choice).performClick()
        compose.waitForIdle()
    }

    private fun assertLoading(yes: Boolean) =
        compose.onAllNodes(hasProgressBarRangeInfo(ProgressBarRangeInfo.Indeterminate)).assertCountEquals(if (yes) 1 else 0)

    @After fun leave() {
        Chrome.reset()
        Favs.clear()
    }

    @Test fun aGenreFillsTheListAsPagesArriveAndPlaysWhatIsShown() {
        show()
        answer(0, 0, listOf("1" to "Rock", "2" to "Pop"), listOf("Pop", "Rock"))
        compose.onNodeWithText("Rock").performClick()
        compose.onNodeWithText("Rock").assertIsSelected()
        compose.onNodeWithText("Song 2").assertDoesNotExist()
        answer(0, 1, listOf("3" to "Pop", "4" to "Rock"), listOf("Pop", "Rock"))
        compose.onNodeWithText("Song 4").assertIsDisplayed()
        assertLoading(true)
        answer(0, 2, null)
        assertLoading(false)
        compose.onNodeWithText("Play").performClick()
        compose.onNodeWithText("Song 4").performClick()
        assertEquals(listOf(listOf("1", "4"), listOf("4")), player.played)

        compose.onNodeWithText("Rock").performClick()
        compose.onNodeWithText("Rock").assertIsNotSelected()
        compose.onNodeWithText("Song 3").assertIsDisplayed()
    }

    @Test fun theEmptyStateWaitsForEveryPage() {
        show()
        answer(0, 0, listOf("1" to "Rock"), listOf("Rock"))
        compose.onNodeWithText("Rock").performClick()
        sort("Title")
        answer(1, 0, listOf("2" to "Pop"), listOf("Pop"))
        compose.onNodeWithText("Nothing here yet").assertDoesNotExist()
        assertLoading(true)
        answer(1, 1, null)
        compose.onNodeWithText("Nothing here yet").assertIsDisplayed()
        compose.onNodeWithText("Rock").performClick()
        compose.onNodeWithText("Song 2").assertIsDisplayed()
    }

    @Test fun withoutGenresThereAreNoChips() {
        show()
        answer(0, 0, listOf("1" to ""))
        compose.onAllNodes(hasScrollToIndexAction()).assertCountEquals(1)
        answer(0, 1, listOf("2" to "Pop"), listOf("Pop"))
        compose.onAllNodes(hasScrollToIndexAction()).assertCountEquals(2)
    }

    @Test fun aNewSortStartsOverAndDropsLateAnswers() {
        show()
        assertNull(pagers.single().order)
        answer(0, 0, listOf("1" to "Rock"), listOf("Rock"))
        sort("Title")
        assertEquals(TrackOrder(TrackSort.TITLE, SortDirection.ASCENDING), pagers[1].order)
        answer(0, 1, listOf("9" to "Jazz"), listOf("Jazz"))
        answer(1, 0, listOf("2" to "Pop"), listOf("Pop"))
        compose.onNodeWithText("Song 2").assertIsDisplayed()
        for (gone in listOf("Song 1", "Song 9", "Jazz")) compose.onNodeWithText(gone).assertDoesNotExist()
        assertTrue(pagers[0].uniffiIsDestroyed)

        sort("Title")
        assertEquals(SortDirection.DESCENDING, pagers[2].order?.direction)
        compose.onNodeWithContentDescription("Sort").performClick()
        compose.onNodeWithText("Z to A").assertIsDisplayed()
    }

    @Test fun aNewSortShowsItsFirstRows() {
        show()
        val page = List(20) { "$it" to "Rock" }
        answer(0, 0, page, listOf("Rock"))
        compose.onNodeWithText("Song 0").assertIsDisplayed()
        compose.onAllNodes(hasScrollToIndexAction())[0].performScrollToNode(hasText("Song 19"))
        sort("Title")
        answer(1, 0, page, listOf("Rock"))
        compose.onNodeWithText("Song 0").assertIsDisplayed()
        compose.onNodeWithText("Play").assertIsDisplayed()
        assertEquals("the rows on screen ask for no more pages", 1, pagers[1].answers.size)
    }

    @Test fun aNewSortKeepsTheGenre() {
        show()
        answer(0, 0, listOf("1" to "Rock", "2" to "Pop"), listOf("Pop", "Rock"))
        compose.onNodeWithText("Rock").performClick()
        sort("Title")
        answer(1, 0, listOf("2" to "Pop", "1" to "Rock"), listOf("Pop", "Rock"))
        compose.onNodeWithText("Rock").assertIsSelected()
        compose.onNodeWithText("Song 1").assertIsDisplayed()
        compose.onNodeWithText("Song 2").assertDoesNotExist()
        answer(1, 1, null)
    }

    @Test fun signingOutLeavesNothingForTheNextAccount() {
        show()
        answer(0, 0, listOf("1" to "Rock"), listOf("Rock"))
        compose.onNodeWithText("Rock").performClick()
        compose.waitForIdle()
        signedIn = false
        compose.waitForIdle()
        Chrome.reset()
        answer(0, 1, listOf("2" to "Rock"), listOf("Rock"))
        assertEquals("the old list asks for nothing more", 2, pagers[0].answers.size)

        signedIn = true
        compose.waitForIdle()
        answer(1, 0, listOf("3" to "Pop"), listOf("Pop"))
        compose.onNodeWithText("Song 3").assertIsDisplayed()
        for (gone in listOf("Song 1", "Song 2", "Rock")) compose.onNodeWithText(gone).assertDoesNotExist()
    }
}
