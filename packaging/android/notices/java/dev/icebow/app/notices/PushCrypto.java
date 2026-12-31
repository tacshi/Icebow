package dev.icebow.app.notices;

import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.math.BigInteger;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.util.Arrays;
import java.util.Base64;
import java.util.HashMap;
import java.util.Map;
import javax.crypto.Mac;
import javax.crypto.spec.SecretKeySpec;

/**
 * End-to-end cryptographic helpers for Icebow Android push notifications.
 *
 * Mirrors {@code packaging/ios/notices/NotificationService.swift} and
 * {@code crates/icebow-link/src/pairing/mod.rs}:
 * <ul>
 *   <li>Per-host sealing key: {@code HMAC-SHA256(masterKey, "icebow-push-host:" + host)}</li>
 *   <li>Sealed payload: {@code base64(nonce[12] || chacha20poly1305_ciphertext || tag[16])}
 *       authenticating AAD {@code "session:<host>:<session>"}, {@code "screen:<host>"},
 *       {@code "rex:<host>"}, or {@code "app:<host>"}</li>
 *   <li>Interactive action MAC: length-prefixed {@code HMAC-SHA256(masterKey, "icebow-push-verified-v2" ...)}</li>
 * </ul>
 *
 * Uses a self-contained RFC 8439 ChaCha20-Poly1305 implementation so decryption works identically
 * across Android API 26–36 and plain JVM unit tests with zero external dependencies.
 */
public final class PushCrypto {
    public static final String ANSWERED_HERE = "dev.icebow.app.asks";
    public static final String KEY_FILE = "notices.key";
    public static final long MAX_REPLAY_WINDOW_SECONDS = 15L * 60L;

    private static final BigInteger P1305 = BigInteger.ONE.shiftLeft(130).subtract(BigInteger.valueOf(5));
    private static final BigInteger CLAMP_MASK = new BigInteger("0ffffffc0ffffffc0ffffffc0fffffff", 16);
    private static final BigInteger MASK_128 = BigInteger.ONE.shiftLeft(128).subtract(BigInteger.ONE);

    private PushCrypto() {}

    public static byte[] loadMasterKey(File filesDir) {
        if (filesDir == null) {
            return null;
        }
        File file = new File(filesDir, KEY_FILE);
        if (!file.isFile() || file.length() != 32) {
            return null;
        }
        byte[] key = new byte[32];
        try (FileInputStream in = new FileInputStream(file)) {
            int offset = 0;
            while (offset < key.length) {
                int n = in.read(key, offset, key.length - offset);
                if (n < 0) {
                    return null;
                }
                offset += n;
            }
            return key;
        } catch (IOException ignored) {
            return null;
        }
    }

    public static byte[] aad(String opens, String host, String session) {
        if (opens == null || host == null || host.isEmpty()) {
            return null;
        }
        switch (opens) {
            case "session":
                if (session == null || session.isEmpty()) {
                    return null;
                }
                return ("session:" + host + ":" + session).getBytes(StandardCharsets.UTF_8);
            case "screen":
                return ("screen:" + host).getBytes(StandardCharsets.UTF_8);
            case "rex":
                return ("rex:" + host).getBytes(StandardCharsets.UTF_8);
            case "app":
                return ("app:" + host).getBytes(StandardCharsets.UTF_8);
            default:
                return null;
        }
    }

    public static byte[] deriveHostKey(byte[] masterKey, String host) {
        if (masterKey == null || masterKey.length != 32 || host == null || host.isEmpty()) {
            return null;
        }
        return hmacSha256(masterKey, ("icebow-push-host:" + host).getBytes(StandardCharsets.UTF_8));
    }

