package app.suramak.transcribe

import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.ParcelFileDescriptor
import android.os.PersistableBundle
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log
import androidx.core.os.BundleCompat
import app.suramak.spike.R
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.io.IOException

/**
 * M13e — the foreground service that hosts transcription jobs.
 *
 * **Why a `JobService` and not a bare started service.** The job survives the
 * Activity, is scheduled by the platform and is the same host M13d proved for
 * downloads. The service promotes itself to the foreground for the duration,
 * so the CPU keeps running with the screen off.
 *
 * **The foreground type is chosen per API level** — `mediaProcessing` from 35
 * (Android 15's type for on-device media work), `dataSync` on 34, no type below
 * 34. The rule lives in Rust (`foreground_type_for_api`, unit-tested) and this
 * class only maps the name to the platform constant; the manifest declares both
 * types, and the permissions are `FOREGROUND_SERVICE_MEDIA_PROCESSING` /
 * `FOREGROUND_SERVICE_DATA_SYNC`.
 *
 * **One inference slot.** The work itself is the M16.1 `QueueDriver` in Rust:
 * the service never runs an engine, it only copies bytes, polls `status()` and
 * paints the notification. Two shared files therefore cannot run two
 * inferences, and the decode goes through the shared M15.2 decoder.
 *
 * **Cancel is a user action; timeout is a system pause.** The notification's
 * Cancel action sets the cooperative token and deletes the copy. `onTimeout`
 * (Android 15's six-hour `dataSync` limit, `Service.onTimeout`) and
 * `onStopJob` instead *pause*: the cooperative token is set, the copied file and
 * the journal entry stay, and the next launch offers to resume — which is the
 * contract the workorder asks for.
 */
class TranscriptionJobService : JobService() {

    /** Set by every system stop path; the worker thread stops at its next poll. */
    @Volatile
    private var stopped = false

    @Volatile
    private var activeParams: JobParameters? = null

    private var worker: Thread? = null
    private var wakeLock: PowerManager.WakeLock? = null

    /**
     * One notification per service instance: a second share while a batch runs
     * gets its own job (and its own progress notification) instead of replacing
     * the running one, which JobScheduler would do for a shared job id.
     */
    private var notificationId = Notify.PROGRESS_ID

    /** `done` at the start of this run, so a second batch does not re-post the
     * completion notification of the first. */
    private var doneBaseline = 0

    /** M22B: this run came from a share intent's voice note. */
    private var voiceNote = false

    /** M22B: the sender the intent provided (null when it did not). */
    private var voiceNoteSender: String? = null

    /** M24C: this run came from an Open Transcribe request. */
    private var openTranscribe = false

    /**
     * M24C: the request id whose `PendingIntent` the reply goes to. Null for a
     * resumed journal job — a process restart loses the caller's reply route,
     * which the docs name as a limit rather than paper over.
     */
    private var openTranscribeReply: String? = null

    /** The run's one reply has been sent (or there was no route). */
    private val replyLock = Any()
    private var openTranscribeReplied = false

    /**
     * M24C: the host key of this run's import. The reply's failure branch
     * matches on it so a stale `last_failed` from an earlier job can never be
     * reported to this caller as its own reason.
     */
    private var openTranscribeKey: String? = null

    /** `jobFinished` exactly once per `onStartJob` that returned true. */
    private val finishLock = Any()
    private var finished = false

    override fun onCreate() {
        super.onCreate()
        TranscribeBridge.init(this)
        Notify.ensureChannels(this)
        notificationId = NEXT_NOTIFICATION_ID.getAndIncrement()
    }

