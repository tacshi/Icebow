package dev.icebow.app.notices;

import android.app.PendingIntent;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.content.SharedPreferences;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.Signature;
import android.content.pm.SigningInfo;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.IBinder;
import android.os.Message;
import android.os.Messenger;
import android.os.Parcel;
import android.os.RemoteException;
import android.util.Base64;
import android.util.Log;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.SecureRandom;
import java.util.Map;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;

/**
 * Lightweight native FCM registration client using Firebase Installations REST API (FIS v2)
 * and Google Play Services Cloud Messaging IPC ({@code com.google.android.c2dm.intent.REGISTER}),
 * requiring zero external Firebase/GMS/AndroidX AAR dependencies.
 *
 * Reads Firebase client identifiers from {@code AndroidManifest.xml} {@code <meta-data>} entries
 * populated at build time from {@code packaging/android/notices/google-services.json}.
 */
public final class FcmRegistrar {
    private static final String TAG = "IcebowFcm";
    private static final String PREFS = "icebow_fcm";
    private static final String PREF_FID = "fid";
    private static final String PREF_REFRESH = "refresh_token";
    private static final String PREF_TOKEN = "fcm_token";
    private static final String PREF_APP_VER = "fcm_app_ver";
    private static final String PREF_SENDER = "fcm_sender";

    private static final String META_PROJECT_ID = "dev.icebow.app.fcm.project_id";
    private static final String META_SENDER_ID = "dev.icebow.app.fcm.sender_id";
    private static final String META_APP_ID = "dev.icebow.app.fcm.app_id";
    private static final String META_API_KEY = "dev.icebow.app.fcm.api_key";

    private static final String GMS_PACKAGE = "com.google.android.gms";
    private static final String ACTION_REGISTER = "com.google.android.c2dm.intent.REGISTER";
    private static final String IMESSENGER_COMPAT = "com.google.android.gms.iid.IMessengerCompat";
    private static final String FIS_BASE = "https://firebaseinstallations.googleapis.com/v1/projects/";
    private static final String FIS_SDK_VERSION = "a:18.0.0";
    private static final String FCM_CLIV = "fcm-24.1.0";

    private static final AtomicBoolean IN_FLIGHT = new AtomicBoolean(false);
    private static final AtomicInteger NEXT_REQ_ID = new AtomicInteger(1);

    private FcmRegistrar() {}

    public static String getCachedToken(Context context) {
        SharedPreferences prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        String token = prefs.getString(PREF_TOKEN, null);
        return (token != null && !token.isEmpty()) ? token : null;
    }

    public static void requestToken(final Context context) {
        String cached = getCachedToken(context);
        if (cached != null) {
            NoticeBridge.deliverToken(cached);
        }
        if (!IN_FLIGHT.compareAndSet(false, true)) {
            return;
        }
        Thread worker = new Thread(
                () -> {
                    try {
                        String token = register(context);
                        if (token != null && !token.isEmpty()) {
                            NoticeBridge.deliverToken(token);
                        }
                    } catch (Throwable err) {
                        Log.w(TAG, "FCM registration failed: " + err.getMessage(), err);
                        NoticeBridge.deliverTokenError(err.getMessage() != null ? err.getMessage() : err.toString());
                    } finally {
                        IN_FLIGHT.set(false);
                    }
                },
                "icebow-fcm-register");
        worker.setDaemon(true);
        worker.start();
    }

    static void onRegistrationBroadcast(Context context, Intent intent) {
        String token = extractRegistrationId(intent);
        if (token != null && !token.isEmpty()) {
            SharedPreferences prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
            prefs.edit().putString(PREF_TOKEN, token).apply();
            NoticeBridge.deliverToken(token);
        }
    }

    private static final class Config {
        final String projectId;
        final String senderId;
        final String appId;
        final String apiKey;

        Config(String projectId, String senderId, String appId, String apiKey) {
            this.projectId = projectId;
            this.senderId = senderId;
            this.appId = appId;
            this.apiKey = apiKey;
        }
    }