    public static String actionTag(
            byte[] masterKey, String host, String session, String request, String allow, String deny) {
        if (masterKey == null || masterKey.length != 32) {
            return null;
        }
        String[] fields = new String[] {host, session, request, allow, deny};
        for (String field : fields) {
            if (field == null) {
                return null;
            }
        }
        try {
            Mac mac = Mac.getInstance("HmacSHA256");
            mac.init(new SecretKeySpec(masterKey, "HmacSHA256"));
            mac.update("icebow-push-verified-v2".getBytes(StandardCharsets.UTF_8));
            for (String field : fields) {
                byte[] utf8 = field.getBytes(StandardCharsets.UTF_8);
                mac.update((":" + utf8.length + ":").getBytes(StandardCharsets.UTF_8));
                mac.update(utf8);
            }
            return toLowerHex(mac.doFinal());
        } catch (GeneralSecurityException e) {
            return null;
        }
    }

    public static Map<String, String> openSealed(String sealedBase64, byte[] masterKey, String host, byte[] aad) {
        return openSealed(sealedBase64, masterKey, host, aad, System.currentTimeMillis() / 1000L);
    }

    public static Map<String, String> openSealed(
            String sealedBase64, byte[] masterKey, String host, byte[] aad, long nowEpochSeconds) {
        if (sealedBase64 == null || sealedBase64.isEmpty() || masterKey == null || host == null || aad == null) {
            return null;
        }
        byte[] combined;
        try {
            combined = Base64.getDecoder().decode(sealedBase64);
        } catch (IllegalArgumentException e) {
            return null;
        }
        if (combined.length < 12 + 16) {
            return null;
        }
        byte[] nonce = Arrays.copyOfRange(combined, 0, 12);
        byte[] ciphertextWithTag = Arrays.copyOfRange(combined, 12, combined.length);
        byte[] hostKey = deriveHostKey(masterKey, host);
        if (hostKey == null) {
            return null;
        }
        byte[] plaintext = openChaCha20Poly1305(hostKey, nonce, ciphertextWithTag, aad);
        if (plaintext == null) {
            return null;
        }
        Map<String, String> parsed = parseFlatStringJsonObject(new String(plaintext, StandardCharsets.UTF_8));
        if (parsed == null) {
            return null;
        }
        String rawIat = parsed.get("iat");
        if (rawIat == null || rawIat.isEmpty()) {
            return null;
        }
        long iat;
        try {
            iat = Long.parseLong(rawIat);
        } catch (NumberFormatException e) {
            return null;
        }
        if (Math.abs(nowEpochSeconds - iat) > MAX_REPLAY_WINDOW_SECONDS) {
            return null;
        }
        return parsed;
    }

    /**
     * Decrypts and verifies RFC 8439 ChaCha20-Poly1305 ciphertext with appended 16-byte tag.
     * Returns {@code null} if authentication fails.
     */
    public static byte[] openChaCha20Poly1305(byte[] key, byte[] nonce12, byte[] ciphertextWithTag, byte[] aad) {
        if (key == null || key.length != 32 || nonce12 == null || nonce12.length != 12) {
            return null;
        }
        if (ciphertextWithTag == null || ciphertextWithTag.length < 16) {
            return null;
        }
        if (aad == null) {
            aad = new byte[0];
        }
        int ctLen = ciphertextWithTag.length - 16;
        byte[] ciphertext = Arrays.copyOfRange(ciphertextWithTag, 0, ctLen);
        byte[] givenTag = Arrays.copyOfRange(ciphertextWithTag, ctLen, ciphertextWithTag.length);

        byte[] block0 = chacha20Block(key, 0, nonce12);
        byte[] polyKey = Arrays.copyOfRange(block0, 0, 32);
        byte[] expectedTag = poly1305AeadTag(polyKey, aad, ciphertext);
        if (!constantTimeEquals(givenTag, expectedTag)) {
            return null;
        }
        return chacha20Xor(key, 1, nonce12, ciphertext);
    }

