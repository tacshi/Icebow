package dev.icebow.app.notices;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.drawable.Icon;
import android.os.Build;
import android.util.Log;

/**
 * Posts Android notifications for both remote FCM pushes and local interactive prompts,
 * with tap-to-open extras compatible with NSH's {@code ForeignNotificationHandler} and
 * inline "Allow once" / "Deny" actions routed to {@link NoticeActionReceiver}.
 */
public final class NoticePoster {
    private static final String TAG = "IcebowNotices";
    public static final String CHANNEL_ID = "dev.icebow.app.notices";
    private static final String CHANNEL_NAME = "Icebow";
    private static final int NOTIFY_ID = 1001;
    private static final String ALLOW_LABEL = "Allow once";
    private static final String DENY_LABEL = "Deny";

    private NoticePoster() {}

    static void ensureChannel(Context context, NotificationManager nm) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
            return;
        }
        if (nm.getNotificationChannel(CHANNEL_ID) != null) {
            return;
        }
        NotificationChannel channel =
                new NotificationChannel(CHANNEL_ID, CHANNEL_NAME, NotificationManager.IMPORTANCE_HIGH);
        channel.setDescription("Session updates, approval requests, and remote alerts.");
        channel.enableVibration(true);
        channel.setShowBadge(true);
        nm.createNotificationChannel(channel);
    }

    private static boolean canPost(Context context, NotificationManager nm) {
        if (Build.VERSION.SDK_INT >= 33) {
            if (context.checkSelfPermission("android.permission.POST_NOTIFICATIONS")
                    != PackageManager.PERMISSION_GRANTED) {
                return false;
            }
        }
        return nm != null && nm.areNotificationsEnabled();
    }

    private static int smallIconRes(Context context) {
        int stat = context.getResources().getIdentifier("ic_stat_icebow", "drawable", context.getPackageName());
        if (stat != 0) {
            return stat;
        }
        int appIcon = context.getApplicationInfo().icon;
        return appIcon != 0 ? appIcon : android.R.drawable.ic_dialog_info;
    }

    private static Intent launchIntent(Context context) {
        Intent intent = new Intent();
        intent.setClassName(context.getPackageName(), "com.longbridge.nsh.AppActivity");
        intent.setAction(Intent.ACTION_MAIN);
        intent.addCategory(Intent.CATEGORY_LAUNCHER);
        intent.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_NEW_TASK);
        return intent;
    }

    private static int requestCode(String seed) {
        return seed != null ? seed.hashCode() : 0;
    }

    private static Notification.Action buildAction(
            Context context,
            String label,
            String kind,
            String hostOrHome,
            String session,
            String request,
            String allow,
            String deny,
            String choice,
            String verified,
            String tag) {
        Intent intent = new Intent(context, NoticeActionReceiver.class);
        intent.setPackage(context.getPackageName());
        intent.setAction(NoticeActionReceiver.ACTION_CHOOSE);
        intent.putExtra("kind", kind);
        intent.putExtra("host_or_home", hostOrHome);
        intent.putExtra("session", session);
        intent.putExtra("request", request);
        intent.putExtra("allow", allow);
        intent.putExtra("deny", deny);
        intent.putExtra("choice", choice);
        intent.putExtra("verified", verified);
        intent.putExtra("tag", tag);
        intent.putExtra("notify_id", NOTIFY_ID);
        int flags = PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE;
        int code = requestCode(tag + ":" + request + ":" + choice);
        PendingIntent pi = PendingIntent.getBroadcast(context, code, intent, flags);
        return new Notification.Action.Builder((Icon) null, label, pi).build();
    }

    public static void postPush(
            Context context,
            String tag,
            String threadId,
            String title,
            String body,
            String opens,
            String host,
            String session,
            String request,
            String allow,
            String deny,
            String verified) {
        NotificationManager nm = (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        if (!canPost(context, nm)) {
            Log.w(TAG, "skipping push notification: notifications disabled or POST_NOTIFICATIONS denied");
            return;
        }
        ensureChannel(context, nm);

        String effectiveTag = (tag != null && !tag.isEmpty()) ? tag : ("push:" + System.currentTimeMillis());
        Intent open = launchIntent(context);
        if (opens != null && !opens.isEmpty()) {
            open.putExtra("opens", opens);
        }
        if (host != null && !host.isEmpty()) {
            open.putExtra("host", host);
        }
        if (session != null && !session.isEmpty()) {
            open.putExtra("session", session);
        }
        int piFlags = PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE;
        PendingIntent contentIntent = PendingIntent.getActivity(context, requestCode(effectiveTag), open, piFlags);

        Notification.Builder builder = new Notification.Builder(context, CHANNEL_ID)
                .setSmallIcon(smallIconRes(context))
                .setContentTitle(title != null && !title.isEmpty() ? title : "Icebow")
                .setContentText(body != null && !body.isEmpty() ? body : "A session has news.")
                .setStyle(new Notification.BigTextStyle()
                        .bigText(body != null && !body.isEmpty() ? body : "A session has news."))
                .setAutoCancel(true)
                .setCategory(Notification.CATEGORY_MESSAGE)
                .setContentIntent(contentIntent);

        if (threadId != null && !threadId.isEmpty()) {
            builder.setGroup(threadId);
        }

        if (host != null
                && !host.isEmpty()
                && session != null
                && !session.isEmpty()
                && request != null
                && !request.isEmpty()
                && allow != null
                && !allow.isEmpty()
                && deny != null
                && !deny.isEmpty()
                && verified != null
                && !verified.isEmpty()) {
            builder.addAction(buildAction(
                    context, ALLOW_LABEL, "push", host, session, request, allow, deny, allow, verified, effectiveTag));
            builder.addAction(buildAction(
                    context, DENY_LABEL, "push", host, session, request, allow, deny, deny, verified, effectiveTag));
        }

        nm.notify(effectiveTag, NOTIFY_ID, builder.build());
    }

    /** Shows a request of this device's own, with {@code picture}, a PNG or null, beside its words. */
    public static boolean postLocalAsk(
            Context context,
            String id,
            String title,
            String body,
            String home,
            String session,
            String request,
            String allow,
            String deny,
            String localToken,
            byte[] picture) {
        NotificationManager nm = (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        if (!canPost(context, nm)) {
            return false;
        }
        ensureChannel(context, nm);

        String effectiveTag = (id != null && !id.isEmpty()) ? id : ("local:" + session);
        Intent open = launchIntent(context);
        open.putExtra("icebow_local_open", "session");
        open.putExtra("home", home);
        open.putExtra("session", session);
        int piFlags = PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE;
        PendingIntent contentIntent = PendingIntent.getActivity(context, requestCode(effectiveTag), open, piFlags);

        Notification.Builder builder = new Notification.Builder(context, CHANNEL_ID)
                .setSmallIcon(smallIconRes(context))
                .setContentTitle(title != null && !title.isEmpty() ? title : "Icebow")
                .setContentText(body != null ? body : "")
                .setStyle(new Notification.BigTextStyle().bigText(body != null ? body : ""))
                .setAutoCancel(true)
                .setCategory(Notification.CATEGORY_MESSAGE)
                .setGroup(session)
                .setContentIntent(contentIntent)
                .addAction(buildAction(
                        context,
                        ALLOW_LABEL,
                        "local",
                        home,
                        session,
                        request,
                        allow,
                        deny,
                        allow,
                        localToken,
                        effectiveTag))
                .addAction(buildAction(
                        context,
                        DENY_LABEL,
                        "local",
                        home,
                        session,
                        request,
                        allow,
                        deny,
                        deny,
                        localToken,
                        effectiveTag));
        Bitmap logo = picture != null ? BitmapFactory.decodeByteArray(picture, 0, picture.length) : null;
        if (logo != null) {
            builder.setLargeIcon(logo);
        }

        nm.notify(effectiveTag, NOTIFY_ID, builder.build());
        return true;
    }

    public static void postSimple(Context context, String tag, String title, String body) {
        NotificationManager nm = (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        if (!canPost(context, nm)) {
            return;
        }
        ensureChannel(context, nm);
        String effectiveTag = (tag != null && !tag.isEmpty()) ? tag : "icebow";
        Intent open = launchIntent(context);
        int piFlags = PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE;
        PendingIntent contentIntent = PendingIntent.getActivity(context, requestCode(effectiveTag), open, piFlags);
        Notification notification = new Notification.Builder(context, CHANNEL_ID)
                .setSmallIcon(smallIconRes(context))
                .setContentTitle(title != null ? title : "Icebow")
                .setContentText(body != null ? body : "")
                .setStyle(new Notification.BigTextStyle().bigText(body != null ? body : ""))
                .setAutoCancel(true)
                .setContentIntent(contentIntent)
                .build();
        nm.notify(effectiveTag, NOTIFY_ID, notification);
    }
}