    private static Config readConfig(Context context) throws IOException {
        try {
            ApplicationInfo appInfo = context.getPackageManager()
                    .getApplicationInfo(context.getPackageName(), PackageManager.GET_META_DATA);
            Bundle meta = appInfo.metaData;
            if (meta == null) {
                return null;
            }
            String projectId = readMetaString(meta, META_PROJECT_ID);
            String senderId = readMetaString(meta, META_SENDER_ID);
            String appId = readMetaString(meta, META_APP_ID);
            String apiKey = readMetaString(meta, META_API_KEY);
            if (isBlank(projectId) || isBlank(senderId) || isBlank(appId) || isBlank(apiKey)) {
                return null;
            }
            return new Config(projectId.trim(), senderId.trim(), appId.trim(), apiKey.trim());
        } catch (PackageManager.NameNotFoundException e) {
            throw new IOException("package metadata unavailable", e);
        }
    }

    private static String readMetaString(Bundle meta, String key) {
        Object val = meta.get(key);
        return val != null ? String.valueOf(val) : null;
    }

    private static boolean isBlank(String value) {
        return value == null || value.trim().isEmpty();
    }

    private static String register(Context context) throws IOException {
        Config config = readConfig(context);
        if (config == null) {
            Log.i(TAG, "FCM is not configured in this build (add packaging/android/notices/google-services.json)");
            return null;
        }

        long gmsVersion = packageVersionCode(context, GMS_PACKAGE);
        if (gmsVersion < 0) {
            throw new IOException("Google Play Services (com.google.android.gms) is not installed on this device");
        }

        long appVersionCode = packageVersionCode(context, context.getPackageName());
        String appVersionName = packageVersionName(context, context.getPackageName());
        SharedPreferences prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        String cachedToken = prefs.getString(PREF_TOKEN, null);
        String cachedVer = prefs.getString(PREF_APP_VER, null);
        String cachedSender = prefs.getString(PREF_SENDER, null);
        if (cachedToken != null
                && !cachedToken.isEmpty()
                && String.valueOf(appVersionCode).equals(cachedVer)
                && config.senderId.equals(cachedSender)) {
            return cachedToken;
        }

        FisResult fis = fetchFisAuth(context, config, prefs);

        Bundle params = new Bundle();
        params.putString("scope", "*");
        params.putString("sender", config.senderId);
        params.putString("subtype", config.senderId);
        params.putString("gmp_app_id", config.appId);
        params.putString("gmsv", String.valueOf(gmsVersion));
        params.putString("osv", String.valueOf(Build.VERSION.SDK_INT));
        params.putString("app_ver", String.valueOf(appVersionCode));
        params.putString("app_ver_name", appVersionName);
        params.putString("firebase-app-name-hash", sha1Base64Url("[DEFAULT]"));
        params.putString("Goog-Firebase-Installations-Auth", fis.authToken);
        params.putString("appid", fis.fid);
        params.putString("cliv", FCM_CLIV);

        String token = requestViaMessengerService(context, params);
        if (token == null || token.isEmpty()) {
            token = requestViaBroadcast(context, params);
        }
        if (token == null || token.isEmpty()) {
            throw new IOException("GMS returned no FCM registration token");
        }

        prefs.edit()
                .putString(PREF_TOKEN, token)
                .putString(PREF_APP_VER, String.valueOf(appVersionCode))
                .putString(PREF_SENDER, config.senderId)
                .apply();
        return token;
    }

    private static final class FisResult {
        final String fid;
        final String authToken;

        FisResult(String fid, String authToken) {
            this.fid = fid;
            this.authToken = authToken;
        }
    }

    private static FisResult fetchFisAuth(Context context, Config config, SharedPreferences prefs) throws IOException {
        String certSha1 = appCertSha1Hex(context);
        String existingFid = prefs.getString(PREF_FID, null);
        String existingRefresh = prefs.getString(PREF_REFRESH, null);

        if (!isBlank(existingFid) && !isBlank(existingRefresh)) {
            String url = FIS_BASE + config.projectId + "/installations/" + existingFid + "/authTokens:generate";
            String body = "{\"installation\":{\"sdkVersion\":\"" + FIS_SDK_VERSION + "\"}}";
            HttpResponse resp = httpPostJson(url, config.apiKey, context.getPackageName(), certSha1, existingRefresh, body);
            if (resp.status >= 200 && resp.status < 300) {
                Map<String, String> parsed = PushCrypto.parseFlatStringJsonObject(resp.body);
                String authToken = parsed != null ? parsed.get("token") : null;
                if (!isBlank(authToken)) {
                    return new FisResult(existingFid, authToken);
                }
            } else if (resp.status == 401 || resp.status == 403 || resp.status == 404) {
                prefs.edit().remove(PREF_FID).remove(PREF_REFRESH).apply();
            }
        }

        String fid = generateFid();
        String url = FIS_BASE + config.projectId + "/installations";
        String body = "{\"fid\":\"" + fid
                + "\",\"appId\":\"" + escapeJson(config.appId)
                + "\",\"authVersion\":\"FIS_v2\",\"sdkVersion\":\"" + FIS_SDK_VERSION + "\"}";
        HttpResponse resp = httpPostJson(url, config.apiKey, context.getPackageName(), certSha1, null, body);
        if (resp.status < 200 || resp.status >= 300) {
            throw new IOException("Firebase Installations API failed (" + resp.status + "): " + resp.body);
        }
        Map<String, String> top = PushCrypto.parseFlatStringJsonObject(resp.body);
        String returnedFid = (top != null && !isBlank(top.get("fid"))) ? top.get("fid") : fid;
        String refreshToken = top != null ? top.get("refreshToken") : null;
        String authToken = extractNestedString(resp.body, "authToken", "token");
        if (isBlank(authToken)) {
            throw new IOException("Firebase Installations response lacked authToken");
        }
        SharedPreferences.Editor ed = prefs.edit().putString(PREF_FID, returnedFid);
        if (!isBlank(refreshToken)) {
            ed.putString(PREF_REFRESH, refreshToken);
        }
        ed.apply();
        return new FisResult(returnedFid, authToken);
    }