    private static byte[] chacha20Xor(byte[] key, int counter, byte[] nonce12, byte[] input) {
        byte[] out = new byte[input.length];
        int blockCounter = counter;
        int offset = 0;
        while (offset < input.length) {
            byte[] keystream = chacha20Block(key, blockCounter, nonce12);
            blockCounter++;
            int take = Math.min(64, input.length - offset);
            for (int i = 0; i < take; i++) {
                out[offset + i] = (byte) (input[offset + i] ^ keystream[i]);
            }
            offset += take;
        }
        return out;
    }

    private static byte[] chacha20Block(byte[] key, int counter, byte[] nonce12) {
        int[] state = new int[16];
        state[0] = 0x61707865;
        state[1] = 0x3320646e;
        state[2] = 0x79622d32;
        state[3] = 0x6b206574;
        for (int i = 0; i < 8; i++) {
            state[4 + i] = loadLe32(key, i * 4);
        }
        state[12] = counter;
        state[13] = loadLe32(nonce12, 0);
        state[14] = loadLe32(nonce12, 4);
        state[15] = loadLe32(nonce12, 8);

        int[] working = Arrays.copyOf(state, 16);
        for (int round = 0; round < 10; round++) {
            quarterRound(working, 0, 4, 8, 12);
            quarterRound(working, 1, 5, 9, 13);
            quarterRound(working, 2, 6, 10, 14);
            quarterRound(working, 3, 7, 11, 15);
            quarterRound(working, 0, 5, 10, 15);
            quarterRound(working, 1, 6, 11, 12);
            quarterRound(working, 2, 7, 8, 13);
            quarterRound(working, 3, 4, 9, 14);
        }
        byte[] out = new byte[64];
        for (int i = 0; i < 16; i++) {
            storeLe32(out, i * 4, working[i] + state[i]);
        }
        return out;
    }

    private static void quarterRound(int[] x, int a, int b, int c, int d) {
        x[a] += x[b];
        x[d] = Integer.rotateLeft(x[d] ^ x[a], 16);
        x[c] += x[d];
        x[b] = Integer.rotateLeft(x[b] ^ x[c], 12);
        x[a] += x[b];
        x[d] = Integer.rotateLeft(x[d] ^ x[a], 8);
        x[c] += x[d];
        x[b] = Integer.rotateLeft(x[b] ^ x[c], 7);
    }

    private static byte[] poly1305AeadTag(byte[] otk32, byte[] aad, byte[] ciphertext) {
        int aadPad = (16 - (aad.length % 16)) % 16;
        int ctPad = (16 - (ciphertext.length % 16)) % 16;
        byte[] macData = new byte[aad.length + aadPad + ciphertext.length + ctPad + 16];
        int pos = 0;
        System.arraycopy(aad, 0, macData, pos, aad.length);
        pos += aad.length + aadPad;
        System.arraycopy(ciphertext, 0, macData, pos, ciphertext.length);
        pos += ciphertext.length + ctPad;
        storeLe64(macData, pos, aad.length);
        storeLe64(macData, pos + 8, ciphertext.length);
        return poly1305Mac(otk32, macData);
    }

    private static byte[] poly1305Mac(byte[] key32, byte[] msg) {
        BigInteger r = fromLittleEndianUnsigned(key32, 0, 16).and(CLAMP_MASK);
        BigInteger s = fromLittleEndianUnsigned(key32, 16, 16);
        BigInteger acc = BigInteger.ZERO;
        for (int offset = 0; offset < msg.length; offset += 16) {
            int len = Math.min(16, msg.length - offset);
            byte[] block = new byte[len + 1];
            System.arraycopy(msg, offset, block, 0, len);
            block[len] = 1;
            BigInteger n = fromLittleEndianUnsigned(block, 0, block.length);
            acc = acc.add(n).multiply(r).mod(P1305);
        }
        acc = acc.add(s).and(MASK_128);
        return toLittleEndian16(acc);
    }

    private static BigInteger fromLittleEndianUnsigned(byte[] src, int offset, int len) {
        byte[] be = new byte[len];
        for (int i = 0; i < len; i++) {
            be[len - 1 - i] = src[offset + i];
        }
        return new BigInteger(1, be);
    }

