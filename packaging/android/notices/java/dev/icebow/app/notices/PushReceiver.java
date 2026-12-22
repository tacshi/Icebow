package dev.icebow.app.notices;

import android.app.Activity;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.os.Bundle;
import android.util.Log;
import java.util.Map;

/**
 * Receives high-priority data-only FCM pushes delivered by Google Play Services
 * ({@code com.google.android.c2dm.intent.RECEIVE}), decrypts the sealed payload with
 * {@code notices.key}, and displays an Android notification — even when Icebow is asleep or killed.
 */
public final class PushReceiver extends BroadcastReceiver {
    private static final String TAG = "IcebowNotices";
    private static final String ACTION_RECEIVE = "com.google.android.c2dm.intent.RECEIVE";
    private static final String ACTION_REGISTRATION = "com.google.android.c2dm.intent.REGISTRATION";

    @Override
    public void onReceive(Context context, Intent intent) {
        if (context == null || intent == null) {
            return;
        }
        String action = intent.getAction();
        if (ACTION_REGISTRATION.equals(action)) {
            FcmRegistrar.onRegistrationBroadcast(context.getApplicationContext(), intent);
            acknowledgeBroadcast();
            return;
        }
        if (!ACTION_RECEIVE.equals(action)) {
            return;
        }
        acknowledgeBroadcast();
        Bundle extras = intent.getExtras();
        if (extras == null) {
            return;
        }
        String messageType = extras.getString("message_type");
        if (messageType != null && !"gcm".equals(messageType)) {
            return;
        }
        // Ignore system/IID maintenance broadcasts that do not carry an Icebow notice.
        String from = extras.getString("from");
        if ("google.com/iid".equals(from)) {
            FcmRegistrar.requestToken(context.getApplicationContext());
            return;
        }
        if (NoticeBridge.isAppInForeground()) {
            return;
        }

        String opens = extras.getString("opens");
        String host = extras.getString("host");
        String session = extras.getString("session");
        String thread = extras.getString("thread");
        String sealed = extras.getString("sealed");
        String collapse = extras.getString("collapse");
        if (collapse == null || collapse.isEmpty()) {
            collapse = extras.getString("collapse_key");
        }
        if ((opens == null || opens.isEmpty()) && (sealed == null || sealed.isEmpty())) {
            return;
        }

        byte[] masterKey = PushCrypto.loadMasterKey(context.getFilesDir());
        byte[] aad = PushCrypto.aad(opens, host, session);
        Map<String, String> opened = null;
        if (masterKey != null && aad != null && sealed != null && !sealed.isEmpty()) {
            opened = PushCrypto.openSealed(sealed, masterKey, host, aad);
        }

        if (opened == null) {
            // Fail closed just like iOS NotificationService.swift: never trust unverified routing
            // keys or interactive action fields when a master key exists or a sealed payload failed.
            boolean stripRouting = masterKey != null || (sealed != null && !sealed.isEmpty());
            Log.w(TAG, "could not open sealed push payload; showing generic fallback");
            NoticePoster.postPush(
                    context.getApplicationContext(),
                    collapse,
                    stripRouting ? null : thread,
                    "Icebow",
                    "A session has news.",
                    stripRouting ? null : opens,
                    stripRouting ? null : host,
                    stripRouting ? null : session,
                    null,
                    null,
                    null,
                    null);
            return;
        }

        String title = opened.get("title");
        String body = opened.get("body");
        String category = opened.get("category");
        String request = null;
        String allow = null;
        String deny = null;
        String verified = null;
        if (PushCrypto.ANSWERED_HERE.equals(category)
                && "session".equals(opens)
                && host != null
                && !host.isEmpty()
                && session != null
                && !session.isEmpty()) {
            String reqId = opened.get("request");
            String allowChoice = opened.get("allow");
            String denyChoice = opened.get("deny");
            if (reqId != null
                    && !reqId.isEmpty()
                    && allowChoice != null
                    && !allowChoice.isEmpty()
                    && denyChoice != null
                    && !denyChoice.isEmpty()) {
                request = reqId;
                allow = allowChoice;
                deny = denyChoice;
                verified = PushCrypto.actionTag(masterKey, host, session, reqId, allowChoice, denyChoice);
            }
        }

        NoticePoster.postPush(
                context.getApplicationContext(),
                collapse,
                thread,
                title,
                body,
                opens,
                host,
                session,
                request,
                allow,
                deny,
                verified);
    }

    private void acknowledgeBroadcast() {
        if (isOrderedBroadcast()) {
            setResultCode(Activity.RESULT_OK);
        }
    }
}
