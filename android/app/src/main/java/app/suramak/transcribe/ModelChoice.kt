package app.suramak.transcribe

import android.content.Context
import app.suramak.models.ModelsBridge

/**
 * M13e — which installed model a shared file or recording transcribes with.
 *
 * Delegated to Rust (`ModelHost::choose_for_job`) so model filenames, expected
 * byte sizes, user settings (`settings.toml`), and device-tier rules have one
 * single source of truth across platforms.
 */
object ModelChoice {

    /**
     * The verified installed model for the next job, or `null` when none is
     * installed (the caller posts "download a model first" instead of starting
     * a doomed job).
     */
    fun forJob(context: Context, language: String): String? {
        val reply = ModelsBridge.chooseForJob(context, language)
        if (!reply.optBoolean("ok", false)) return null
        val model = reply.optString("model")
        return model.takeIf { it.isNotEmpty() && it != "null" }
    }
}
