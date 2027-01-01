package dev.icebow.app.notices;

import java.nio.charset.StandardCharsets;
import java.util.List;
import java.util.Objects;

/**
 * Pure-Java grouping constants, notification identity types, and tag/summary predicates for
 * Icebow's Android notifications, kept free of {@code android.*} imports so JVM unit tests can
 * exercise them without Android stubs.
 */
public final class NoticeGrouping {
    public static final String GROUP_KEY = "dev.icebow.app.notices";
    public static final String SUMMARY_TAG = "icebow:summary";
    public static final int CHILD_ID = 1001;
    public static final int SUMMARY_ID = 1002;
    private static final char[] HEX = "0123456789ABCDEF".toCharArray();

    private NoticeGrouping() {}

    static final class NoticeKey {
        final String tag;
        final int id;

        NoticeKey(String tag, int id) {
            this.tag = tag;
            this.id = id;
        }

        boolean matches(String otherTag, int otherId) {
            return id == otherId && Objects.equals(tag, otherTag);
        }
    }

    static final class ActiveNotice {
        final String group;
        final boolean groupSummary;
        final String tag;
        final int id;
        final String nonce;

        ActiveNotice(String group, boolean groupSummary, String tag, int id, String nonce) {
            this.group = group;
            this.groupSummary = groupSummary;
            this.tag = tag;
            this.id = id;
            this.nonce = nonce;
        }
    }

    static String effectivePushTag(String tag, long nowMillis) {
        return (tag != null && !tag.isEmpty()) ? tag : ("push:" + nowMillis);
    }

    static String effectiveLocalTag(String id, String session) {
        return (id != null && !id.isEmpty()) ? id : ("local:" + session);
    }

    static String effectiveLocalNoticeTag(String id) {
        return (id != null && !id.isEmpty()) ? id : "icebow";
    }

    static String effectiveSimpleTag(String tag) {
        return (tag != null && !tag.isEmpty()) ? tag : "icebow";
    }

    /**
     * Builds an injective URI for {@code Intent.setData(Uri.parse(...))} so Android's
     * {@code PendingIntent} identity ({@code Intent.filterEquals}) never aliases distinct
     * notifications even when {@code String.hashCode()} collides.
     */
    static String pendingIntentUri(String kind, String... parts) {
        StringBuilder sb = new StringBuilder("icebow-notice://");
        sb.append(percentEncode(kind != null ? kind : ""));
        if (parts != null) {
            for (String part : parts) {
                sb.append('/').append(percentEncode(part != null ? part : ""));
            }
        }
        return sb.toString();
    }

    private static String percentEncode(String value) {
        byte[] utf8 = value.getBytes(StandardCharsets.UTF_8);
        StringBuilder out = new StringBuilder(utf8.length);
        for (byte b : utf8) {
            int c = b & 0xff;
            if ((c >= 'a' && c <= 'z')
                    || (c >= 'A' && c <= 'Z')
                    || (c >= '0' && c <= '9')
                    || c == '-'
                    || c == '_'
                    || c == '.'
                    || c == '~') {
                out.append((char) c);
            } else {
                out.append('%');
                out.append(HEX[c >>> 4]);
                out.append(HEX[c & 0x0f]);
            }
        }
        return out.toString();
    }

    /**
     * Returns whether {@code notice} represents a live non-summary child in Icebow's shared
     * notification group after excluding {@code excluded} (and, when {@code excludedNonce} is
     * non-empty, only the specific instance carrying that nonce so a newer replacement with the
     * same tag keeps the group summary alive).
     */
    static boolean isRemainingGroupChild(ActiveNotice notice, NoticeKey excluded, String excludedNonce) {
        if (notice == null || !GROUP_KEY.equals(notice.group)) {
            return false;
        }
        if (notice.groupSummary || (notice.id == SUMMARY_ID && SUMMARY_TAG.equals(notice.tag))) {
            return false;
        }
        if (excluded != null && excluded.matches(notice.tag, notice.id)) {
            if (excludedNonce == null || excludedNonce.isEmpty()) {
                return false;
            }
            return !excludedNonce.equals(notice.nonce);
        }
        return true;
    }

    static boolean shouldCancelSummary(List<ActiveNotice> active, NoticeKey excluded, String excludedNonce) {
        if (active == null) {
            return true;
        }
        for (ActiveNotice notice : active) {
            if (isRemainingGroupChild(notice, excluded, excludedNonce)) {
                return false;
            }
        }
        return true;
    }
}