    override fun onStartJob(params: JobParameters): Boolean {
        Notify.ensureChannels(this)
        activeParams = params
        finished = false
        stopped = false

        val language = params.extras.getString(KEY_LANGUAGE) ?: "auto"
        val uris = sharedUris(params)
        val mode = params.extras.getString(KEY_MODE) ?: MODE_IMPORT
        val resume = mode == MODE_RESUME
        val chargingBatch = mode == MODE_CHARGING_BATCH
        val kind = params.extras.getString(KEY_KIND).orEmpty()
        voiceNote = kind == KIND_VOICE_NOTE
        voiceNoteSender = params.extras.getString(KEY_SENDER)?.takeIf { it.isNotEmpty() }
        openTranscribe = kind == KIND_OPEN_TRANSCRIBE
        openTranscribeReply = params.extras.getString(KEY_REPLY)?.takeIf { it.isNotEmpty() }
        openTranscribeReplied = false
        openTranscribeKey = null

        if (chargingBatch) {
            val model = ModelChoice.forJob(this, language) ?: return false
            val queued = TranscribeBridge.chargingBatch(model, language)
            if (!queued.optBoolean("ok", false) || queued.optInt("parts", 0) <= 0) {
                return false
            }
            doneBaseline = TranscribeBridge.status().optInt("done", 0)
            promoteToForeground(getString(R.string.transcribe_starting), 0, 0, null)
            acquireWakeLock()
            worker = Thread({ runJob(emptyList(), model, language) }, "suramak-transcribe-charging")
                .also { it.start() }
            return true
        }

        if (!resume && uris.isEmpty()) {
            // Nothing to import and nothing to resume: a replaced job's echo.
            return false
        }

        val model = ModelChoice.forJob(this, language)
        if (model == null && !resume) {
            Notify.show(
                this,
                Notify.STATUS_ID,
                Notify.status(
                    this,
                    getString(R.string.transcribe_no_model_title),
                    getString(R.string.transcribe_no_model_body),
                ),
            )
            // M24C: the caller is owed an answer even when the job never
            // starts — the model disappeared between the Activity's check and
            // this one.
            replyOpenTranscribe(
                TranscribeBridge.openTranscribeFailure(
                    getString(R.string.transcribe_no_model_body),
                ),
                getString(R.string.transcribe_no_model_body),
            )
            return false
        }

        doneBaseline = TranscribeBridge.status().optInt("done", 0)
        promoteToForeground(getString(R.string.transcribe_starting), 0, 0, null)
        acquireWakeLock()

        worker = Thread({ runJob(uris, model, language) }, "suramak-transcribe").also { it.start() }
        return true
    }

    /** Copies every shared URI, then pumps the queue until it is idle. */
    private fun runJob(uris: List<Uri>, model: String?, language: String) {
        var lastError = ""
        for (uri in uris) {
            if (stopped) return
            if (model == null) {
                lastError = getString(R.string.transcribe_no_model_body)
                break
            }
            if (!importUri(uri, model, language)) {
                lastError = getString(R.string.transcribe_failed_body)
            }
        }
        if (stopped) return
        if (!pumpQueue()) return
        complete(lastError)
    }

    /**
     * Copies one URI into app storage. The read is 64 KiB at a time; the bridge
     * hears about it every [PROGRESS_STEP] bytes (the host coalesces again), so
     * a 500 MB import is a bounded number of JNI calls, not one per read.
     */
    private fun importUri(uri: Uri, model: String, language: String): Boolean {
        val name = ImportSource.displayName(this, uri)
        val mime = ImportSource.mimeOf(this, uri)
        val declared = ImportSource.sizeOf(this, uri)
        val begun = TranscribeBridge.beginImport(
            name,
            mime,
            declared,
            model,
            language,
            kind = when {
                openTranscribe -> KIND_OPEN_TRANSCRIBE
                voiceNote -> KIND_VOICE_NOTE
                else -> "import"
            },
            sender = voiceNoteSender,
        )
        if (!begun.optBoolean("ok", false)) {
            Log.w(TAG, "import refused: ${begun.optString("refused")}")
            Notify.show(
                this,
                Notify.STATUS_ID,
                Notify.status(
                    this,
                    getString(R.string.transcribe_refused_title),
                    begun.optString("refused").ifEmpty { getString(R.string.transcribe_failed_body) },
                ),
            )
            return false
        }
        val key = begun.optString("key")
        if (openTranscribe) openTranscribeKey = key
        val destination = File(begun.optString("media_path"))
        return try {
            val descriptor = contentResolver.openFileDescriptor(uri, "r")
                ?: throw IOException("the picker returned no file descriptor")
            ParcelFileDescriptor.AutoCloseInputStream(descriptor).use { input ->
                FileOutputStream(destination).use { output ->
                    val buffer = ByteArray(COPY_CHUNK)
                    var written = 0L
                    var reported = 0L
                    while (!stopped) {
                        val read = input.read(buffer)
                        if (read <= 0) break
                        output.write(buffer, 0, read)
                        written += read
                        if (written - reported >= PROGRESS_STEP) {
                            reported = written
                            TranscribeBridge.progress(key, written)
                        }
                    }
                    if (stopped) {
                        return false
                    }
                    // The bytes must be on disk before `import_done` verifies
                    // the size: the journal is the recovery contract.
                    output.fd.sync()
                }
            }
            TranscribeBridge.progress(key, destination.length())
            val done = TranscribeBridge.importDone(key)
            if (!done.optBoolean("ok", false)) {
                TranscribeBridge.importFailed(key, done.optString("error"))
                Log.w(TAG, "import failed: ${done.optString("error")}")
                return false
            }
            true
        } catch (t: Throwable) {
            TranscribeBridge.importFailed(key, t.message ?: t.javaClass.simpleName)
            Log.e(TAG, "import of $uri failed", t)
            false
        }
    }

