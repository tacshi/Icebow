package dev.icebow.app.notices;

import android.content.Context;
import android.util.Log;

/**
 * JNI bridge between Icebow's Android notification classes and Rust ({@code src/screens/notices/android.rs}).
 */
public final class NoticeBridge {
    private static final String TAG = "IcebowNotices";

    private static volatile boolean appInForeground = false;
    private static volatile boolean nativeReady = false;
    private static volatile String lastToken = null;

    private NoticeBridge() {}

    public static boolean isAppInForeground() {
        return appInForeground;
    }

    public static void setForeground(boolean active) {
        appInForeground = active;
    }

    public static void setForeground(Context context, boolean active) {
        appInForeground = active;
        if (active && context != null) {
            NoticePoster.reconcileGroupSummary(
                    context.getApplicationContext(), null, NoticePoster.NOTIFY_ID, null);
        }
    }

    public static void markNativeReady() {
        nativeReady = true;
        String token = lastToken;
        if (token != null && !token.isEmpty()) {
            try {
                nativeOnPushToken(token);
            } catch (UnsatisfiedLinkError err) {
                Log.w(TAG, "nativeOnPushToken not linked", err);
            }
        }
    }

    static void deliverToken(String token) {
        if (token == null || token.isEmpty()) {
            return;
        }
        lastToken = token;
        if (nativeReady) {
            try {
                nativeOnPushToken(token);
            } catch (UnsatisfiedLinkError err) {
                Log.w(TAG, "nativeOnPushToken not linked", err);
            }
        }
    }

    static void deliverTokenError(String error) {
        if (nativeReady) {
            try {
                nativeOnPushTokenError(error != null ? error : "unknown error");
            } catch (UnsatisfiedLinkError err) {
                Log.w(TAG, "nativeOnPushTokenError not linked", err);
            }
        }
    }

    public static void requestPushToken(Context context) {
        if (context == null) {
            return;
        }
        FcmRegistrar.requestToken(context.getApplicationContext());
    }

    public static String getCachedToken(Context context) {
        if (context == null) {
            return null;
        }
        return FcmRegistrar.getCachedToken(context.getApplicationContext());
    }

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
        if (context == null) {
            return false;
        }
        return NoticePoster.postLocalAsk(
                context.getApplicationContext(),
                id,
                title,
                body,
                home,
                session,
                request,
                allow,
                deny,
                localToken,
                picture);
    }

    public static boolean postLocalNotice(
            Context context, String id, String title, String body, byte[] picture) {
        if (context == null) {
            return false;
        }
        return NoticePoster.postLocalNotice(context.getApplicationContext(), id, title, body, picture);
    }

    public static void closeLocalNotice(Context context, String id) {
        if (context == null || id == null || id.isEmpty()) {
            return;
        }
        NoticePoster.cancelNotification(context.getApplicationContext(), id, NoticePoster.NOTIFY_ID);
    }

    public static void reconcileGroupSummary(Context context, String tag, String nonce) {
        if (context == null) {
            return;
        }
        NoticePoster.reconcileGroupSummary(
                context.getApplicationContext(), tag, NoticePoster.NOTIFY_ID, nonce);
    }

    public static void postSimpleNotice(Context context, String tag, String title, String body) {
        if (context == null) {
            return;
        }
        NoticePoster.postSimple(context.getApplicationContext(), tag, title, body);
    }

    public static final int ACTION_UNREACHED = 0;
    public static final int ACTION_DELIVERED = 1;
    public static final int ACTION_REJECTED = 2;

    static native void nativeOnPushToken(String token);

    static native void nativeOnPushTokenError(String error);

    static native int nativeHandleAction(
            String filesDir,
            String kind,
            String hostOrHome,
            String session,
            String request,
            String allow,
            String deny,
            String choice,
            String verified);
}
