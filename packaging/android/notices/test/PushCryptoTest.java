package dev.icebow.app.notices;

import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.Base64;
import java.util.Collections;
import java.util.List;
import java.util.Map;

/**
 * JVM unit tests for {@link PushCrypto} and {@link NoticeGrouping}: verifies RFC 8439
 * ChaCha20-Poly1305 decryption, Icebow per-host key derivation, interactive action MAC
 * verification, AAD binding, JSON string decoding, and Android notification group reconciliation.
 */
public final class PushCryptoTest {
    public static void main(String[] args) {
        testRfc8439Vector();
        testJsonParser();
        testActionTagAndAad();
        testNotificationTagFallbacks();
        testPendingIntentUriAvoidsHashCollisions();
        testGroupSummaryReconciliation();
        testDismissedNoncePreservesReplacement();
        System.out.println("PushCryptoTest: all checks passed");
    }

    private static void testRfc8439Vector() {
        // RFC 8439 Section 2.8.2 AEAD_CHACHA20_POLY1305 test vector.
        byte[] key = fromHex("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f");
        byte[] nonce = fromHex("070000004041424344454647");
        byte[] aad = fromHex("50515253c0c1c2c3c4c5c6c7");
        byte[] ct = fromHex(
                "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6"
                        + "3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36"
                        + "92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc"
                        + "3ff4def08e4b7a9de576d26586cec64b6116");
        byte[] tag = fromHex("1ae10b594f09e26a7e902ecbd0600691");
        byte[] combined = new byte[ct.length + tag.length];
        System.arraycopy(ct, 0, combined, 0, ct.length);
        System.arraycopy(tag, 0, combined, ct.length, tag.length);

        byte[] opened = PushCrypto.openChaCha20Poly1305(key, nonce, combined, aad);
        assertTrue(opened != null, "RFC 8439 vector must decrypt");
        String text = new String(opened, StandardCharsets.UTF_8);
        assertEquals(
                "Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.",
                text);

        // Tampering with AAD must fail authentication.
        byte[] badAad = Arrays.copyOf(aad, aad.length);
        badAad[0] ^= 1;
        assertTrue(PushCrypto.openChaCha20Poly1305(key, nonce, combined, badAad) == null, "tampered AAD must fail");

        // Tampering with tag must fail authentication.
        byte[] badTag = Arrays.copyOf(combined, combined.length);
        badTag[badTag.length - 1] ^= 1;
        assertTrue(PushCrypto.openChaCha20Poly1305(key, nonce, badTag, aad) == null, "tampered tag must fail");
    }

    private static void testJsonParser() {
        String json = "{\"title\":\"Ship \\\"Android\\\" push\",\"body\":\"Done \\u00b7 Ready\",\"nested\":{\"a\":1},\"flag\":true,\"category\":\"dev.icebow.app.asks\",\"request\":\"r1\",\"allow\":\"yes\",\"deny\":\"no\"}";
        Map<String, String> parsed = PushCrypto.parseFlatStringJsonObject(json);
        assertTrue(parsed != null, "valid JSON object must parse");
        assertEquals("Ship \"Android\" push", parsed.get("title"));
        assertEquals("Done \u00b7 Ready", parsed.get("body"));
        assertEquals("dev.icebow.app.asks", parsed.get("category"));
        assertEquals("r1", parsed.get("request"));
        assertEquals("yes", parsed.get("allow"));
        assertEquals("no", parsed.get("deny"));
        assertTrue(PushCrypto.parseFlatStringJsonObject("not json") == null, "invalid JSON returns null");
        assertTrue(PushCrypto.parseFlatStringJsonObject("[1,2]") == null, "JSON array returns null");
    }

