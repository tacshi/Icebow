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
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.service.notification.StatusBarNotification;
import android.util.Log;
import java.util.ArrayList;
import java.util.List;
import java.util.UUID;

/**
 * Posts and reconciles Android notifications for remote FCM pushes, local interactive prompts,
 * and plain local notices under one shared group, with tap-to-open extras compatible with NSH's
 * {@code ForeignNotificationHandler} and inline actions routed to {@link NoticeActionReceiver}.
 */
public final class NoticePoster {
    private static final String TAG = "IcebowNotices";
    public static final String CHANNEL_ID = "dev.icebow.app.notices";
    public static final String GROUP_KEY = NoticeGrouping.GROUP_KEY;
    public static final String SUMMARY_TAG = NoticeGrouping.SUMMARY_TAG;
    public static final int SUMMARY_ID = NoticeGrouping.SUMMARY_ID;
    public static final String EXTRA_NOTICE_TAG = "icebow_notice_tag";
    public static final String EXTRA_NOTICE_NONCE = "icebow_notice_nonce";
    private static final String CHANNEL_NAME = "Icebow";
    static final int NOTIFY_ID = NoticeGrouping.CHILD_ID;
    private static final String ALLOW_LABEL = "Allow once";
    private static final String DENY_LABEL = "Deny";
    private static final Object GROUP_LOCK = new Object();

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