    /** Polls the host, painting the notification, until the queue is idle. */
    private fun pumpQueue(): Boolean {
        var lastPercent = -1
        var lastWaiting = -1
        var lastKey: String? = null
        var lastSignal = ""
        var lastSignalAt = 0L
        while (!stopped) {
            val status = TranscribeBridge.status()
            val running = status.optBoolean("running", false)
            val waiting = status.optInt("waiting", 0)
            val percent = status.optInt("percent", 0)
            val key = status.optString("current_key").ifEmpty { null }
            if (running && (percent != lastPercent || waiting != lastWaiting || key != lastKey)) {
                lastPercent = percent
                lastWaiting = waiting
                lastKey = key
                val title = status.optString("current_title")
                    .ifEmpty { getString(R.string.transcribe_unnamed) }
                val isVoiceNote = voiceNote || status.optString("current_kind") == KIND_VOICE_NOTE
                // The smoke (and a support log) needs the job key the Cancel
                // action would target; it is the host's own key, not a guess.
                if (isVoiceNote && key != null) {
                    Log.i(TAG, "voice-note job key=$key percent=$percent")
                }
                if (isVoiceNote) {
                    Notify.show(
                        this,
                        notificationId,
                        Notify.voiceNoteProgress(
                            this,
                            notificationId,
                            title,
                            TranscribeBridge.progressText(percent, status.optString("current_phase"))
                                .optString("text"),
                            percent,
                            key,
                        ),
                    )
                } else {
                    Notify.show(
                        this,
                        notificationId,
                        Notify.progress(
                            this,
                            getString(R.string.transcribe_progress_title, title),
                            percent,
                            waiting,
                            key,
                        ),
                    )
                }
            }
            if (!running && waiting == 0) {
                return true
            }
            // A job that stops moving must become a NAMED failure, never an
            // endless 0 %. v0.8.1 sat at "Starting… 0 %" forever when the host
            // reported a job in `copying` with no copier: this loop only exits
            // on !running && waiting == 0, so nothing ever surfaced it.
            val signal = "$key:$percent:${status.optString("current_phase")}"
            if (signal != lastSignal) {
                lastSignal = signal
                lastSignalAt = SystemClock.elapsedRealtime()
            } else if (lastSignalAt > 0) {
                val phase = status.optString("current_phase")
                val limit = if (phase == "copying") COPY_STALL_MS else JOB_STALL_MS
                val idleFor = SystemClock.elapsedRealtime() - lastSignalAt
                if (idleFor > limit) {
                    val stalled = key ?: status.optString("current_key")
                    val reason = "the job stopped responding in %s at %d%%".format(phase, percent)
                    Log.w(TAG, "stalled: $reason (key=$stalled, ${idleFor}ms)")
                    if (stalled.isNotEmpty()) TranscribeBridge.importFailed(stalled, reason)
                    return false
                }
            }
            try {
                Thread.sleep(POLL_MS)
            } catch (e: InterruptedException) {
                Thread.currentThread().interrupt()
                return false
            }
        }
        return false
    }