    private static String requestViaMessengerService(Context context, Bundle params) {
        HandlerThread ht = new HandlerThread("icebow-gms-rpc");
        ht.start();
        final CountDownLatch latch = new CountDownLatch(1);
        final AtomicReference<String> tokenRef = new AtomicReference<>();
        final AtomicBoolean unsupported = new AtomicBoolean(false);
        final int reqId = NEXT_REQ_ID.getAndIncrement();

        Handler replyHandler = new Handler(ht.getLooper()) {
            @Override
            public void handleMessage(Message msg) {
                Bundle data = msg.getData();
                if (data != null && data.getBoolean("unsupported", false)) {
                    unsupported.set(true);
                    latch.countDown();
                    return;
                }
                if (data != null) {
                    Bundle inner = data.getBundle("data");
                    String reg = inner != null ? inner.getString("registration_id") : data.getString("registration_id");
                    if (reg != null && !reg.isEmpty()) {
                        tokenRef.set(cleanTokenValue(reg));
                    } else {
                        String err = inner != null ? inner.getString("error") : data.getString("error");
                        Log.w(TAG, "GMS MessengerIpcClient reply had no registration_id (error=" + err + ")");
                    }
                }
                latch.countDown();
            }
        };
        final Messenger replyMessenger = new Messenger(replyHandler);

        ServiceConnection conn = new ServiceConnection() {
            @Override
            public void onServiceConnected(ComponentName name, IBinder service) {
                try {
                    Message msg = Message.obtain();
                    msg.what = 1;
                    msg.arg1 = reqId;
                    msg.replyTo = replyMessenger;
                    Bundle envelope = new Bundle();
                    envelope.putBoolean("oneWay", false);
                    envelope.putString("pkg", context.getPackageName());
                    envelope.putBundle("data", params);
                    msg.setData(envelope);
                    sendToGmsBinder(service, msg);
                } catch (Throwable err) {
                    Log.w(TAG, "GMS MessengerIpcClient send failed: " + err.getMessage());
                    latch.countDown();
                }
            }

            @Override
            public void onServiceDisconnected(ComponentName name) {
                latch.countDown();
            }
        };

        boolean bound = false;
        try {
            Intent bindIntent = new Intent(ACTION_REGISTER);
            bindIntent.setPackage(GMS_PACKAGE);
            bound = context.bindService(bindIntent, conn, Context.BIND_AUTO_CREATE);
            if (!bound) {
                Log.w(TAG, "GMS bindService returned false for " + ACTION_REGISTER);
                return null;
            }
            latch.await(15, TimeUnit.SECONDS);
            if (unsupported.get()) {
                return null;
            }
            return tokenRef.get();
        } catch (Throwable err) {
            Log.w(TAG, "GMS bindService RPC failed: " + err.getMessage());
            return null;
        } finally {
            if (bound) {
                try {
                    context.unbindService(conn);
                } catch (Throwable ignored) {
                }
            }
            ht.quitSafely();
        }
    }

