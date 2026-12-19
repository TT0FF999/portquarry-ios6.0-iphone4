package dev.portquarry.android;

import android.app.DownloadManager;
import android.content.Context;
import android.content.SharedPreferences;
import android.database.Cursor;
import android.net.Uri;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.URL;
import java.nio.charset.StandardCharsets;

import javax.net.ssl.HttpsURLConnection;

final class FirmwareDownload {
    static final Uri SOURCE = Uri.parse("https://secure-appldnld.apple.com/iOS6/Restore/"
        + "041-7175.20120919.wvv7Y/iPhone3,1_6.0_10A403_Restore.ipsw");
    private static final String KEY_SERVICE = "https://api.ipsw.me/v4/keys/ipsw/iPhone3,1/10A403";
    private static final String ID_KEY = "firmwareDownloadId";
    static final long SIZE = 930_637_985;
    static final long REQUIRED_SPACE = 3_200_000_000L;

    private final DownloadManager manager;
    private final SharedPreferences preferences;

    FirmwareDownload(Context context, SharedPreferences preferences) {
        this.manager = context.getSystemService(DownloadManager.class);
        this.preferences = preferences;
    }

    boolean active() {
        return preferences.contains(ID_KEY);
    }

    void start(Context context) throws IOException {
        if (active()) return;
        DownloadManager.Request request = new DownloadManager.Request(SOURCE)
            .setTitle("PortQuarry · iOS 6.0")
            .setMimeType("application/octet-stream")
            .setNotificationVisibility(DownloadManager.Request.VISIBILITY_VISIBLE)
            .setDestinationInExternalFilesDir(context, null, "iPhone3,1_6.0_10A403_Restore.ipsw");
        long id = manager.enqueue(request);
        if (!preferences.edit().putLong(ID_KEY, id).commit()) {
            manager.remove(id);
            throw new IOException("Could not save the download.");
        }
    }

    Status status() throws IOException {
        long id = preferences.getLong(ID_KEY, -1);
        try (Cursor result = manager.query(new DownloadManager.Query().setFilterById(id))) {
            if (result == null || !result.moveToFirst()) throw new IOException("Download is no longer available.");
            int status = result.getInt(result.getColumnIndexOrThrow(DownloadManager.COLUMN_STATUS));
            long bytes = result.getLong(result.getColumnIndexOrThrow(DownloadManager.COLUMN_BYTES_DOWNLOADED_SO_FAR));
            if (status == DownloadManager.STATUS_FAILED) {
                int reason = result.getInt(result.getColumnIndexOrThrow(DownloadManager.COLUMN_REASON));
                throw new IOException("The Apple download failed (" + reason + "). You can retry or choose a file.");
            }
            Uri packageUri = status == DownloadManager.STATUS_SUCCESSFUL ? manager.getUriForDownloadedFile(id) : null;
            if (status == DownloadManager.STATUS_SUCCESSFUL && (packageUri == null || bytes != SIZE)) {
                throw new IOException("The Apple download is incomplete. Try downloading again.");
            }
            return new Status(status, bytes, packageUri);
        }
    }

    void clear() {
        long id = preferences.getLong(ID_KEY, -1);
        if (id != -1) manager.remove(id);
        preferences.edit().remove(ID_KEY).apply();
    }

    static final class Status {
        final int code;
        final long bytes;
        final Uri packageUri;

        Status(int code, long bytes, Uri packageUri) {
            this.code = code;
            this.bytes = bytes;
            this.packageUri = packageUri;
        }
    }

    static String rootKey() throws IOException {
        HttpsURLConnection connection = (HttpsURLConnection) new URL(KEY_SERVICE).openConnection();
        connection.setConnectTimeout(15_000);
        connection.setReadTimeout(15_000);
        connection.setRequestProperty("Accept", "application/json");
        try (InputStream input = connection.getInputStream()) {
            ByteArrayOutputStream body = new ByteArrayOutputStream();
            byte[] buffer = new byte[4096];
            for (int count; (count = input.read(buffer)) != -1; ) {
                if (body.size() + count > 65_536) throw new IOException("The firmware key response is too large.");
                body.write(buffer, 0, count);
            }
            JSONArray keys = new JSONObject(new String(body.toByteArray(), StandardCharsets.UTF_8)).getJSONArray("keys");
            for (int index = 0; index < keys.length(); index++) {
                JSONObject entry = keys.getJSONObject(index);
                String key = entry.optString("key");
                if ("RootFileSystem".equals(entry.optString("image")) && isRootKey(key)) return key;
            }
            throw new IOException("The service did not return the root file system key.");
        } catch (JSONException error) {
            throw new IOException("The firmware key response could not be read.", error);
        } finally {
            connection.disconnect();
        }
    }

    static boolean isRootKey(String key) {
        return key.matches("[0-9a-fA-F]{72}");
    }
}
