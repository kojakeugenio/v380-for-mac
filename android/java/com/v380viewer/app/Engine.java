package com.v380viewer.app;

/** The Rust engine: it talks to the camera and serves the page inside this phone. */
final class Engine {
    static { System.loadLibrary("v380viewer"); }
    /** Must come before the other calls: gives the engine this app's context and a private folder for the pairing. */
    private static native void prepare(android.content.Context app, String folder);
    private static boolean ready;
    static synchronized void ready(android.content.Context c) {
        if (!ready) prepare(c.getApplicationContext(), c.getFilesDir().getPath());
        ready = true;
    }
    /** Returns the page's address, or null if it could not start. */
    static native String start(String folder);
    static native void active(boolean on);
    /** Save one camera picture as still.mp4 in `out`. Returns null, or what went wrong. */
    static native String still(String folder, String out);
    /** Seal the saved V380 login with a key that never leaves this phone's key store. The engine calls these two. */
    static byte[] seal(byte[] plain) throws Exception {
        javax.crypto.Cipher c = javax.crypto.Cipher.getInstance("AES/GCM/NoPadding");
        c.init(javax.crypto.Cipher.ENCRYPT_MODE, key());
        byte[] nonce = c.getIV(), sealed = c.doFinal(plain), out = java.util.Arrays.copyOf(nonce, nonce.length + sealed.length);
        System.arraycopy(sealed, 0, out, nonce.length, sealed.length);
        return out;
    }
    static byte[] open(byte[] sealed) throws Exception {
        javax.crypto.Cipher c = javax.crypto.Cipher.getInstance("AES/GCM/NoPadding");
        c.init(javax.crypto.Cipher.DECRYPT_MODE, key(), new javax.crypto.spec.GCMParameterSpec(128, sealed, 0, 12));
        return c.doFinal(sealed, 12, sealed.length - 12);
    }
    private static synchronized java.security.Key key() throws Exception {
        java.security.KeyStore store = java.security.KeyStore.getInstance("AndroidKeyStore");
        store.load(null);
        java.security.Key k = store.getKey("v380-login", null);
        if (k != null) return k;
        javax.crypto.KeyGenerator g = javax.crypto.KeyGenerator.getInstance("AES", "AndroidKeyStore");
        g.init(new android.security.keystore.KeyGenParameterSpec.Builder("v380-login", 3)      // encrypt and decrypt
            .setBlockModes("GCM").setEncryptionPaddings("NoPadding").setKeySize(256).build());
        return g.generateKey();
    }
    /** Where the settings and recordings are kept. */
    static java.io.File folder(android.content.Context c) {
        java.io.File f = c.getExternalFilesDir(null);
        return f != null ? f : c.getFilesDir();
    }
}