    private static void sendToGmsBinder(IBinder service, Message msg) throws RemoteException {
        String descriptor = service.getInterfaceDescriptor();
        if ("android.os.IMessenger".equals(descriptor)) {
            new Messenger(service).send(msg);
            return;
        }
        if (IMESSENGER_COMPAT.equals(descriptor)) {
            Parcel data = Parcel.obtain();
            try {
                data.writeInterfaceToken(IMESSENGER_COMPAT);
                data.writeInt(1);
                msg.writeToParcel(data, 0);
                service.transact(IBinder.FIRST_CALL_TRANSACTION, data, null, IBinder.FLAG_ONEWAY);
            } finally {
                data.recycle();
            }
            return;
        }
        // Fallback: attempt standard Messenger.
        new Messenger(service).send(msg);
    }

    private static String requestViaBroadcast(Context context, Bundle params) {
        HandlerThread ht = new HandlerThread("icebow-gms-bcast");
        ht.start();
        final CountDownLatch latch = new CountDownLatch(1);
        final AtomicReference<String> tokenRef = new AtomicReference<>();
        final int reqId = NEXT_REQ_ID.getAndIncrement();

        Handler replyHandler = new Handler(ht.getLooper()) {
            @Override
            public void handleMessage(Message msg) {
                if (msg.obj instanceof Intent) {
                    Intent reply = (Intent) msg.obj;
                    String reg = extractRegistrationId(reply);
                    if (reg != null && !reg.isEmpty()) {
                        tokenRef.set(reg);
                    } else {
                        String err = reply.getStringExtra("error");
                        Log.w(TAG, "GMS broadcast reply had no registration_id (error=" + err + ")");
                    }
                }
                latch.countDown();
            }
        };
        Messenger replyMessenger = new Messenger(replyHandler);

        try {
            Intent intent = new Intent(ACTION_REGISTER);
            intent.setPackage(GMS_PACKAGE);
            intent.putExtras(params);
            Intent appIdentity = new Intent();
            appIdentity.setPackage("com.google.example.invalidpackage");
            PendingIntent appPi = PendingIntent.getBroadcast(context, 0, appIdentity, PendingIntent.FLAG_IMMUTABLE);
            intent.putExtra("app", appPi);
            intent.putExtra("kid", "|ID|" + reqId + "|");
            intent.putExtra("google.messenger", replyMessenger);
            context.sendBroadcast(intent);
            latch.await(15, TimeUnit.SECONDS);
            return tokenRef.get();
        } catch (Throwable err) {
            Log.w(TAG, "GMS broadcast RPC failed: " + err.getMessage());
            return null;
        } finally {
            ht.quitSafely();
        }
    }

    static String extractRegistrationId(Intent intent) {
        if (intent == null) {
            return null;
        }
        String reg = intent.getStringExtra("registration_id");
        if (reg == null) {
            reg = intent.getStringExtra("unregistered");
            if (reg != null) {
                return null;
            }
        }
        if (reg == null || reg.isEmpty()) {
            return null;
        }
        return cleanTokenValue(reg);
    }

    private static String cleanTokenValue(String raw) {
        if (raw.startsWith("|ID|")) {
            String[] parts = raw.split("\\|", 4);
            if (parts.length >= 4) {
                String tail = parts[3];
                if (tail.startsWith(":")) {
                    tail = tail.substring(1);
                }
                return tail.isEmpty() ? null : tail;
            }
            return null;
        }
        return raw;
    }

    private static String generateFid() {
        byte[] raw = new byte[17];
        new SecureRandom().nextBytes(raw);
        raw[0] = (byte) ((raw[0] & 0x0f) | 0x70);
        raw[16] = raw[0];
        String encoded = Base64.encodeToString(raw, Base64.URL_SAFE | Base64.NO_WRAP | Base64.NO_PADDING);
        return encoded.substring(0, 22);
    }

    private static String sha1Base64Url(String text) {
        try {
            MessageDigest md = MessageDigest.getInstance("SHA-1");
            byte[] digest = md.digest(text.getBytes(StandardCharsets.UTF_8));
            return Base64.encodeToString(digest, Base64.URL_SAFE | Base64.NO_WRAP | Base64.NO_PADDING);
        } catch (Exception e) {
            return "";
        }
    }