    private static void testActionTagAndAad() {
        assertEquals("session:h1:w7", new String(PushCrypto.aad("session", "h1", "w7"), StandardCharsets.UTF_8));
        assertEquals("screen:h1", new String(PushCrypto.aad("screen", "h1", null), StandardCharsets.UTF_8));
        assertEquals("rex:h1", new String(PushCrypto.aad("rex", "h1", null), StandardCharsets.UTF_8));
        assertEquals("app:h1", new String(PushCrypto.aad("app", "h1", null), StandardCharsets.UTF_8));
        assertTrue(PushCrypto.aad("session", "h1", "") == null, "session AAD requires session id");

        byte[] master = new byte[32];
        Arrays.fill(master, (byte) 0x2a);
        String tag1 = PushCrypto.actionTag(master, "h1", "w7", "r1:yes", "no", "deny");
        String tag2 = PushCrypto.actionTag(master, "h1", "w7", "r1", "yes:no", "deny");
        assertTrue(tag1 != null && tag1.length() == 64, "action tag is 64 lowercase hex chars");
        assertTrue(!tag1.equals(tag2), "length-prefixed domain separation prevents field ambiguity");

        // Verify openSealed rejects malformed base64 and short ciphertexts cleanly.
        assertTrue(PushCrypto.openSealed("not-base64!", master, "h1", PushCrypto.aad("rex", "h1", null)) == null,
                "invalid base64 must return null");
        assertTrue(
                PushCrypto.openSealed(
                                Base64.getEncoder().encodeToString(new byte[10]),
                                master,
                                "h1",
                                PushCrypto.aad("rex", "h1", null))
                        == null,
                "too-short sealed payload must return null");
    }

    private static void testNotificationTagFallbacks() {
        assertEquals("dev.icebow.app.notices", NoticeGrouping.GROUP_KEY);
        assertEquals("icebow:summary", NoticeGrouping.SUMMARY_TAG);
        assertEquals(1002, NoticeGrouping.SUMMARY_ID);
        assertTrue(NoticeGrouping.SUMMARY_ID != NoticeGrouping.CHILD_ID, "summary id must differ from child id");

        assertEquals("s1@h1", NoticeGrouping.effectivePushTag("s1@h1", 1234L));
        assertEquals("push:1234", NoticeGrouping.effectivePushTag("", 1234L));
        assertEquals("session:w7:/tmp", NoticeGrouping.effectiveLocalTag("session:w7:/tmp", "w7"));
        assertEquals("local:w7", NoticeGrouping.effectiveLocalTag("", "w7"));
        assertEquals("plugin:linear:6:eng-41:/tmp", NoticeGrouping.effectiveLocalNoticeTag("plugin:linear:6:eng-41:/tmp"));
        assertEquals("icebow", NoticeGrouping.effectiveLocalNoticeTag(""));
        assertEquals("unanswered", NoticeGrouping.effectiveSimpleTag("unanswered"));
        assertEquals("icebow", NoticeGrouping.effectiveSimpleTag(""));
    }

    private static void testPendingIntentUriAvoidsHashCollisions() {
        String tagA = "plugin:linear:2:an:/Users/ada/.icebow/hosts/studio";
        String tagB = "plugin:linear:2:c0:/Users/ada/.icebow/hosts/studio";
        assertEquals(tagA.hashCode(), tagB.hashCode());

        String openA = NoticeGrouping.pendingIntentUri("open", tagA);
        String openB = NoticeGrouping.pendingIntentUri("open", tagB);
        assertTrue(!openA.equals(openB), "colliding hashCode tags must yield distinct open PendingIntent URIs");
        assertEquals(openA, NoticeGrouping.pendingIntentUri("open", tagA));

        String dismissA = NoticeGrouping.pendingIntentUri("dismiss", tagA, "1001");
        String dismissB = NoticeGrouping.pendingIntentUri("dismiss", tagB, "1001");
        assertTrue(!dismissA.equals(dismissB), "colliding hashCode tags must yield distinct dismiss URIs");
        assertTrue(!openA.equals(dismissA), "open and dismiss URIs must remain distinct");

        String actionA = NoticeGrouping.pendingIntentUri("action", "a/b", "r1", "allow");
        String actionB = NoticeGrouping.pendingIntentUri("action", "a", "b/r1", "allow");
        assertTrue(!actionA.equals(actionB), "percent-encoding must prevent path boundary collisions");
    }