    /** Posts the completion/status notification and ends the job. */
    private fun complete(lastError: String) {
        val status = TranscribeBridge.status()
        val last = status.optJSONObject("last")
        val done = status.optInt("done", 0)
        val failed = status.optInt("failed", 0)
        val lastKind = last?.optString("kind").orEmpty()
        // A finished voice note gets its own id: `notificationId` is the
        // foreground notification, and `stopForeground(REMOVE)` below would
        // take a notification posted on that same id with it.
        val readyId = notificationId + 10_000
        if (last != null && done > doneBaseline) {
            if (lastKind == KIND_VOICE_NOTE) {
                val id = last.optString("transcript_id")
                val sender = last.optString("sender").ifEmpty { voiceNoteSender }
                val content = TranscribeBridge.voiceNote(id, 0, sender)
                if (content.optBoolean("ok", false)) {
                    Notify.show(
                        this,
                        readyId,
                        Notify.voiceNoteReady(this, readyId, id, content, copied = false),
                    )
                } else {
                    // The row is saved; only its notification model failed.
                    // Say exactly that instead of pretending the job failed.
                    Notify.show(
                        this,
                        Notify.STATUS_ID,
                        Notify.status(
                            this,
                            getString(R.string.transcribe_done_title),
                            content.optString("error")
                                .ifEmpty { getString(R.string.transcribe_done_body, last.optString("title"), last.optInt("segments", 0)) },
                        ),
                    )
                }
            } else {
                Notify.show(
                    this,
                    Notify.STATUS_ID,
                    Notify.completed(
                        this,
                        last.optString("title"),
                        last.optInt("segments", 0),
                        last.optString("transcript_id"),
                    ),
                )
            }
            if (lastKind == KIND_OPEN_TRANSCRIBE) {
                // M24C: the caller has been waiting since it sent the intent.
                // The notification above is the fallback, not a substitute.
                replyOpenTranscribe(
                    TranscribeBridge.openTranscribeResult(last.optString("transcript_id")),
                    getString(R.string.transcribe_failed_body),
                )
            }
        } else if (failed > 0 || lastError.isNotEmpty()) {
            val message = status.optString("message").ifEmpty { lastError }
            val failure = status.optJSONObject("last_failed")
            val reason = failure?.optString("reason").orEmpty().ifEmpty { message }
                .ifEmpty { getString(R.string.transcribe_failed_body) }
            if (failure != null && failure.optString("kind") == KIND_VOICE_NOTE) {
                Notify.show(
                    this,
                    readyId,
                    Notify.voiceNoteFailed(
                        this,
                        readyId,
                        getString(R.string.transcribe_failed_title),
                        reason,
                        failure.optString("key"),
                        failure.optString("sender").ifEmpty { voiceNoteSender },
                    ),
                )
            } else {
                Notify.show(
                    this,
                    Notify.STATUS_ID,
                    Notify.status(
                        this,
                        getString(R.string.transcribe_failed_title),
                        reason,
                    ),
                )
            }
            if (openTranscribe && failure != null && failure.optString("key") == openTranscribeKey) {
                // M24C: the queue's own sentence for *this* job, not a stale
                // failure from an earlier run.
                replyOpenTranscribe(
                    TranscribeBridge.openTranscribeFailure(reason),
                    getString(R.string.transcribe_failed_body),
                )
            }
        } else if (status.optInt("cancelled", 0) > 0) {
            Notify.show(
                this,
                Notify.STATUS_ID,
                Notify.status(
                    this,
                    getString(R.string.transcribe_cancelled_title),
                    getString(R.string.transcribe_cancelled_body),
                ),
            )
            if (openTranscribe) {
                replyOpenTranscribe(
                    TranscribeBridge.openTranscribeFailure(
                        getString(R.string.transcribe_open_transcribe_cancelled),
                    ),
                    getString(R.string.transcribe_cancelled_body),
                )
            }
        }
        // M24C: a caller is answered exactly once, whatever the branches above
        // matched. This is the belt for a run that ended without a transcript
        // and without a named failure — waiting forever is the one outcome the
        // contract does not allow.
        if (openTranscribe) {
            replyOpenTranscribe(
                TranscribeBridge.openTranscribeFailure(
                    lastError.ifEmpty { status.optString("message") }
                        .ifEmpty { getString(R.string.transcribe_failed_body) },
                ),
                getString(R.string.transcribe_failed_body),
            )
        }
        stopForeground(STOP_FOREGROUND_REMOVE)
        releaseWakeLock()
        val params = activeParams
        if (params != null) {
            finishJob(params, retry = false)
        }
    }