    @SuppressWarnings("deprecation")
    private static String appCertSha1Hex(Context context) {
        try {
            PackageManager pm = context.getPackageManager();
            Signature[] sigs = null;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                PackageInfo info = pm.getPackageInfo(context.getPackageName(), PackageManager.GET_SIGNING_CERTIFICATES);
                SigningInfo signingInfo = info.signingInfo;
                if (signingInfo != null) {
                    sigs = signingInfo.hasMultipleSigners()
                            ? signingInfo.getApkContentsSigners()
                            : signingInfo.getSigningCertificateHistory();
                }
            } else {
                PackageInfo info = pm.getPackageInfo(context.getPackageName(), PackageManager.GET_SIGNATURES);
                sigs = info.signatures;
            }
            if (sigs == null || sigs.length == 0) {
                return "";
            }
            MessageDigest md = MessageDigest.getInstance("SHA-1");
            return PushCrypto.toLowerHex(md.digest(sigs[0].toByteArray())).toUpperCase();
        } catch (Exception e) {
            return "";
        }
    }

    @SuppressWarnings("deprecation")
    private static long packageVersionCode(Context context, String pkg) {
        try {
            PackageInfo info = context.getPackageManager().getPackageInfo(pkg, 0);
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                return info.getLongVersionCode();
            }
            return info.versionCode;
        } catch (PackageManager.NameNotFoundException e) {
            return -1;
        }
    }

    private static String packageVersionName(Context context, String pkg) {
        try {
            PackageInfo info = context.getPackageManager().getPackageInfo(pkg, 0);
            return info.versionName != null ? info.versionName : "0.1.0";
        } catch (PackageManager.NameNotFoundException e) {
            return "0.1.0";
        }
    }

    private static final class HttpResponse {
        final int status;
        final String body;

        HttpResponse(int status, String body) {
            this.status = status;
            this.body = body;
        }
    }

    private static HttpResponse httpPostJson(
            String urlStr, String apiKey, String pkg, String certSha1, String refreshAuth, String body)
            throws IOException {
        HttpURLConnection conn = (HttpURLConnection) new URL(urlStr).openConnection();
        conn.setRequestMethod("POST");
        conn.setConnectTimeout(10_000);
        conn.setReadTimeout(10_000);
        conn.setDoOutput(true);
        conn.setRequestProperty("Content-Type", "application/json");
        conn.setRequestProperty("Accept", "application/json");
        conn.setRequestProperty("x-goog-api-key", apiKey);
        conn.setRequestProperty("X-Android-Package", pkg);
        if (certSha1 != null && !certSha1.isEmpty()) {
            conn.setRequestProperty("X-Android-Cert", certSha1);
        }
        if (refreshAuth != null && !refreshAuth.isEmpty()) {
            conn.setRequestProperty("Authorization", "FIS_v2 " + refreshAuth);
        }
        byte[] payload = body.getBytes(StandardCharsets.UTF_8);
        try (OutputStream out = conn.getOutputStream()) {
            out.write(payload);
        }
        int status = conn.getResponseCode();
        InputStream stream = status >= 400 ? conn.getErrorStream() : conn.getInputStream();
        String respBody = readAll(stream);
        conn.disconnect();
        return new HttpResponse(status, respBody);
    }

    private static String readAll(InputStream in) throws IOException {
        if (in == null) {
            return "";
        }
        try (InputStream stream = in;
                ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            byte[] buf = new byte[4096];
            int n;
            while ((n = stream.read(buf)) >= 0) {
                out.write(buf, 0, n);
            }
            return new String(out.toByteArray(), StandardCharsets.UTF_8);
        }
    }

    private static String extractNestedString(String json, String objectKey, String fieldKey) {
        if (json == null) {
            return null;
        }
        int idx = json.indexOf("\"" + objectKey + "\"");
        if (idx < 0) {
            return null;
        }
        int brace = json.indexOf('{', idx);
        if (brace < 0) {
            return null;
        }
        int depth = 0;
        boolean inStr = false;
        boolean esc = false;
        int end = -1;
        for (int i = brace; i < json.length(); i++) {
            char c = json.charAt(i);
            if (inStr) {
                if (esc) {
                    esc = false;
                } else if (c == '\\') {
                    esc = true;
                } else if (c == '"') {
                    inStr = false;
                }
            } else {
                if (c == '"') {
                    inStr = true;
                } else if (c == '{') {
                    depth++;
                } else if (c == '}') {
                    depth--;
                    if (depth == 0) {
                        end = i + 1;
                        break;
                    }
                }
            }
        }
        if (end < 0) {
            return null;
        }
        Map<String, String> inner = PushCrypto.parseFlatStringJsonObject(json.substring(brace, end));
        return inner != null ? inner.get(fieldKey) : null;
    }

    private static String escapeJson(String value) {
        return value.replace("\\", "\\\\").replace("\"", "\\\"");
    }
}
