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

/** The notifications about sessions. Rust decides what they say, and when they're over. A tap isn't enough for that. */
class Notices(private val context: Context) {
    private val shown = NotificationManagerCompat.from(context)

    /** What's there. */
    private val kinds = mutableMapOf<String, NoticeKind>()

    init {
        // If Android has ended the app, they still are.
        for (old in shown.activeNotifications.filter { it.id == ID }) {
            kinds[old.tag] = NoticeKind.entries.find { it.channel == old.notification.channelId } ?: continue
        }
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
                        NoticeKind.Asks -> "It waits until you allow or deny something."
                        NoticeKind.Failed -> "Something has gone wrong."
                        NoticeKind.Done -> "You haven't seen its answer yet."
                    }
                NotificationChannelCompat.Builder(kind.channel, importance)
                    .setName(kind.words)
                    .setDescription(about)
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

    @Synchronized
    @SuppressLint("MissingPermission") // `areNotificationsEnabled` is the same question.
    fun show(notice: Notice) {
        // The user can also switch off one kind of them. Then there would only be an empty bundle.
        val channel = shown.getNotificationChannelCompat(notice.kind.channel)
        val isOff = channel?.importance == NotificationManagerCompat.IMPORTANCE_NONE
        if (isOff || !shown.areNotificationsEnabled()) return
        kinds[tag(notice.session)] = notice.kind
        shown.notify(tag(notice.session), ID, build(notice))
        shown.notify(BUNDLE, bundle())
    }

    fun remove(session: SessionKey) {
        shown.cancel(tag(session), ID)
        forget(session)
    }

    /** It's gone. The bundle only goes after the last one, because Android removes everything in it, too. */
    @Synchronized
    @SuppressLint("MissingPermission") // It's there already.
    fun forget(session: SessionKey) {
        kinds -= tag(session)
        if (kinds.isEmpty()) return shown.cancel(BUNDLE)
        // The user can have swiped it away with all that was in it.
        if (shown.activeNotifications.any { it.id == BUNDLE }) shown.notify(BUNDLE, bundle())
    }

    /**
     * From two on, Android shows them as one. It also does that by itself, but then only the first one rings on
     * Android 16, and a tap leads to where somebody was the last time. This one leads to the list, where all of them
     * are. Its time begins again with each new one, because it takes all of them along when it goes.
     */
    private fun bundle(): Notification {
        val list = Intent(context, MainActivity::class.java).setAction(ALL)
        val kind = kinds.values.min()
        return NotificationCompat.Builder(context, kind.channel)
            .setSmallIcon(R.drawable.notice)
            .setColor(context.getColor(R.color.brand))
            .setContentTitle(kind.words)
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .setPublicVersion(outside(kind).build())
            .setGroup(GROUP)
            .setGroupSummary(true)
            .setSilent(true)
            .setTimeoutAfter(LONGEST)
            .setContentIntent(PendingIntent.getActivity(context, 0, list, PendingIntent.FLAG_IMMUTABLE))
            .build()
    }

    /** What an agent does is nobody else's business. So a locked phone only says that much. */
    private fun outside(kind: NoticeKind) =
        NotificationCompat.Builder(context, kind.channel)
            .setSmallIcon(R.drawable.notice)
            .setColor(context.getColor(R.color.brand))
            .setContentTitle(kind.words)

    private fun build(notice: Notice): Notification {
        val outside = outside(notice.kind).setWhen(notice.at).setShowWhen(true).build()
        return NotificationCompat.Builder(context, notice.kind.channel)
            .setSmallIcon(R.drawable.notice)
            .setColor(context.getColor(R.color.brand))
            .setContentTitle(notice.title)
            .setContentText(notice.text.lineSequence().first())
            .setStyle(NotificationCompat.BigTextStyle().bigText(notice.text))
            .setSubText(notice.place)
            .setWhen(notice.at)
            .setShowWhen(true)
            .setSilent(!notice.rings)
            .setGroup(GROUP)
            .setTimeoutAfter(LONGEST)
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
        private const val BUNDLE = 4
        private const val GROUP = "sessions"

        /** Without this, newer versions of Android remove them after three days. In milliseconds. */
        private const val LONGEST = 14L * 24 * 60 * 60 * 1_000

        /** The action of an intent that leads to all of them. */
        const val ALL = "all"

        private fun tag(session: SessionKey) = "${session.host} ${session.session}"
    }
}

val NoticeKind.channel: String
    get() = name.lowercase()

private val NoticeKind.words: String
    get() =
        when (this) {
            NoticeKind.Asks -> "An agent needs your answer"
            NoticeKind.Failed -> "An agent couldn't go on"
            NoticeKind.Done -> "An agent is done"
        }

/** The address makes a difference for Android: without it, all sessions would share one intent. */
private fun Intent.about(session: SessionKey): Intent =
    setData(Uri.Builder().scheme(SCHEME).authority(session.host).appendPath(session.session).build())

/** The session that an intent is about. */
fun sessionOf(intent: Intent): SessionKey? {
    val about = intent.data?.takeIf { it.scheme == SCHEME } ?: return null
    return SessionKey(about.authority ?: return null, about.lastPathSegment ?: return null)
}

private const val SCHEME = "session"
