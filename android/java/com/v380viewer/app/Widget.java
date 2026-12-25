package com.v380viewer.app;

import android.app.PendingIntent;
import android.appwidget.AppWidgetManager;
import android.appwidget.AppWidgetProvider;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.media.MediaMetadataRetriever;
import android.text.format.DateUtils;
import android.view.View;
import android.widget.RemoteViews;
import java.io.File;
import java.io.FileOutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.concurrent.atomic.AtomicBoolean;
import org.json.JSONObject;

/** The home screen widget: the latest camera picture and shortcuts. Android widgets cannot play video. */
public class Widget extends AppWidgetProvider {
    private static final String REFRESH = "com.v380viewer.app.REFRESH";
    private static final int GOOD = 0xff5fd08a, BAD = 0xffff7a70;
    private static final AtomicBoolean BUSY = new AtomicBoolean();

    /** Ask for a new picture if the widget is on the home screen. */
    static void refresh(Context c) {
        if (ids(c).length > 0) c.sendBroadcast(new Intent(c, Widget.class).setAction(REFRESH));
    }
    private static int[] ids(Context c) { return AppWidgetManager.getInstance(c).getAppWidgetIds(new ComponentName(c, Widget.class)); }

    // Android asks for updates when the widget is added, after a restart, and every 30 minutes.
    @Override public void onReceive(Context c, Intent i) {
        String what = i.getAction();
        if (!REFRESH.equals(what) && !AppWidgetManager.ACTION_APPWIDGET_UPDATE.equals(what)) { super.onReceive(c, i); return; }
        if (!BUSY.compareAndSet(false, true)) return;
        PendingResult wait = goAsync();
        Context app = c.getApplicationContext();
        new Thread(() -> {
            String error = "The picture could not be read";
            try {
                show(app, null, true);
                error = fetch(app);
            } catch (Throwable e) { android.util.Log.w("V380Viewer", "widget", e); }
            finally {
                BUSY.set(false);
                try { show(app, error, false); } finally { wait.finish(); }
            }
        }).start();
    }

    /** The last widget was removed: do not keep its picture. */
    @Override public void onDisabled(Context c) { picture(c).delete(); }

    private static File picture(Context c) { return new File(c.getFilesDir(), "widget/picture.jpg"); }

    private static String fetch(Context c) throws Exception {
        File out = picture(c), folder = out.getParentFile(), clip = new File(folder, "still.mp4");
        folder.mkdirs();
        Engine.ready(c);
        String error = Engine.still(Engine.folder(c).getPath(), folder.getPath());
        if (error != null) return error;
        MediaMetadataRetriever reader = new MediaMetadataRetriever();
        Bitmap full;
        try {
            reader.setDataSource(clip.getPath());
            full = reader.getFrameAtTime(0, MediaMetadataRetriever.OPTION_CLOSEST_SYNC);
        } finally { reader.release(); clip.delete(); }
        if (full == null) return "The picture could not be read";
        int width = Math.min(960, full.getWidth());
        Bitmap small = Bitmap.createScaledBitmap(full, width, Math.max(1, full.getHeight() * width / full.getWidth()), true);
        File part = new File(folder, "picture.new");
        try (FileOutputStream to = new FileOutputStream(part)) { small.compress(Bitmap.CompressFormat.JPEG, 88, to); }
        return part.renameTo(out) ? null : "The picture could not be saved";
    }

    private static void show(Context c, String error, boolean busy) {
        RemoteViews v = new RemoteViews(c.getPackageName(), R.layout.widget);
        String name = "";
        boolean ready = false;
        try {
            JSONObject o = new JSONObject(new String(Files.readAllBytes(new File(Engine.folder(c), "config.json").toPath()), StandardCharsets.UTF_8));
            name = o.optString("name");
            ready = !o.optString("ip").isEmpty() || !o.optString("rtsp_url").isEmpty();
        } catch (Exception e) { /* nothing saved yet */ }
        v.setTextViewText(R.id.name, name.isEmpty() ? "v380 Viewer" : name);

        File file = picture(c);
        BitmapFactory.Options small = new BitmapFactory.Options();
        small.inPreferredConfig = Bitmap.Config.RGB_565;
        Bitmap picture = ready ? BitmapFactory.decodeFile(file.getPath(), small) : null;
        if (picture != null) v.setImageViewBitmap(R.id.picture, picture); else v.setImageViewResource(R.id.picture, android.R.color.transparent);
        v.setViewVisibility(R.id.message, picture == null ? View.VISIBLE : View.GONE);
        v.setTextViewText(R.id.message, !ready ? "Tap to add your camera" : busy ? "Getting a picture\u2026" : error != null ? error : "");

        long at = file.lastModified();
        String when = picture == null ? "" : DateUtils.formatDateTime(c, at,
                DateUtils.FORMAT_SHOW_TIME | (DateUtils.isToday(at) ? 0 : DateUtils.FORMAT_SHOW_DATE | DateUtils.FORMAT_ABBREV_MONTH));
        v.setTextViewText(R.id.status, !ready ? "Not set up" : busy ? "Updating\u2026" : error == null ? "Updated " + when
                : picture == null ? "Offline" : "Offline, picture from " + when);
        v.setInt(R.id.dot, "setColorFilter", ready && error == null ? GOOD : BAD);
        v.setViewVisibility(R.id.refresh, busy ? View.INVISIBLE : View.VISIBLE);
        v.setViewVisibility(R.id.busy, busy ? View.VISIBLE : View.GONE);

        v.setOnClickPendingIntent(R.id.refresh, PendingIntent.getBroadcast(c, 0, new Intent(c, Widget.class).setAction(REFRESH), PendingIntent.FLAG_IMMUTABLE));
        v.setOnClickPendingIntent(R.id.view, open(c, "live"));
        v.setOnClickPendingIntent(R.id.live, open(c, "live"));
        v.setOnClickPendingIntent(R.id.small, open(c, "small"));
        v.setOnClickPendingIntent(R.id.playback, open(c, "playback"));
        v.setOnClickPendingIntent(R.id.events, open(c, "events"));
        AppWidgetManager.getInstance(c).updateAppWidget(new ComponentName(c, Widget.class), v);
    }
    private static PendingIntent open(Context c, String page) {
        // The action keeps the four shortcuts apart.
        Intent i = new Intent(c, MainActivity.class).setAction(MainActivity.OPEN + page).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        return PendingIntent.getActivity(c, 0, i, PendingIntent.FLAG_IMMUTABLE);
    }
}