    private static byte[] toLittleEndian16(BigInteger value) {
        byte[] be = value.toByteArray();
        byte[] le = new byte[16];
        for (int i = 0; i < 16; i++) {
            int beIdx = be.length - 1 - i;
            if (beIdx >= 0) {
                le[i] = be[beIdx];
            }
        }
        return le;
    }

    private static int loadLe32(byte[] buf, int off) {
        return (buf[off] & 0xff)
                | ((buf[off + 1] & 0xff) << 8)
                | ((buf[off + 2] & 0xff) << 16)
                | ((buf[off + 3] & 0xff) << 24);
    }

    private static void storeLe32(byte[] buf, int off, int value) {
        buf[off] = (byte) value;
        buf[off + 1] = (byte) (value >>> 8);
        buf[off + 2] = (byte) (value >>> 16);
        buf[off + 3] = (byte) (value >>> 24);
    }

    private static void storeLe64(byte[] buf, int off, long value) {
        for (int i = 0; i < 8; i++) {
            buf[off + i] = (byte) (value >>> (8 * i));
        }
    }

    private static boolean constantTimeEquals(byte[] a, byte[] b) {
        if (a == null || b == null || a.length != b.length) {
            return false;
        }
        int diff = 0;
        for (int i = 0; i < a.length; i++) {
            diff |= (a[i] ^ b[i]);
        }
        return diff == 0;
    }

    private static byte[] hmacSha256(byte[] key, byte[] message) {
        try {
            Mac mac = Mac.getInstance("HmacSHA256");
            mac.init(new SecretKeySpec(key, "HmacSHA256"));
            return mac.doFinal(message);
        } catch (GeneralSecurityException e) {
            return null;
        }
    }

    public static String toLowerHex(byte[] bytes) {
        char[] hex = "0123456789abcdef".toCharArray();
        char[] out = new char[bytes.length * 2];
        for (int i = 0; i < bytes.length; i++) {
            int v = bytes[i] & 0xff;
            out[i * 2] = hex[v >>> 4];
            out[i * 2 + 1] = hex[v & 0x0f];
        }
        return new String(out);
    }

    /**
     * Parses a JSON object and returns all top-level string fields (skipping non-string values).
     * Returns {@code null} if {@code json} is not a valid JSON object.
     */
    public static Map<String, String> parseFlatStringJsonObject(String json) {
        if (json == null) {
            return null;
        }
        JsonCursor c = new JsonCursor(json);
        c.skipWs();
        if (!c.consume('{')) {
            return null;
        }
        Map<String, String> out = new HashMap<>();
        c.skipWs();
        if (c.consume('}')) {
            c.skipWs();
            return c.eof() ? out : null;
        }
        while (true) {
            c.skipWs();
            String key = c.readString();
            if (key == null) {
                return null;
            }
            c.skipWs();
            if (!c.consume(':')) {
                return null;
            }
            c.skipWs();
            if (c.peek() == '"') {
                String value = c.readString();
                if (value == null) {
                    return null;
                }
                out.put(key, value);
            } else if ("iat".equals(key)) {
                String num = c.readIntegerString();
                if (num == null) {
                    return null;
                }
                out.put(key, num);
            } else if (!c.skipValue(0)) {
                return null;
            }
            c.skipWs();
            if (c.consume('}')) {
                c.skipWs();
                return c.eof() ? out : null;
            }
            if (!c.consume(',')) {
                return null;
            }
        }
    }

    private static final class JsonCursor {
        private final String s;
        private int pos;

        JsonCursor(String s) {
            this.s = s;
        }

        boolean eof() {
            return pos >= s.length();
        }

        char peek() {
            return pos < s.length() ? s.charAt(pos) : '\0';
        }

