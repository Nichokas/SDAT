package com.nichokas.sdat.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.tonearm_ffi.LiveEnd
import uniffi.tonearm_ffi.LiveUpdate
import uniffi.tonearm_ffi.ServiceHealth

class LiveReachTest {
    private val healthy = ServiceHealth(tidalOffline = false, lastfmOffline = false, listenbrainzOffline = false)

    @Test
    fun offlineOutsideASessionKeepsControlsUnlocked() {
        for (mode in listOf(LiveMode.Idle, LiveMode.Starting, LiveMode.Joining, LiveMode.Ended("x"))) {
            val reach = LiveReach(reconnecting = true, peersUnreachable = true)
            val offline = reach.peerOffline(mode, osOnline = false, hasGuests = true)
            assertFalse("$mode", offline)
            assertFalse("$mode", controlsLocked(isGuest = false, guestControl = false, peerOffline = offline))
        }
    }

    @Test
    fun hostWaitingForItsFirstGuestStaysUnlockedOffline() {
        val offline = LiveReach().peerOffline(LiveMode.Hosting, osOnline = false, hasGuests = false)
        assertFalse(offline)
        assertFalse(controlsLocked(isGuest = false, guestControl = false, peerOffline = offline))
    }

    @Test
    fun hostLocksWhileAPeerIsUnreachableAndKeepsGuestControl() {
        val guestControl = true
        var reach = LiveReach().after(LiveUpdate.PeersUnreachable(true))
        var offline = reach.peerOffline(LiveMode.Hosting, osOnline = true, hasGuests = false)
        assertTrue("a dropped guest in reconnect grace locks the host", offline)
        assertTrue(controlsLocked(isGuest = false, guestControl = guestControl, peerOffline = offline))

        reach = reach.after(LiveUpdate.PeersUnreachable(false))
        offline = reach.peerOffline(LiveMode.Hosting, osOnline = true, hasGuests = true)
        assertFalse(offline)
        assertFalse(controlsLocked(isGuest = false, guestControl = guestControl, peerOffline = offline))
    }

    @Test
    fun hostWithGuestsLocksWhenTheDeviceGoesOffline() {
        assertTrue(LiveReach().peerOffline(LiveMode.Hosting, osOnline = false, hasGuests = true))
    }

    @Test
    fun guestWithControlLocksWhileReconnectingAndUnlocksWhenBack() {
        val guestControl = true
        var reach = LiveReach().after(LiveUpdate.Reconnecting)
        var offline = reach.peerOffline(LiveMode.Joined, osOnline = true, hasGuests = false)
        assertTrue(offline)
        assertTrue(controlsLocked(isGuest = true, guestControl = guestControl, peerOffline = offline))

        // Queue changes don't prove the link is back; a playback anchor or a rejoin does.
        reach = reach.after(LiveUpdate.QueueChanged)
        assertTrue(reach.peerOffline(LiveMode.Joined, osOnline = true, hasGuests = false))

        reach = reach.after(LiveUpdate.PlaybackChanged)
        offline = reach.peerOffline(LiveMode.Joined, osOnline = true, hasGuests = false)
        assertFalse(offline)
        assertFalse(controlsLocked(isGuest = true, guestControl = guestControl, peerOffline = offline))

        reach = reach.after(LiveUpdate.Reconnecting).after(LiveUpdate.Joined("Host"))
        assertFalse(reach.peerOffline(LiveMode.Joined, osOnline = true, hasGuests = false))
    }

    @Test
    fun guestLocksAtOnceWhenTheDeviceGoesOffline() {
        assertTrue(LiveReach().peerOffline(LiveMode.Joined, osOnline = false, hasGuests = false))
    }

    @Test
    fun guestWithoutControlStaysLockedOnline() {
        assertTrue(controlsLocked(isGuest = true, guestControl = false, peerOffline = false))
    }

    @Test
    fun endedUpdateLeavesReachAlone() {
        val reach = LiveReach(reconnecting = true)
        assertEquals(reach, reach.after(LiveUpdate.Ended(LiveEnd.HOST_LOST)))
    }

    @Test
    fun offlineServicesFollowTheNetworkTheCoreAndTheScrobblers() {
        assertEquals(emptyList<OfflineService>(), offlineServices(true, healthy, peerOffline = false, lastFm = true, listenBrainz = true))
        assertEquals(
            listOf(OfflineService.Tidal),
            offlineServices(false, healthy, peerOffline = false, lastFm = false, listenBrainz = false),
        )
        assertEquals(
            listOf(OfflineService.Tidal, OfflineService.ListenTogether, OfflineService.LastFm, OfflineService.ListenBrainz),
            offlineServices(false, healthy, peerOffline = true, lastFm = true, listenBrainz = true),
        )
        assertEquals(
            listOf(OfflineService.LastFm),
            offlineServices(true, healthy.copy(lastfmOffline = true, listenbrainzOffline = true), peerOffline = false, lastFm = true, listenBrainz = false),
        )
    }
}
