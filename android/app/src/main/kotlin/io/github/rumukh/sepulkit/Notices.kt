package io.github.rumukh.sepulkit

import android.annotation.SuppressLint
import android.app.Notification
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.core.app.NotificationChannelCompat
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat

/** The notifications about sessions. Rust decides what they say, and when they're over. */
class Notices(private val context: Context) {
    private val shown = NotificationManagerCompat.from(context)

    init {
        // The user can choose a sound for each of them in the settings of Android.
        val channels =
            NoticeKind.entries.map { kind ->
                val importance =
                    when (kind) {
                        NoticeKind.Asks -> NotificationManagerCompat.IMPORTANCE_HIGH
                        NoticeKind.Failed,
                        NoticeKind.Done -> NotificationManagerCompat.IMPORTANCE_DEFAULT
                    }
                val about =
                    when (kind) {
                        NoticeKind.Asks -> "An agent needs your answer" to "It waits until you allow or deny something."
                        NoticeKind.Failed -> "An agent couldn't go on" to "Something has gone wrong."
                        NoticeKind.Done -> "An agent is done" to "You haven't seen its answer yet."
                    }
                NotificationChannelCompat.Builder(kind.channel, importance)
                    .setName(about.first)
                    .setDescription(about.second)
                    .setVibrationEnabled(true)
                    .build()
            }
        val connection =
            NotificationChannelCompat.Builder(CONNECTION, NotificationManagerCompat.IMPORTANCE_LOW)
                .setName("Connection")
                .setDescription("Android wants the app to show this while it listens. You can turn it off.")
                .setShowBadge(false)
                .build()
        val app =
            NotificationChannelCompat.Builder(APP, NotificationManagerCompat.IMPORTANCE_LOW)
                .setName("This app")
                .setDescription("It has another version now, because you wanted that.")
                .setShowBadge(false)
                .build()
        shown.createNotificationChannelsCompat(channels + connection + app)
    }

    /** An update ends the app, so this leads back into it. */
    @SuppressLint("MissingPermission")
    fun showUpdate(version: String) {
        if (!shown.areNotificationsEnabled()) return
        val open = Intent(context, MainActivity::class.java)
        val notification =
            NotificationCompat.Builder(context, APP)
                .setSmallIcon(R.drawable.notice)
                .setColor(context.getColor(R.color.brand))
                .setContentTitle("This is version $version now")
                .setContentText("Tap here to go on.")
                .setAutoCancel(true)
                .setContentIntent(PendingIntent.getActivity(context, 0, open, PendingIntent.FLAG_IMMUTABLE))
                .build()
        shown.notify(UPDATE, notification)
    }

    fun removeUpdate() = shown.cancel(UPDATE)

    @SuppressLint("MissingPermission") // `areNotificationsEnabled` is the same question.
    fun show(notice: Notice) {
        if (shown.areNotificationsEnabled()) {
            shown.notify(tag(notice.session), ID, build(notice))
        }
    }

    fun remove(session: SessionKey) = shown.cancel(tag(session), ID)

    private fun build(notice: Notice): Notification {
        val channel = notice.kind.channel
        val hidden =
            when (notice.kind) {
                NoticeKind.Asks -> "An agent needs your answer"
                NoticeKind.Failed -> "An agent couldn't go on"
                NoticeKind.Done -> "An agent is done"
            }
        // What an agent does is nobody else's business. So a locked phone only says that much.
        val outside =
            NotificationCompat.Builder(context, channel)
                .setSmallIcon(R.drawable.notice)
                .setColor(context.getColor(R.color.brand))
                .setContentTitle(hidden)
                .setWhen(notice.at)
                .setShowWhen(true)
                .build()
        return NotificationCompat.Builder(context, channel)
            .setSmallIcon(R.drawable.notice)
            .setColor(context.getColor(R.color.brand))
            .setContentTitle(notice.title)
            .setContentText(notice.text.lineSequence().first())
            .setStyle(NotificationCompat.BigTextStyle().bigText(notice.text))
            .setSubText(notice.place)
            .setWhen(notice.at)
            .setShowWhen(true)
            .setSilent(!notice.rings)
            .setAutoCancel(true)
            .setCategory(
                when (notice.kind) {
                    NoticeKind.Asks -> NotificationCompat.CATEGORY_REMINDER
                    NoticeKind.Failed -> NotificationCompat.CATEGORY_ERROR
                    NoticeKind.Done -> NotificationCompat.CATEGORY_STATUS
                }
            )
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .setPublicVersion(outside)
            .setContentIntent(open(notice.session))
            .setDeleteIntent(putAway(notice.session))
            .build()
    }

    private fun open(session: SessionKey): PendingIntent {
        val intent = Intent(context, MainActivity::class.java).about(session)
        return PendingIntent.getActivity(context, 0, intent, PendingIntent.FLAG_IMMUTABLE)
    }

    private fun putAway(session: SessionKey): PendingIntent {
        val intent = Intent(context, WakeUp::class.java).setAction(WakeUp.PUT_AWAY).about(session)
        return PendingIntent.getBroadcast(context, 0, intent, PendingIntent.FLAG_IMMUTABLE)
    }

    companion object {
        const val CONNECTION = "connection"
        private const val APP = "app"
        private const val ID = 2
        private const val UPDATE = 3

        private fun tag(session: SessionKey) = "${session.host} ${session.session}"
    }
}

val NoticeKind.channel: String
    get() = name.lowercase()

/** The address makes a difference for Android: without it, all sessions would share one intent. */
private fun Intent.about(session: SessionKey): Intent =
    setData(Uri.Builder().scheme(SCHEME).authority(session.host).appendPath(session.session).build())

/** The session that an intent is about. */
fun sessionOf(intent: Intent): SessionKey? {
    val about = intent.data?.takeIf { it.scheme == SCHEME } ?: return null
    return SessionKey(about.authority ?: return null, about.lastPathSegment ?: return null)
}

private const val SCHEME = "session"