        void skipWs() {
            while (pos < s.length()) {
                char ch = s.charAt(pos);
                if (ch == ' ' || ch == '\t' || ch == '\r' || ch == '\n') {
                    pos++;
                } else {
                    break;
                }
            }
        }

        boolean consume(char expected) {
            if (pos < s.length() && s.charAt(pos) == expected) {
                pos++;
                return true;
            }
            return false;
        }

        String readString() {
            if (!consume('"')) {
                return null;
            }
            StringBuilder sb = new StringBuilder();
            while (pos < s.length()) {
                char ch = s.charAt(pos++);
                if (ch == '"') {
                    return sb.toString();
                }
                if (ch < 0x20) {
                    return null;
                }
                if (ch == '\\') {
                    if (pos >= s.length()) {
                        return null;
                    }
                    char esc = s.charAt(pos++);
                    switch (esc) {
                        case '"':
                        case '\\':
                        case '/':
                            sb.append(esc);
                            break;
                        case 'b':
                            sb.append('\b');
                            break;
                        case 'f':
                            sb.append('\f');
                            break;
                        case 'n':
                            sb.append('\n');
                            break;
                        case 'r':
                            sb.append('\r');
                            break;
                        case 't':
                            sb.append('\t');
                            break;
                        case 'u':
                            if (pos + 4 > s.length()) {
                                return null;
                            }
                            int code = parseHex4(s, pos);
                            if (code < 0) {
                                return null;
                            }
                            pos += 4;
                            sb.append((char) code);
                            break;
                        default:
                            return null;
                    }
                } else {
                    sb.append(ch);
                }
            }
            return null;
        }

        String readIntegerString() {
            skipWs();
            int start = pos;
            if (!eof() && peek() == '-') {
                pos++;
            }
            int digitsStart = pos;
            while (!eof()) {
                char c = s.charAt(pos);
                if (c >= '0' && c <= '9') {
                    pos++;
                } else {
                    break;
                }
            }
            if (pos == digitsStart) {
                return null;
            }
            return s.substring(start, pos);
        }

        boolean skipValue(int depth) {
            if (depth > 32) {
                return false;
            }
            skipWs();
            if (eof()) {
                return false;
            }
            char ch = peek();
            if (ch == '"') {
                return readString() != null;
            }
            if (ch == '{') {
                pos++;
                skipWs();
                if (consume('}')) {
                    return true;
                }
                while (true) {
                    skipWs();
                    if (readString() == null) {
                        return false;
                    }
                    skipWs();
                    if (!consume(':') || !skipValue(depth + 1)) {
                        return false;
                    }
                    skipWs();
                    if (consume('}')) {
                        return true;
                    }
                    if (!consume(',')) {
                        return false;
                    }
                }
            }
            if (ch == '[') {
                pos++;
                skipWs();
                if (consume(']')) {
                    return true;
                }
                while (true) {
                    if (!skipValue(depth + 1)) {
                        return false;
                    }
                    skipWs();
                    if (consume(']')) {
                        return true;
                    }
                    if (!consume(',')) {
                        return false;
                    }
                }
            }
            if (s.startsWith("true", pos)) {
                pos += 4;
                return true;
            }
            if (s.startsWith("false", pos)) {
                pos += 5;
                return true;
            }
            if (s.startsWith("null", pos)) {
                pos += 4;
                return true;
            }
            int start = pos;
            if (ch == '-') {
                pos++;
            }
            while (pos < s.length()) {
                char c = s.charAt(pos);
                if ((c >= '0' && c <= '9') || c == '.' || c == 'e' || c == 'E' || c == '+' || c == '-') {
                    pos++;
                } else {
                    break;
                }
            }
            return pos > start;
        }

        private static int parseHex4(String s, int offset) {
            int val = 0;
            for (int i = 0; i < 4; i++) {
                int d = Character.digit(s.charAt(offset + i), 16);
                if (d < 0) {
                    return -1;
                }
                val = (val << 4) | d;
            }
            return val;
        }
    }
}
