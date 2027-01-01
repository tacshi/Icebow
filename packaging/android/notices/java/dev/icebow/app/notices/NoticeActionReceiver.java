package dev.icebow.app.notices;

import android.app.NotificationManager;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.util.Log;

/**
 * Handles inline "Allow once" and "Deny" button presses from Android notifications,
 * delivering the answer to the host via {@code libnsh.so} even when Icebow was asleep.
 */
public final class NoticeActionReceiver extends BroadcastReceiver {
    private static final String TAG = "IcebowNotices";
    public static final String ACTION_CHOOSE = "dev.icebow.app.notices.CHOOSE";
    public static final String ACTION_DISMISSED = "dev.icebow.app.notices.DISMISSED";

    @Override
    public void onReceive(Context context, Intent intent) {
        if (context == null || intent == null) {
            return;
        }
        final String action = intent.getAction();
        final Context appContext = context.getApplicationContext();
        final String tag = intent.getStringExtra("tag");
        final int notifyId = intent.getIntExtra("notify_id", NoticePoster.NOTIFY_ID);
        if (ACTION_DISMISSED.equals(action)) {
            final String noticeNonce = intent.getStringExtra(NoticePoster.EXTRA_NOTICE_NONCE);
            NoticePoster.reconcileGroupSummary(appContext, tag, notifyId, noticeNonce);
            return;
        }
        if (!ACTION_CHOOSE.equals(action)) {
            return;
        }
        NotificationManager nm = (NotificationManager) appContext.getSystemService(Context.NOTIFICATION_SERVICE);
        if (nm != null && tag != null && !tag.isEmpty()) {
            NoticePoster.cancelNotification(nm, tag, notifyId);
        }

        final String kind = nonNull(intent.getStringExtra("kind"));
        final String hostOrHome = nonNull(intent.getStringExtra("host_or_home"));
        final String session = nonNull(intent.getStringExtra("session"));
        final String request = nonNull(intent.getStringExtra("request"));
        final String allow = nonNull(intent.getStringExtra("allow"));
        final String deny = nonNull(intent.getStringExtra("deny"));
        final String choice = nonNull(intent.getStringExtra("choice"));
        final String verified = nonNull(intent.getStringExtra("verified"));
        final String filesDir = appContext.getFilesDir().getAbsolutePath();

        final PendingResult pending = goAsync();
        Thread worker = new Thread(
                () -> {
                    try {
                        System.loadLibrary("nsh");
                        int status = NoticeBridge.nativeHandleAction(
                                filesDir, kind, hostOrHome, session, request, allow, deny, choice, verified);
                        if (status == NoticeBridge.ACTION_UNREACHED) {
                            Log.w(TAG, "notification action could not reach host for session " + session);
                            NoticePoster.postSimple(
                                    appContext,
                                    "unanswered",
                                    "Your answer did not get through",
                                    "Icebow could not reach your computer. Open it to answer there.");
                        } else if (status == NoticeBridge.ACTION_REJECTED) {
                            Log.w(TAG, "notification action was rejected for session " + session);
                        }
                    } catch (Throwable err) {
                        Log.e(TAG, "failed to handle notification action", err);
                        NoticePoster.postSimple(
                                appContext,
                                "unanswered",
                                "Your answer did not get through",
                                "Icebow could not reach your computer. Open it to answer there.");
                    } finally {
                        pending.finish();
                    }
                },
                "icebow-notice-action");
        worker.setDaemon(true);
        worker.start();
    }

    private static String nonNull(String value) {
        return value != null ? value : "";
    }
}