    private static void applyGroupAlertBehavior(Notification.Builder builder) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            builder.setGroupAlertBehavior(Notification.GROUP_ALERT_CHILDREN);
        }
    }

    private static PendingIntent buildDismissIntent(
            Context context, String tag, int notifyId, String noticeNonce) {
        Intent intent = new Intent(context, NoticeActionReceiver.class);
        intent.setPackage(context.getPackageName());
        intent.setAction(NoticeActionReceiver.ACTION_DISMISSED);
        intent.setData(Uri.parse(NoticeGrouping.pendingIntentUri("dismiss", tag, String.valueOf(notifyId))));
        intent.putExtra("tag", tag);
        intent.putExtra("notify_id", notifyId);
        intent.putExtra(EXTRA_NOTICE_NONCE, noticeNonce);
        int flags = PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE;
        int code = requestCode("dismiss:" + tag + ":" + notifyId);
        return PendingIntent.getBroadcast(context, code, intent, flags);
    }

    private static Notification buildGroupSummary(Context context) {
        int piFlags = PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE;
        Intent open = launchIntent(context);
        open.setData(Uri.parse(NoticeGrouping.pendingIntentUri("summary", SUMMARY_TAG)));
        PendingIntent contentIntent = PendingIntent.getActivity(
                context, requestCode("summary:" + SUMMARY_TAG), open, piFlags);
        Notification.Builder builder = new Notification.Builder(context, CHANNEL_ID)
                .setSmallIcon(smallIconRes(context))
                .setContentTitle("Icebow")
                .setStyle(new Notification.InboxStyle().setBigContentTitle("Icebow"))
                .setGroup(GROUP_KEY)
                .setGroupSummary(true)
                .setAutoCancel(true)
                .setOnlyAlertOnce(true)
                .setCategory(Notification.CATEGORY_MESSAGE)
                .setContentIntent(contentIntent);
        applyGroupAlertBehavior(builder);
        return builder.build();
    }

    private static boolean postChild(
            Context context,
            NotificationManager nm,
            String effectiveTag,
            Intent open,
            Notification.Builder builder) {
        String noticeNonce = UUID.randomUUID().toString();
        open.setData(Uri.parse(NoticeGrouping.pendingIntentUri("open", effectiveTag)));
        open.putExtra(EXTRA_NOTICE_TAG, effectiveTag);
        open.putExtra(EXTRA_NOTICE_NONCE, noticeNonce);
        int piFlags = PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE;
        PendingIntent contentIntent = PendingIntent.getActivity(context, requestCode(effectiveTag), open, piFlags);

        Bundle extras = new Bundle();
        extras.putString(EXTRA_NOTICE_NONCE, noticeNonce);
        builder.addExtras(extras)
                .setGroup(GROUP_KEY)
                .setContentIntent(contentIntent)
                .setDeleteIntent(buildDismissIntent(context, effectiveTag, NOTIFY_ID, noticeNonce));
        applyGroupAlertBehavior(builder);

        Notification child = builder.build();
        Notification summary = buildGroupSummary(context);
        synchronized (GROUP_LOCK) {
            if (!canPost(context, nm)) {
                return false;
            }
            nm.notify(effectiveTag, NOTIFY_ID, child);
            nm.notify(SUMMARY_TAG, SUMMARY_ID, summary);
            return true;
        }
    }

    public static void cancelNotification(Context context, String tag, int notifyId) {
        if (context == null || tag == null || tag.isEmpty()) {
            return;
        }
        NotificationManager nm = (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        cancelNotification(nm, tag, notifyId);
    }

    static void cancelNotification(NotificationManager nm, String tag, int notifyId) {
        if (nm == null || tag == null || tag.isEmpty()) {
            return;
        }
        synchronized (GROUP_LOCK) {
            nm.cancel(tag, notifyId);
            reconcileGroupSummaryLocked(nm, new NoticeGrouping.NoticeKey(tag, notifyId), null);
        }
    }

    public static void reconcileGroupSummary(
            Context context, String dismissedTag, int dismissedId, String dismissedNonce) {
        if (context == null) {
            return;
        }
        NotificationManager nm = (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        if (nm == null) {
            return;
        }
        NoticeGrouping.NoticeKey excluded =
                (dismissedTag != null && !dismissedTag.isEmpty())
                        ? new NoticeGrouping.NoticeKey(dismissedTag, dismissedId)
                        : null;
        synchronized (GROUP_LOCK) {
            reconcileGroupSummaryLocked(nm, excluded, dismissedNonce);
        }
    }

    private static void reconcileGroupSummaryLocked(
            NotificationManager nm, NoticeGrouping.NoticeKey excluded, String excludedNonce) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) {
            return;
        }
        try {
            List<NoticeGrouping.ActiveNotice> active = snapshotActiveNotices(nm.getActiveNotifications());
            if (NoticeGrouping.shouldCancelSummary(active, excluded, excludedNonce)) {
                nm.cancel(SUMMARY_TAG, SUMMARY_ID);
            }
        } catch (RuntimeException err) {
            Log.w(TAG, "could not inspect active notifications for summary cleanup", err);
        }
    }

    private static List<NoticeGrouping.ActiveNotice> snapshotActiveNotices(StatusBarNotification[] active) {
        List<NoticeGrouping.ActiveNotice> out = new ArrayList<>();
        if (active == null) {
            return out;
        }
        for (StatusBarNotification sbn : active) {
            if (sbn == null) {
                continue;
            }
            Notification notification = sbn.getNotification();
            String group = notification != null ? notification.getGroup() : null;
            boolean groupSummary =
                    notification != null && (notification.flags & Notification.FLAG_GROUP_SUMMARY) != 0;
            String nonce = (notification != null && notification.extras != null)
                    ? notification.extras.getString(EXTRA_NOTICE_NONCE)
                    : null;
            out.add(new NoticeGrouping.ActiveNotice(group, groupSummary, sbn.getTag(), sbn.getId(), nonce));
        }
        return out;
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
        intent.setData(Uri.parse(NoticeGrouping.pendingIntentUri("action", tag, request, choice)));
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

        String effectiveTag = NoticeGrouping.effectivePushTag(tag, System.currentTimeMillis());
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

        String bodyText = body != null ? body : "A session has news.";
        Notification.Builder builder = new Notification.Builder(context, CHANNEL_ID)
                .setSmallIcon(smallIconRes(context))
                .setContentTitle(title != null && !title.isEmpty() ? title : "Icebow")
                .setContentText(bodyText)
                .setStyle(new Notification.BigTextStyle().bigText(bodyText))
                .setAutoCancel(true)
                .setCategory(Notification.CATEGORY_MESSAGE);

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

        postChild(context, nm, effectiveTag, open, builder);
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

        String effectiveTag = NoticeGrouping.effectiveLocalTag(id, session);
        Intent open = launchIntent(context);
        open.putExtra("icebow_local_open", "session");
        open.putExtra("home", home);
        open.putExtra("session", session);

        String bodyText = body != null ? body : "";
        Notification.Builder builder = new Notification.Builder(context, CHANNEL_ID)
                .setSmallIcon(smallIconRes(context))
                .setContentTitle(title != null && !title.isEmpty() ? title : "Icebow")
                .setContentText(bodyText)
                .setStyle(new Notification.BigTextStyle().bigText(bodyText))
                .setAutoCancel(true)
                .setCategory(Notification.CATEGORY_MESSAGE)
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

        return postChild(context, nm, effectiveTag, open, builder);
    }

    /** Shows an ordinary local notification of this device's own under the shared Icebow group. */
    public static boolean postLocalNotice(
            Context context, String id, String title, String body, byte[] picture) {
        NotificationManager nm = (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        if (!canPost(context, nm)) {
            return false;
        }
        ensureChannel(context, nm);

        String effectiveTag = NoticeGrouping.effectiveLocalNoticeTag(id);
        Intent open = launchIntent(context);
        open.putExtra("icebow_local_open", "notice");
        open.putExtra("icebow_local_id", effectiveTag);

        String bodyText = body != null ? body : "";
        Notification.Builder builder = new Notification.Builder(context, CHANNEL_ID)
                .setSmallIcon(smallIconRes(context))
                .setContentTitle(title != null && !title.isEmpty() ? title : "Icebow")
                .setContentText(bodyText)
                .setStyle(new Notification.BigTextStyle().bigText(bodyText))
                .setAutoCancel(true)
                .setCategory(Notification.CATEGORY_MESSAGE);
        Bitmap logo = picture != null ? BitmapFactory.decodeByteArray(picture, 0, picture.length) : null;
        if (logo != null) {
            builder.setLargeIcon(logo);
        }

        return postChild(context, nm, effectiveTag, open, builder);
    }

    public static void postSimple(Context context, String tag, String title, String body) {
        NotificationManager nm = (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        if (!canPost(context, nm)) {
            return;
        }
        ensureChannel(context, nm);
        String effectiveTag = NoticeGrouping.effectiveSimpleTag(tag);
        String bodyText = body != null ? body : "";
        Notification.Builder builder = new Notification.Builder(context, CHANNEL_ID)
                .setSmallIcon(smallIconRes(context))
                .setContentTitle(title != null && !title.isEmpty() ? title : "Icebow")
                .setContentText(bodyText)
                .setStyle(new Notification.BigTextStyle().bigText(bodyText))
                .setAutoCancel(true);
        postChild(context, nm, effectiveTag, launchIntent(context), builder);
    }
}
