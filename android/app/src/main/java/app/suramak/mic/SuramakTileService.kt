package app.suramak.mic

import android.Manifest
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.SystemClock
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import android.util.Log
import app.suramak.spike.MainActivity
import app.suramak.spike.R

/**
 * M18.4 — Android Quick Settings tile (`WORKORDER-M18D.md`).
 *
 * Reuses the existing [RecordingService] foreground recording state and intent
 * constants — no second capture path, no second recorder lifecycle:
 * - **Stop** calls [RecordingService.stop] (`ACTION_STOP`), identical to the
 *   notification Stop action and safe while the device is locked or QS is open.
 * - **Start** collapses Quick Settings via [startActivityAndCollapse] into
 *   [MainActivity] (`ACTION_COMPACT_RECORD`), because Android 14+ forbids a
 *   background [TileService] from starting a `microphone` foreground service
 *   directly.
 */
class SuramakTileService : TileService() {

    enum class TilePhase {
        RECORDING,
        IDLE,
        PERMISSION_DENIED,
    }

    /**
     * Enforces a monotonic cooldown between Quick Settings start taps so two
     * taps within one second cannot race into duplicate takes before
     * [RecordingService.isRunning] flips to `true`.
     */
    class TapDebounce(private val minIntervalMs: Long = DUPLICATE_TAP_WINDOW_MS) {
        private var lastAcceptedMs: Long? = null

        @Synchronized
        fun tryAcquire(nowMs: Long): Boolean {
            val prev = lastAcceptedMs
            if (prev != null && (nowMs - prev) in 0L until minIntervalMs) {
                return false
            }
            lastAcceptedMs = nowMs
            return true
        }

        @Synchronized
        fun reset() {
            lastAcceptedMs = null
        }
    }

    override fun onTileAdded() {
        super.onTileAdded()
        Log.i(TAG, "onTileAdded")
        refreshTile()
    }

    override fun onStartListening() {
        super.onStartListening()
        refreshTile()
    }

    override fun onClick() {
        super.onClick()
        if (RecordingService.isRunning()) {
            tapDebounce.reset()
            Log.i(TAG, "onClick: stopping active recording")
            RecordingService.stop(this)
            refreshTile()
            return
        }

        val now = SystemClock.elapsedRealtime()
        if (!tapDebounce.tryAcquire(now)) {
            Log.i(TAG, "onClick: duplicate start tap ignored within ${DUPLICATE_TAP_WINDOW_MS}ms")
            return
        }

        val hasPermission = hasMicPermission()
        Log.i(TAG, "onClick: starting recording flow hasPermission=$hasPermission locked=$isLocked")
        if (isLocked) {
            unlockAndRun { launchRecordActivity() }
        } else {
            launchRecordActivity()
        }
    }

    private fun hasMicPermission(): Boolean =
        checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

    private fun refreshTile() {
        val tile = qsTile ?: return
        val phase = resolveTilePhase(
            hasMicPermission = hasMicPermission(),
            isRecording = RecordingService.isRunning(),
        )
        applyTileState(tile, phase, isLocked)
        Log.i(TAG, "onStartListening phase=${phase.name} state=${tile.state} locked=$isLocked")
    }

    private fun applyTileState(tile: Tile, phase: TilePhase, locked: Boolean) {
        tile.label = getString(R.string.tile_record_label)
        // Android SystemUI suppresses onClick when state == Tile.STATE_UNAVAILABLE.
        // Keeping PERMISSION_DENIED on Tile.STATE_INACTIVE with an explicit
        // permission subtitle keeps the tile tappable so the user is routed to
        // MainActivity's microphone permission / Settings flow without crashing.
        tile.state = when (phase) {
            TilePhase.RECORDING -> Tile.STATE_ACTIVE
            TilePhase.IDLE, TilePhase.PERMISSION_DENIED -> Tile.STATE_INACTIVE
        }
        val subtitleText = when (phase) {
            TilePhase.RECORDING -> getString(R.string.tile_record_subtitle_active)
            TilePhase.PERMISSION_DENIED -> getString(R.string.tile_record_subtitle_permission)
            TilePhase.IDLE -> if (locked) {
                getString(R.string.tile_record_subtitle_unlock)
            } else {
                getString(R.string.tile_record_subtitle_idle)
            }
        }
        tile.subtitle = subtitleText
        if (Build.VERSION.SDK_INT >= 30) {
            tile.contentDescription = "${tile.label}, $subtitleText"
        }
        tile.updateTile()
    }

    private fun launchRecordActivity() {
        val intent = startRecordIntent(this)
        try {
            if (Build.VERSION.SDK_INT >= 34) {
                val pending = PendingIntent.getActivity(
                    this,
                    TILE_START_REQUEST_CODE,
                    intent,
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                )
                startActivityAndCollapse(pending)
            } else {
                @Suppress("DEPRECATION")
                startActivityAndCollapse(intent)
            }
        } catch (t: Throwable) {
            Log.e(TAG, "could not collapse Quick Settings to start recording", t)
        }
    }

    companion object {
        private const val TAG = "SuramakTile"
        private const val TILE_START_REQUEST_CODE = 4302
        const val DUPLICATE_TAP_WINDOW_MS = 1_000L

        /** Single constant table shared with [MainActivity] and [RecordingService]/[app.suramak.transcribe.Notify]. */
        const val ACTION_START_RECORDING = MainActivity.ACTION_COMPACT_RECORD
        const val ACTION_STOP_RECORDING = RecordingService.ACTION_STOP

        private val tapDebounce = TapDebounce()

        fun resolveTilePhase(hasMicPermission: Boolean, isRecording: Boolean): TilePhase = when {
            isRecording -> TilePhase.RECORDING
            !hasMicPermission -> TilePhase.PERMISSION_DENIED
            else -> TilePhase.IDLE
        }

        fun startRecordIntent(context: Context): Intent =
            Intent(context, MainActivity::class.java)
                .setAction(ACTION_START_RECORDING)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)

        fun stopRecordIntent(context: Context): Intent = RecordingService.stopIntent(context)
    }
}
