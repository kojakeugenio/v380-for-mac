package com.v380viewer.app;

import android.Manifest;
import android.app.Activity;
import android.app.PictureInPictureParams;
import android.content.ContentValues;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.provider.MediaStore;
import android.util.Rational;
import android.view.View;
import android.view.WindowManager;
import android.webkit.*;
import android.widget.FrameLayout;
import android.widget.Toast;
import java.io.*;
import java.net.HttpURLConnection;
import java.net.URL;

public class MainActivity extends Activity {
    static final String OPEN = "com.v380viewer.app.OPEN_";      // the widget's shortcuts
    private static final int MICROPHONE = 1;
    private String wanted, code;
    private boolean loaded, shown;
    private FrameLayout root;
    private WebView web;
    private View full;
    private WebChromeClient.CustomViewCallback fullDone;
    private PermissionRequest asking;
    // App lock: the page and the camera stay off until the phone itself has checked who is there.
    private static final int UNLOCK = 2;
    private boolean locked, checking, started, ask;
    private View cover;
    private Runnable passed;
    private java.util.function.Consumer<String> refused;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        root = new FrameLayout(this);
        web = new WebView(this);
        root.addView(web);
        setContentView(root);
        web.setBackgroundColor(0xff0d100f);
        cover = cover();
        root.addView(cover, new FrameLayout.LayoutParams(-1, -1));
        lock(locks());
        WebSettings s = web.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        s.setMediaPlaybackRequiresUserGesture(false);
        s.setAllowFileAccess(false);
        s.setAllowContentAccess(false);
        Engine.ready(this);
        String address = Engine.start(Engine.folder(this).getPath());
        if (address == null) {
            Toast.makeText(this, "v380 Viewer could not start. Restart your phone and try again.", Toast.LENGTH_LONG).show();
            finish();
            return;
        }
        final String home = address.substring(0, address.indexOf("/?") + 1);
        web.setWebViewClient(new WebViewClient() {
            @Override public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest r) { return !r.getUrl().toString().startsWith(home); }
            @Override public void onPageFinished(WebView v, String url) { loaded = true; go(); }
            @Override public boolean onRenderProcessGone(WebView v, RenderProcessGoneDetail d) { recreate(); return true; }
        });
        web.setWebChromeClient(new WebChromeClient() {
            @Override public void onPermissionRequest(PermissionRequest r) {
                String[] wanted = r.getResources();
                if (!r.getOrigin().toString().startsWith(home.substring(0, home.length() - 1)) || wanted.length != 1
                        || !PermissionRequest.RESOURCE_AUDIO_CAPTURE.equals(wanted[0])) { r.deny(); return; }
                if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) { r.grant(wanted); return; }
                asking = r;
                requestPermissions(new String[]{Manifest.permission.RECORD_AUDIO}, MICROPHONE);
            }
            @Override public void onShowCustomView(View v, CustomViewCallback done) {
                if (full != null) { done.onCustomViewHidden(); return; }
                full = v;
                fullDone = done;
                root.addView(v, new FrameLayout.LayoutParams(-1, -1));
                web.setVisibility(View.INVISIBLE);
                root.setSystemUiVisibility(View.SYSTEM_UI_FLAG_FULLSCREEN | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY);
            }
            @Override public void onHideCustomView() { leaveFull(); }
        });
        web.setDownloadListener((url, agent, disposition, type, size) -> {
            if (url.startsWith(home)) new Thread(() -> save(url, URLUtil.guessFileName(url, disposition, type), type)).start();
        });
        web.addJavascriptInterface(new Phone(), "phone");
        web.loadUrl(address);
        if (state == null && (getIntent().getFlags() & Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) == 0) want(getIntent());
    }
    private boolean locks() { return getPreferences(MODE_PRIVATE).getBoolean("lock", false); }
    private View cover() {
        android.widget.LinearLayout box = new android.widget.LinearLayout(this);
        box.setOrientation(android.widget.LinearLayout.VERTICAL);
        box.setGravity(android.view.Gravity.CENTER);
        box.setBackgroundColor(0xff0d100f);
        box.setClickable(true);
        android.widget.TextView text = new android.widget.TextView(this);
        text.setText("v380 Viewer is locked");
        text.setTextColor(0xffeef1ef);
        text.setTextSize(20);
        android.widget.Button open = new android.widget.Button(this);
        open.setText("Unlock");
        open.setOnClickListener(v -> unlock());
        box.addView(text, new android.widget.LinearLayout.LayoutParams(-2, -2));
        android.widget.LinearLayout.LayoutParams p = new android.widget.LinearLayout.LayoutParams(-2, -2);
        p.topMargin = (int) (24 * getResources().getDisplayMetrics().density);
        box.addView(open, p);
        return box;
    }
    private void secure() {
        // Keeps the picture out of the list of recent apps too.
        if (locks()) getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE); else getWindow().clearFlags(WindowManager.LayoutParams.FLAG_SECURE);
    }
    private void lock(boolean on) {
        locked = on;
        secure();
        if (on) leaveFull();
        web.setVisibility(on ? View.INVISIBLE : View.VISIBLE);
        cover.setVisibility(on ? View.VISIBLE : View.GONE);
        if (on) cover.bringToFront();
        Engine.active(started && !on);
        if (!on) go();
    }
    private void unlock() {
        // The user has removed the phone's screen lock since: there is nothing left to check against.
        if (!getSystemService(android.app.KeyguardManager.class).isDeviceSecure()) { lock(false); return; }
        check("Unlock v380 Viewer", () -> lock(false), why -> { });
    }
    /** Let the phone check the fingerprint, face or screen lock. v380 Viewer never sees any of them. */
    private void check(String title, Runnable yes, java.util.function.Consumer<String> no) {
        if (checking) return;
        checking = true;
        passed = yes;
        refused = no;
        if (Build.VERSION.SDK_INT >= 30) {
            int kinds = android.hardware.biometrics.BiometricManager.Authenticators.BIOMETRIC_WEAK
                | android.hardware.biometrics.BiometricManager.Authenticators.DEVICE_CREDENTIAL;
            new android.hardware.biometrics.BiometricPrompt.Builder(this).setTitle(title).setAllowedAuthenticators(kinds).build()
                .authenticate(new android.os.CancellationSignal(), getMainExecutor(), new android.hardware.biometrics.BiometricPrompt.AuthenticationCallback() {
                    @Override public void onAuthenticationSucceeded(android.hardware.biometrics.BiometricPrompt.AuthenticationResult r) { checked(true, ""); }
                    @Override public void onAuthenticationError(int code, CharSequence why) { checked(false, why.toString()); }
                });
            return;
        }
        Intent ask = getSystemService(android.app.KeyguardManager.class).createConfirmDeviceCredentialIntent(title, null);
        if (ask == null) checked(false, "Set a screen lock in your phone's settings first."); else startActivityForResult(ask, UNLOCK);
    }
    private void checked(boolean ok, String why) {
        if (!checking) return;
        checking = false;
        Runnable yes = passed;
        java.util.function.Consumer<String> no = refused;
        passed = null;
        refused = null;
        if (ok) yes.run(); else no.accept(why.isEmpty() ? "Not unlocked." : why);
        // The user left while being asked.
        if (!ok && !started && locks()) lock(true);
    }
    @Override protected void onActivityResult(int code, int result, Intent data) {
        super.onActivityResult(code, result, data);
        if (code == UNLOCK) checked(result == RESULT_OK, "");
    }
    private void want(Intent i) {
        String a = i.getAction();
        if (a != null && a.startsWith(OPEN)) wanted = a.substring(OPEN.length());
        Uri u = i.getData();
        // A scanned pairing code. The page shows it and waits for the user to agree.
        if (Intent.ACTION_VIEW.equals(a) && u != null && "v380viewer".equals(u.getScheme()) && u.getLastPathSegment() != null
                && u.getLastPathSegment().matches("[A-Z2-7]{60,80}")) code = u.getLastPathSegment();
    }
    @Override protected void onNewIntent(Intent i) { super.onNewIntent(i); want(i); }
    @Override protected void onResume() { super.onResume(); shown = true; if (ask) { ask = false; unlock(); } go(); }
    @Override protected void onPause() { shown = false; super.onPause(); }
    @Override protected void onUserLeaveHint() {
        super.onUserLeaveHint();
        if (!loaded || !shown || locked || checking || isFinishing() || isInPictureInPictureMode()) return;
        Phone phone = new Phone();
        if (phone.canPip() && phone.autoPip()) {
            leaveFull();
            phone.pip();
        }
    }
    /** Follow the widget's shortcut once the page is there and on screen. */
    private void go() {
        if (locked) return;
        if (loaded && shown && code != null) {
            web.evaluateJavascript("window.pairWith?.('" + code + "')", null);
            code = null;
        }
        if (!loaded || !shown || wanted == null) return;
        String page = wanted;
        wanted = null;
        if (page.equals("small")) {
            // Android refuses this until the app has fully come to the front.
            web.postDelayed(() -> { Phone p = new Phone(); if (shown && !locked && p.canPip()) { showPip(true); p.pip(); } }, 400);
            return;
        }
        if (!page.equals("live") && !page.equals("playback") && !page.equals("events")) return;
        web.evaluateJavascript("document.querySelectorAll('dialog[open]').forEach(d=>d.close());location.hash='#" + page + "'", null);
    }
    /** What the page may ask of the phone. Only this app's own page is ever loaded. */
    private final class Phone {
        @JavascriptInterface public boolean canPip() { return getPackageManager().hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE); }
        @JavascriptInterface public boolean autoPip() { return getPreferences(MODE_PRIVATE).getBoolean("auto_pip", false); }
        @JavascriptInterface public void setAutoPip(boolean on) {
            getPreferences(MODE_PRIVATE).edit().putBoolean("auto_pip", on).apply();
        }
        @JavascriptInterface public boolean canLock() { return true; }
        @JavascriptInterface public boolean locks() { return MainActivity.this.locks(); }
        /** The phone checks the user first, both ways: so nobody else can turn it off, and a lock that cannot be opened is never set. */
        @JavascriptInterface public void setLock(boolean on) {
            runOnUiThread(() -> {
                if (!getSystemService(android.app.KeyguardManager.class).isDeviceSecure()) {
                    if (on) { answer(false, "Set a screen lock in your phone's settings first."); return; }
                    keep(false);
                    return;
                }
                check(on ? "Turn on app lock" : "Turn off app lock", () -> keep(on), why -> answer(false, why));
            });
        }
        private void keep(boolean on) {
            getPreferences(MODE_PRIVATE).edit().putBoolean("lock", on).apply();
            secure();
            answer(true, "");
        }
        private void answer(boolean ok, String why) { web.evaluateJavascript("window.phoneLock?.(" + ok + "," + org.json.JSONObject.quote(why) + ")", null); }
        @JavascriptInterface public String model() { return Build.MODEL; }
        @JavascriptInterface public void pip() {
            runOnUiThread(() -> {
                boolean done = false;
                try { done = enterPictureInPictureMode(new PictureInPictureParams.Builder().setAspectRatio(new Rational(16, 9)).build()); }
                catch (IllegalStateException e) { /* turned off for this app in the phone's settings */ }
                if (done) return;
                showPip(false);
                Toast.makeText(MainActivity.this, "Allow picture-in-picture for v380 Viewer in your phone's settings.", Toast.LENGTH_LONG).show();
            });
        }
    }
    private void showPip(boolean on) { web.evaluateJavascript("window.phonePip?.(" + on + ")", null); }
    @Override public void onPictureInPictureModeChanged(boolean on, Configuration c) { super.onPictureInPictureModeChanged(on, c); showPip(on); }
    private void leaveFull() {
        if (full == null) return;
        root.removeView(full);
        full = null;
        web.setVisibility(View.VISIBLE);
        root.setSystemUiVisibility(0);
        fullDone.onCustomViewHidden();
    }
    @Override public void onRequestPermissionsResult(int code, String[] names, int[] results) {
        if (code != MICROPHONE || asking == null) return;
        if (results.length > 0 && results[0] == PackageManager.PERMISSION_GRANTED) asking.grant(asking.getResources()); else asking.deny();
        asking = null;
    }
    /** Copy a snapshot or recording to the phone's Downloads. */
    private void save(String url, String name, String type) {
        String said;
        try {
            HttpURLConnection c = (HttpURLConnection) new URL(url).openConnection();
            c.setRequestProperty("Cookie", CookieManager.getInstance().getCookie(url));
            if (c.getResponseCode() != 200) throw new IOException();
            Uri item = null;
            OutputStream to;
            if (Build.VERSION.SDK_INT >= 29) {
                ContentValues v = new ContentValues();
                v.put(MediaStore.MediaColumns.DISPLAY_NAME, name);
                v.put(MediaStore.MediaColumns.MIME_TYPE, type);
                v.put(MediaStore.MediaColumns.IS_PENDING, 1);
                item = getContentResolver().insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, v);
                to = getContentResolver().openOutputStream(item);
                said = "Saved to Downloads";
            } else {
                File file = new File(getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS), name);
                to = new FileOutputStream(file);
                said = "Saved to " + file;
            }
            try (InputStream from = c.getInputStream(); OutputStream out = to) {
                byte[] b = new byte[65536];
                for (int n; (n = from.read(b)) > 0; ) out.write(b, 0, n);
            }
            if (item != null) {
                ContentValues v = new ContentValues();
                v.put(MediaStore.MediaColumns.IS_PENDING, 0);
                getContentResolver().update(item, v, null, null);
            }
        } catch (Exception e) { said = "The file could not be saved."; }
        final String text = said;
        runOnUiThread(() -> Toast.makeText(this, text, Toast.LENGTH_LONG).show());
    }
    // The camera is let go while the app is in the background; recordings are finished first.
    @Override protected void onStart() {
        super.onStart();
        started = true;
        web.onResume();
        Engine.active(!locked);
        ask = locked;
    }
    @Override protected void onStop() {
        started = false;
        web.onPause();
        Engine.active(false);
        // Asking for the phone's own PIN can cover the app: that is not leaving it.
        if (locks() && !checking) lock(true);
        super.onStop(); Widget.refresh(this); }
    @Override protected void onDestroy() { root.removeAllViews(); web.destroy(); super.onDestroy(); }
    @Override public void onBackPressed() {
        if (locked) { moveTaskToBack(true); return; }
        if (full != null) { leaveFull(); return; }
        web.evaluateJavascript("(()=>{const d=[...document.querySelectorAll('dialog[open]')].pop();d?.close();return !!d})()", closed -> {
            if ("true".equals(closed)) return;
            if (web.canGoBack()) web.goBack(); else moveTaskToBack(true);
        });
    }
}