    /**
     * M24C — sends this run's one Open Transcribe reply.
     *
     * `payload` is a host-built `{ok, action, extras}`; a payload the host
     * refused (an empty transcript, a row that could not be read) becomes a
     * failure reply carrying the host's own sentence, so a caller is never
     * left without an answer and never receives a blank "success".
     *
     * A run with no request id (a journal job resumed after a restart) and a
     * `PendingIntent` the caller has cancelled both end in a log line: the
     * transcript is already in the library and the notification is the
     * documented fallback. Nothing here throws.
     */
    private fun replyOpenTranscribe(payload: JSONObject, fallbackReason: String) {
        val token = openTranscribeReply
        synchronized(replyLock) {
            if (openTranscribeReplied) return
            openTranscribeReplied = true
        }
        if (token == null) {
            Log.i(TAG, "open transcribe: no reply route for this run (resumed or restarted)")
            return
        }
        val reply = OpenTranscribe.take(token)
        if (reply == null) {
            Log.w(TAG, "open transcribe: the caller's PendingIntent is gone; the notification stands")
            return
        }
        var out = payload
        if (!out.optBoolean("ok", false)) {
            Log.w(TAG, "open transcribe: the reply payload was refused — ${out.optString("reason")}")
            out = TranscribeBridge.openTranscribeFailure(
                out.optString("reason").ifEmpty { fallbackReason },
            )
        }
        if (!out.optBoolean("ok", false)) {
            Log.w(TAG, "open transcribe: no reply could be built; the notification stands")
            return
        }
        val delivered = OpenTranscribe.send(this, reply, out)
        Log.i(TAG, if (delivered) "open transcribe: replied" else "open transcribe: the reply was not delivered")
    }

    // --- lifecycle ----------------------------------------------------------

    /**
     * The system is stopping the job (quota, constraints, app removed). The
     * copy and the journal survive, so this is a pause, not a cancel.
     */
    override fun onStopJob(params: JobParameters): Boolean {
        stopped = true
        TranscribeBridge.pauseAll()
        worker?.interrupt()
        stopForeground(STOP_FOREGROUND_REMOVE)
        releaseWakeLock()
        Notify.show(
            this,
            Notify.STATUS_ID,
            Notify.status(
                this,
                getString(R.string.transcribe_paused_title),
                getString(R.string.transcribe_paused_body),
            ),
        )
        // M24C: the caller cannot wait across a system pause. Answer now with
        // the honest sentence; the copy is kept and resume is offered later.
        replyOpenTranscribe(
            TranscribeBridge.openTranscribeFailure(
                getString(R.string.transcribe_open_transcribe_paused),
            ),
            getString(R.string.transcribe_paused_body),
        )
        finishJob(params, retry = false)
        return false
    }

    /**
     * Android 15's foreground-service limit. `Service.onTimeout` is the only
     * hook for it (`JobService` has none — verified against `android-35`), and
     * the contract is the pause contract: stop cleanly, keep the copy, let the
     * next launch offer resume.
     */
    override fun onTimeout(startId: Int) {
        stopped = true
        TranscribeBridge.pauseAll()
        worker?.interrupt()
        stopForeground(STOP_FOREGROUND_REMOVE)
        releaseWakeLock()
        Notify.show(
            this,
            Notify.STATUS_ID,
            Notify.status(
                this,
                getString(R.string.transcribe_paused_title),
                getString(R.string.transcribe_timed_out_body),
            ),
        )
        replyOpenTranscribe(
            TranscribeBridge.openTranscribeFailure(
                getString(R.string.transcribe_open_transcribe_paused),
            ),
            getString(R.string.transcribe_timed_out_body),
        )
        val params = activeParams
        if (params != null) {
            finishJob(params, retry = false)
        }
    }