    private static void testGroupSummaryReconciliation() {
        NoticeGrouping.ActiveNotice summaryByFlag = new NoticeGrouping.ActiveNotice(
                NoticeGrouping.GROUP_KEY, true, NoticeGrouping.SUMMARY_TAG, NoticeGrouping.SUMMARY_ID, null);
        NoticeGrouping.ActiveNotice summaryById = new NoticeGrouping.ActiveNotice(
                NoticeGrouping.GROUP_KEY, false, NoticeGrouping.SUMMARY_TAG, NoticeGrouping.SUMMARY_ID, null);
        NoticeGrouping.ActiveNotice childOne = new NoticeGrouping.ActiveNotice(
                NoticeGrouping.GROUP_KEY, false, "s1@h1", NoticeGrouping.CHILD_ID, "nonce-1");
        NoticeGrouping.ActiveNotice childTwo = new NoticeGrouping.ActiveNotice(
                NoticeGrouping.GROUP_KEY, false, "s2@h1", NoticeGrouping.CHILD_ID, "nonce-2");
        NoticeGrouping.ActiveNotice ungrouped = new NoticeGrouping.ActiveNotice(null, false, "other", 1, null);
        NoticeGrouping.ActiveNotice nshSilent =
                new NoticeGrouping.ActiveNotice("com.longbridge.nsh.silent", false, "other", 1, null);
        NoticeGrouping.NoticeKey cancelChildOne = new NoticeGrouping.NoticeKey("s1@h1", NoticeGrouping.CHILD_ID);

        assertTrue(
                NoticeGrouping.shouldCancelSummary(Collections.singletonList(summaryByFlag), cancelChildOne, null),
                "summary flagged with FLAG_GROUP_SUMMARY must not keep summary alive");
        assertTrue(
                NoticeGrouping.shouldCancelSummary(Collections.singletonList(summaryById), cancelChildOne, null),
                "summary tag/id must not keep summary alive");
        assertTrue(
                NoticeGrouping.shouldCancelSummary(Arrays.asList(summaryByFlag, childOne), cancelChildOne, null),
                "explicit cancel must exclude the cancelled child while nm.cancel settles");
        assertTrue(
                !NoticeGrouping.shouldCancelSummary(
                        Arrays.asList(summaryByFlag, childOne, childTwo), cancelChildOne, null),
                "another active child in Icebow group must keep summary alive");
        assertTrue(
                NoticeGrouping.shouldCancelSummary(Arrays.asList(summaryByFlag, ungrouped, nshSilent), null, null),
                "foreground reconcile must cancel orphan summary when only non-Icebow notices exist");
        assertTrue(
                !NoticeGrouping.shouldCancelSummary(Arrays.asList(summaryByFlag, childTwo), null, null),
                "foreground reconcile must keep summary when an Icebow child is active");
    }

    private static void testDismissedNoncePreservesReplacement() {
        NoticeGrouping.ActiveNotice summary = new NoticeGrouping.ActiveNotice(
                NoticeGrouping.GROUP_KEY, true, NoticeGrouping.SUMMARY_TAG, NoticeGrouping.SUMMARY_ID, null);
        NoticeGrouping.ActiveNotice oldChild = new NoticeGrouping.ActiveNotice(
                NoticeGrouping.GROUP_KEY, false, "s1@h1", NoticeGrouping.CHILD_ID, "nonce-old");
        NoticeGrouping.ActiveNotice replacedChild = new NoticeGrouping.ActiveNotice(
                NoticeGrouping.GROUP_KEY, false, "s1@h1", NoticeGrouping.CHILD_ID, "nonce-new");
        NoticeGrouping.NoticeKey key = new NoticeGrouping.NoticeKey("s1@h1", NoticeGrouping.CHILD_ID);

        List<NoticeGrouping.ActiveNotice> withOld = Arrays.asList(summary, oldChild);
        assertTrue(
                NoticeGrouping.shouldCancelSummary(withOld, key, "nonce-old"),
                "dismissing the matching child nonce must prune the orphan summary");

        List<NoticeGrouping.ActiveNotice> withReplacement = Arrays.asList(summary, replacedChild);
        assertTrue(
                !NoticeGrouping.shouldCancelSummary(withReplacement, key, "nonce-old"),
                "stale dismiss broadcast must not cancel summary for a newer replacement child");
    }

    private static byte[] fromHex(String hex) {
        byte[] out = new byte[hex.length() / 2];
        for (int i = 0; i < out.length; i++) {
            out[i] = (byte) Integer.parseInt(hex.substring(i * 2, i * 2 + 2), 16);
        }
        return out;
    }

    private static void assertTrue(boolean cond, String msg) {
        if (!cond) {
            throw new AssertionError(msg);
        }
    }

    private static void assertEquals(Object expected, Object actual) {
        if (!String.valueOf(expected).equals(String.valueOf(actual))) {
            throw new AssertionError("expected <" + expected + "> but got <" + actual + ">");
        }
    }
}
