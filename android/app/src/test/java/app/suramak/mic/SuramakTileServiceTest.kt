package app.suramak.mic

import app.suramak.mic.SuramakTileService.TapDebounce
import app.suramak.mic.SuramakTileService.TilePhase
import app.suramak.spike.MainActivity
import app.suramak.transcribe.Notify
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SuramakTileServiceTest {

    @Test
    fun stateMappingCoversIdleRecordingAndDenied() {
        assertEquals(
            TilePhase.IDLE,
            SuramakTileService.resolveTilePhase(hasMicPermission = true, isRecording = false),
        )
        assertEquals(
            TilePhase.RECORDING,
            SuramakTileService.resolveTilePhase(hasMicPermission = true, isRecording = true),
        )
        assertEquals(
            TilePhase.PERMISSION_DENIED,
            SuramakTileService.resolveTilePhase(hasMicPermission = false, isRecording = false),
        )
        // Active takes remain stoppable even if permission is revoked mid-take.
        assertEquals(
            TilePhase.RECORDING,
            SuramakTileService.resolveTilePhase(hasMicPermission = false, isRecording = true),
        )
    }

    @Test
    fun duplicateStartTapWithinOneSecondIsIgnored() {
        val guard = TapDebounce(minIntervalMs = SuramakTileService.DUPLICATE_TAP_WINDOW_MS)
        assertTrue(guard.tryAcquire(100L))
        assertFalse(guard.tryAcquire(500L))
        assertFalse(guard.tryAcquire(1_099L))
        assertTrue(guard.tryAcquire(1_100L))
        guard.reset()
        assertTrue(guard.tryAcquire(1_101L))
    }

    @Test
    fun tileIntentsMatchNotificationAndCompactConstants() {
        assertEquals(RecordingService.ACTION_STOP, Notify.ACTION_STOP_RECORDING)
        assertEquals(RecordingService.ACTION_STOP, SuramakTileService.ACTION_STOP_RECORDING)
        assertEquals(RecordingService.ACTION_OPEN, Notify.ACTION_OPEN_RECORDING)
        assertEquals(MainActivity.ACTION_COMPACT_RECORD, SuramakTileService.ACTION_START_RECORDING)
    }
}