    override fun onDestroy() {
        stopped = true
        if (activeParams != null) {
            // Destroyed mid-job (the process is going away): pause so the next
            // launch can resume rather than losing the copy's state.
            TranscribeBridge.pauseAll()
        }
        releaseWakeLock()
        stopForeground(STOP_FOREGROUND_REMOVE)
        super.onDestroy()
    }

    private fun finishJob(params: JobParameters, retry: Boolean) {
        synchronized(finishLock) {
            if (finished) return
            finished = true
            activeParams = null
            jobFinished(params, retry)
        }
    }

    // --- foreground + wake lock ---------------------------------------------

    private fun promoteToForeground(title: String, percent: Int, waiting: Int, key: String?) {
        val notification = if (voiceNote) {
            Notify.voiceNoteProgress(
                this,
                notificationId,
                getString(R.string.transcribe_unnamed),
                TranscribeBridge.progressText(percent, "").optString("text"),
                percent,
                key,
            )
        } else {
            Notify.progress(this, title, percent, waiting, key)
        }
        val api = Build.VERSION.SDK_INT
        try {
            if (api >= 34) {
                startForeground(notificationId, notification, foregroundType(api))
            } else {
                // Below 34 there is no type to declare: the pre-Android-14 shape.
                startForeground(notificationId, notification)
            }
        } catch (t: Throwable) {
            // A refused promotion must not lose the job: it still runs, and the
            // notification is posted normally.
            Log.w(TAG, "could not promote the job to a foreground service", t)
            Notify.show(this, notificationId, notification)
        }
    }

    /**
     * The API → `ServiceInfo` mapping. The *selection* is Rust's
     * (`foreground_type_for_api`, unit-tested there); this is the compile-time
     * half that turns the name into the platform constant.
     */
    private fun foregroundType(api: Int): Int {
        val reply = TranscribeBridge.foregroundType(api)
        return when (reply.optString("type")) {
            "mediaProcessing" -> ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROCESSING
            "dataSync" -> ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
            else -> 0
        }
    }

    private fun acquireWakeLock() {
        if (wakeLock != null) return
        val power = getSystemService(PowerManager::class.java) ?: return
        wakeLock = power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, WAKE_TAG).apply {
            setReferenceCounted(false)
            acquire(MAX_WAKE_MS)
        }
    }

    private fun releaseWakeLock() {
        wakeLock?.let { lock ->
            if (lock.isHeld) lock.release()
        }
        wakeLock = null
    }

    private fun sharedUris(params: JobParameters): List<Uri> {
        val bundle: Bundle = params.transientExtras ?: return emptyList()
        return BundleCompat.getParcelableArrayList(bundle, KEY_URIS, Uri::class.java)
            ?: emptyList()
    }

    companion object {
        private const val TAG = "SuramakTranscribe"
        /** Distinct job ids: JobScheduler replaces a job with the same id. */
        private val NEXT_JOB_ID = java.util.concurrent.atomic.AtomicInteger(4200)
        /** Fixed job id for charging-only batch transcription (outside NEXT_JOB_ID). */
        private const val CHARGING_BATCH_JOB_ID = 4199
        private val NEXT_NOTIFICATION_ID = java.util.concurrent.atomic.AtomicInteger(4201)
        private const val KEY_URIS = "uris"
        private const val KEY_LANGUAGE = "language"
        private const val KEY_MODE = "mode"
        private const val KEY_KIND = "kind"
        private const val KEY_SENDER = "sender"
        /** M24C: the Open Transcribe request id whose reply this run owes. */
        private const val KEY_REPLY = "reply"
        private const val MODE_IMPORT = "import"
        private const val MODE_RESUME = "resume"
        private const val MODE_CHARGING_BATCH = "charging_batch"
        /** M22B: this job came from a share intent's voice note. */
        const val KIND_VOICE_NOTE = "voice_note"
        /** M24C: this job came from an Open Transcribe request. */
        const val KIND_OPEN_TRANSCRIBE = OpenTranscribe.KIND
        private const val COPY_CHUNK = 64 * 1024
        private const val PROGRESS_STEP = 256 * 1024L
        private const val POLL_MS = 300L
        /** A copy that shows no byte progress this long is dead, not slow. */
        private const val COPY_STALL_MS = 120_000L
        /** Any other phase frozen this long is a stall, not a long segment. */
        private const val JOB_STALL_MS = 600_000L
        private const val WAKE_TAG = "suramak:transcribe"
        private const val MAX_WAKE_MS = 6 * 60 * 60 * 1000L

        /**
         * Schedules the one transcription job for these URIs. The URIs travel in
         * the **transient** extras: a `content://` grant is not persistable
         * state, and serializing it into a `PersistableBundle` would survive a
         * reboot without the grant. The service copies immediately, which is
         * what makes that safe.
         */
        fun enqueue(
            context: Context,
            uris: List<Uri>,
            language: String = "auto",
            kind: String = "import",
            sender: String? = null,
            reply: String? = null,
        ): Boolean {
            if (uris.isEmpty()) return false
            val transient = Bundle().apply {
                putParcelableArrayList(KEY_URIS, ArrayList(uris))
            }
            val extras = PersistableBundle().apply {
                putString(KEY_MODE, MODE_IMPORT)
                putString(KEY_LANGUAGE, language)
                putString(KEY_KIND, kind)
                putString(KEY_SENDER, sender)
                putString(KEY_REPLY, reply)
            }
            val job = request(context, transient, extras) ?: return false
            val scheduler = context.getSystemService(JobScheduler::class.java) ?: return false
            return scheduler.schedule(job) == JobScheduler.RESULT_SUCCESS
        }

        /**
         * The job request, built exactly as [enqueue] sends it — and `null` when
         * the platform rejects it.
         *
         * Split out so a dry run can exercise the same `build()` without
         * scheduling anything: `build()` is where `JobInfo.enforceValidity`
         * throws, and that throw reached the UI thread in v0.8.0.
         */
        private fun request(
            context: Context,
            transient: Bundle,
            extras: PersistableBundle,
        ): JobInfo? {
            val builder = JobInfo.Builder(
                NEXT_JOB_ID.getAndIncrement(),
                ComponentName(context, TranscriptionJobService::class.java),
            )
                .setTransientExtras(transient)
                .setExtras(extras)
            // A share must start now, not at the next scheduler batch. The two
            // ways to ask for that are MUTUALLY EXCLUSIVE, and the platform
            // enforces it at build() with an unchecked exception:
            // "An expedited job cannot have a deadline" (JobInfo.enforceValidity).
            //
            // v0.8.0 set both whenever SDK_INT >= 31, so every import, recording
            // and resume on Android 12+ threw IllegalArgumentException on the
            // main thread and took the app down (the owner's report: import a
            // WAV -> crash, record then leave -> crash, resume -> crash). CI
            // never saw it because the share flow that calls this is skipped
            // when no model is installed.
            if (Build.VERSION.SDK_INT >= 31) {
                builder.setExpedited(true)
            } else {
                builder.setOverrideDeadline(0)
            }
            // A scheduler refusal must be a named failure, never a crash in the
            // picker callback: `build()` validates the request and can throw.
            return try {
                builder.build()
            } catch (error: IllegalArgumentException) {
                Log.w(TAG, "job: the platform rejected the request — ${error.message}")
                null
            }
        }

        /**
         * Builds one request and throws it away: the CI smoke calls this on the
         * emulator so a request the platform rejects fails a build instead of a
         * phone. Returns `"ok"` or the rejection, and never schedules anything.
         */
        fun validateRequest(context: Context): String {
            val transient = Bundle().apply {
                putParcelableArrayList(KEY_URIS, arrayListOf(Uri.parse("file:///dev/null")))
            }
            val extras = PersistableBundle().apply {
                putString(KEY_MODE, MODE_IMPORT)
                putString(KEY_LANGUAGE, "auto")
                putString(KEY_KIND, "debug")
            }
            return if (request(context, transient, extras) != null) "ok" else "rejected"
        }

        /**
         * Schedules a pump with no URIs: the launch-time prompt already resumed
         * the journaled jobs in the host, and the service is what makes them
         * foreground work with a wake lock.
         */
        /**
         * M13g1 Quit: unschedule every job this app owns and stop the service
         * instance. Called after the Rust host paused the work and before the
         * process exits, so the platform cannot restart a job on the way down.
         */
        fun shutdown(context: Context) {
            try {
                context.getSystemService(JobScheduler::class.java)?.cancelAll()
            } catch (t: Throwable) {
                Log.w(TAG, "the scheduler could not be cleared", t)
            }
            context.stopService(Intent(context, TranscriptionJobService::class.java))
        }

        fun resumePending(context: Context): Boolean {
            val extras = PersistableBundle().apply {
                putString(KEY_MODE, MODE_RESUME)
                putString(KEY_LANGUAGE, "auto")
            }
            // The same request rule as `enqueue`: expedited XOR deadline. This
            // second copy of the bug is what crashed record-then-leave and
            // resume on API 31+ — the two paths the owner reported.
            val job = request(context, Bundle(), extras) ?: return false
            val scheduler = context.getSystemService(JobScheduler::class.java) ?: return false
            return scheduler.schedule(job) == JobScheduler.RESULT_SUCCESS
        }

        /**
         * M28 follow-up: builds the charging-only batch job request.
         * Never sets `setExpedited` or `setOverrideDeadline`, which are mutually
         * exclusive with charging constraints on API 31+.
         */
        private fun chargingBatchRequest(context: Context, language: String): JobInfo? {
            val extras = PersistableBundle().apply {
                putString(KEY_MODE, MODE_CHARGING_BATCH)
                putString(KEY_LANGUAGE, language)
            }
            val builder = JobInfo.Builder(
                CHARGING_BATCH_JOB_ID,
                ComponentName(context, TranscriptionJobService::class.java),
            )
                .setRequiresCharging(true)
                .setRequiresBatteryNotLow(true)
                .setPersisted(false)
                .setExtras(extras)
            return try {
                builder.build()
            } catch (error: IllegalArgumentException) {
                Log.w(TAG, "charging batch job rejected — ${error.message}")
                null
            }
        }

        /** Dry-run validator for the charging batch request (mirrors [validateRequest]). */
        fun validateChargingBatchRequest(context: Context): String =
            if (chargingBatchRequest(context, "auto") != null) "ok" else "rejected"

        fun scheduleChargingBatch(context: Context, language: String = "auto"): Boolean {
            val job = chargingBatchRequest(context, language) ?: return false
            val scheduler = context.getSystemService(JobScheduler::class.java) ?: return false
            return scheduler.schedule(job) == JobScheduler.RESULT_SUCCESS
        }

        fun cancelChargingBatch(context: Context) {
            try {
                context.getSystemService(JobScheduler::class.java)?.cancel(CHARGING_BATCH_JOB_ID)
            } catch (t: Throwable) {
                Log.w(TAG, "could not cancel charging batch job", t)
            }
        }

        /** Reconciles the scheduled charging job with settings, model availability, and pending rows. */
        fun syncChargingBatch(context: Context) {
            TranscribeBridge.init(context)
            val plan = TranscribeBridge.chargingBatchPlan()
            if (plan.optBoolean("schedule", false)) {
                val language = plan.optString("language").ifEmpty { "auto" }
                if (ModelChoice.forJob(context, language) != null) {
                    scheduleChargingBatch(context, language)
                } else {
                    cancelChargingBatch(context)
                }
            } else {
                cancelChargingBatch(context)
            }
        }
    }
}
