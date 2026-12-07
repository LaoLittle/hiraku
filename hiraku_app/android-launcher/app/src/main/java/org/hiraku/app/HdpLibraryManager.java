package org.hiraku.app;

import android.content.Context;
import android.content.SharedPreferences;
import android.database.Cursor;
import android.net.Uri;
import android.provider.OpenableColumns;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.List;
import java.util.Locale;
import java.util.Objects;

/**
 * Manages the universal .hdp game library on Android:
 * - Local games stored under getExternalFilesDir(null) and getExternalFilesDir(null)/games/
 * - Persisted external SAF URI references (zero-copy mount)
 * - Async import (copy) and export of .hdp packages (including multi-volume .001/.002)
 */
public final class HdpLibraryManager {
    private static final String PREFS = "hiraku_launcher_library_v1";
    private static final String KEY_SAF_REFS = "saf_refs_json";
    private static final String KEY_LAST_ID = "last_played_id";
    private static final int COPY_BUFFER_BYTES = 256 * 1024;

    public static final class LibraryEntry {
        public final String id;
        public final String displayName;
        public final boolean isLocalFile;
        public final File localFile;
        public final Uri safUri;
        public final long totalBytes;
        public final int volumeCount;

        public LibraryEntry(
                String id,
                String displayName,
                boolean isLocalFile,
                File localFile,
                Uri safUri,
                long totalBytes,
                int volumeCount
        ) {
            this.id = id;
            this.displayName = displayName;
            this.isLocalFile = isLocalFile;
            this.localFile = localFile;
            this.safUri = safUri;
            this.totalBytes = totalBytes;
            this.volumeCount = volumeCount;
        }

        public String subtitle() {
            String kind = isLocalFile ? "本地库" : "外部直挂";
            String sizeStr = totalBytes > 0 ? formatBytes(totalBytes) : "未知大小";
            if (volumeCount > 1) {
                return String.format(Locale.ROOT, "%s · %d 卷 · %s", kind, volumeCount, sizeStr);
            }
            return String.format(Locale.ROOT, "%s · %s", kind, sizeStr);
        }

        @Override
        public boolean equals(Object other) {
            if (!(other instanceof LibraryEntry)) {
                return false;
            }
            LibraryEntry entry = (LibraryEntry) other;
            return id.equals(entry.id) && displayName.equals(entry.displayName)
                    && isLocalFile == entry.isLocalFile && volumeCount == entry.volumeCount
                    && totalBytes == entry.totalBytes;
        }

        @Override
        public int hashCode() {
            return Objects.hash(id, displayName, isLocalFile, volumeCount, totalBytes);
        }
    }

    public interface ProgressCallback {
        void onProgress(long copiedBytes, long totalBytes, String statusText);
    }

    private HdpLibraryManager() {}

    public static File getLibraryRoot(Context context) {
        File ext = context.getExternalFilesDir(null);
        if (ext == null) {
            ext = context.getFilesDir();
        }
        if (!ext.exists()) {
            //noinspection ResultOfMethodCallIgnored
            ext.mkdirs();
        }
        return ext;
    }

    public static File getImportedGamesDir(Context context) {
        File dir = new File(getLibraryRoot(context), "games");
        if (!dir.exists()) {
            //noinspection ResultOfMethodCallIgnored
            dir.mkdirs();
        }
        return dir;
    }

    public static List<LibraryEntry> loadAllEntries(Context context, File libraryRoot) {
        List<LibraryEntry> result = new ArrayList<>();
        // 1. Local .hdp files (both root and games/ subfolder)
        List<File> localFiles = new ArrayList<>();
        collectHdpFiles(libraryRoot, localFiles, 0);
        localFiles.sort(Comparator.comparing(File::getAbsolutePath, String.CASE_INSENSITIVE_ORDER));
        for (File f : localFiles) {
            int vols = countLocalVolumes(f);
            long bytes = computeLocalTotalBytes(f, vols);
            String title = deriveDisplayName(f);
            result.add(new LibraryEntry(
                    "local:" + f.getAbsolutePath(),
                    title,
                    true,
                    f,
                    null,
                    bytes,
                    vols
            ));
        }

        // 2. Persisted SAF external references
        SharedPreferences prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        String raw = prefs.getString(KEY_SAF_REFS, "[]");
        try {
            JSONArray arr = new JSONArray(raw);
            for (int i = 0; i < arr.length(); i++) {
                JSONObject obj = arr.optJSONObject(i);
                if (obj == null) continue;
                String uriStr = obj.optString("uri", "");
                String name = obj.optString("name", "external.hdp");
                long size = obj.optLong("size", 0L);
                if (uriStr.isEmpty()) continue;
                result.add(new LibraryEntry(
                        "saf:" + uriStr,
                        stripHdpExtension(name),
                        false,
                        null,
                        Uri.parse(uriStr),
                        size,
                        1
                ));
            }
        } catch (JSONException ignored) {
        }

        // Put last played item at the top if present
        String lastId = prefs.getString(KEY_LAST_ID, null);
        if (lastId != null) {
            for (int i = 0; i < result.size(); i++) {
                if (lastId.equals(result.get(i).id)) {
                    LibraryEntry item = result.remove(i);
                    result.add(0, item);
                    break;
                }
            }
        }
        return result;
    }

    public static void markLastPlayed(Context context, String entryId) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
                .edit()
                .putString(KEY_LAST_ID, entryId)
                .apply();
    }

    public static String getLastPlayedId(Context context) {
        return context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
                .getString(KEY_LAST_ID, null);
    }

    public static void addOrUpdateSafReference(Context context, Uri uri, String name, long sizeBytes) {
        SharedPreferences prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        String uriStr = uri.toString();
        JSONArray next = new JSONArray();
        try {
            JSONArray cur = new JSONArray(prefs.getString(KEY_SAF_REFS, "[]"));
            for (int i = 0; i < cur.length(); i++) {
                JSONObject obj = cur.optJSONObject(i);
                if (obj != null && !uriStr.equals(obj.optString("uri", ""))) {
                    next.put(obj);
                }
            }
            JSONObject added = new JSONObject();
            added.put("uri", uriStr);
            added.put("name", name);
            added.put("size", sizeBytes);
            next.put(added);
        } catch (JSONException ignored) {
        }
        prefs.edit().putString(KEY_SAF_REFS, next.toString()).apply();
    }

    public static void removeSafReference(Context context, Uri uri) {
        SharedPreferences prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        String uriStr = uri.toString();
        JSONArray next = new JSONArray();
        try {
            JSONArray cur = new JSONArray(prefs.getString(KEY_SAF_REFS, "[]"));
            for (int i = 0; i < cur.length(); i++) {
                JSONObject obj = cur.optJSONObject(i);
                if (obj != null && !uriStr.equals(obj.optString("uri", ""))) {
                    next.put(obj);
                }
            }
        } catch (JSONException ignored) {
        }
        prefs.edit().putString(KEY_SAF_REFS, next.toString()).apply();
    }

    public static boolean deleteLocalPackage(File mainFile) {
        int vols = countLocalVolumes(mainFile);
        boolean ok = true;
        for (int v = 1; v < vols; v++) {
            File vol = siblingVolume(mainFile, v);
            if (vol.exists() && !vol.delete()) {
                ok = false;
            }
        }
        if (mainFile.exists() && !mainFile.delete()) {
            ok = false;
        }
        return ok;
    }

    public static File renameLocalPackage(File mainFile, String newBaseName) throws IOException {
        String clean = sanitizeFileName(newBaseName);
        if (clean.isEmpty()) {
            throw new IOException("名称不能为空");
        }
        if (!clean.toLowerCase(Locale.ROOT).endsWith(".hdp")) {
            clean = clean + ".hdp";
        }
        File parent = mainFile.getParentFile();
        File target = new File(parent, clean);
        if (target.exists() && !target.equals(mainFile)) {
            throw new IOException("目标文件已存在: " + clean);
        }
        int vols = countLocalVolumes(mainFile);
        for (int v = 1; v < vols; v++) {
            File srcVol = siblingVolume(mainFile, v);
            File dstVol = siblingVolume(target, v);
            if (srcVol.exists() && !srcVol.renameTo(dstVol)) {
                throw new IOException("重命名分卷失败: " + srcVol.getName());
            }
        }
        if (!mainFile.renameTo(target)) {
            throw new IOException("重命名失败: " + mainFile.getName());
        }
        return target;
    }

    /**
     * Copies one or more SAF volume URIs (volume 0 first) into the app's local games/ directory.
     */
    public static File importVolumesFromUris(
            Context context,
            List<Uri> volumeUris,
            String baseDisplayName,
            ProgressCallback callback
    ) throws IOException {
        if (volumeUris.isEmpty()) {
            throw new IOException("未选择任何 HDP 文件");
        }
        String cleanBase = sanitizeFileName(stripHdpExtension(baseDisplayName));
        if (cleanBase.isEmpty()) {
            cleanBase = "game_" + System.currentTimeMillis();
        }
        File gamesDir = getImportedGamesDir(context);
        File mainTarget = new File(gamesDir, cleanBase + ".hdp");
        int suffix = 1;
        while (mainTarget.exists()) {
            mainTarget = new File(gamesDir, cleanBase + "_" + suffix + ".hdp");
            suffix++;
        }

        long totalBytes = 0L;
        for (Uri u : volumeUris) {
            long sz = querySize(context, u);
            if (sz > 0) totalBytes += sz;
        }

        long copiedSoFar = 0L;
        List<File> written = new ArrayList<>();
        try {
            for (int i = 0; i < volumeUris.size(); i++) {
                Uri srcUri = volumeUris.get(i);
                File dst = (i == 0) ? mainTarget : siblingVolume(mainTarget, i);
                written.add(dst);
                String label = (volumeUris.size() > 1)
                        ? String.format(Locale.ROOT, "正在导入卷 %d/%d (%s)...", i + 1, volumeUris.size(), dst.getName())
                        : ("正在导入 " + dst.getName() + "...");
                copiedSoFar = copyUriToFile(context, srcUri, dst, copiedSoFar, totalBytes, label, callback);
            }
            return mainTarget;
        } catch (IOException | SecurityException e) {
            for (File f : written) {
                //noinspection ResultOfMethodCallIgnored
                f.delete();
            }
            throw e;
        }
    }

    public static void exportLocalFileToUri(
            Context context,
            File srcFile,
            Uri destUri,
            ProgressCallback callback
    ) throws IOException {
        long total = srcFile.length();
        long copied = 0L;
        byte[] buf = new byte[COPY_BUFFER_BYTES];
        String label = "正在导出 " + srcFile.getName() + "...";
        try (InputStream in = new java.io.FileInputStream(srcFile);
             OutputStream out = context.getContentResolver().openOutputStream(destUri, "w")) {
            if (out == null) {
                throw new IOException("无法打开目标写入流");
            }
            int n;
            while ((n = in.read(buf)) > 0) {
                out.write(buf, 0, n);
                copied += n;
                if (callback != null) {
                    callback.onProgress(copied, total, label);
                }
            }
            out.flush();
        }
    }

    private static long copyUriToFile(
            Context context,
            Uri srcUri,
            File dstFile,
            long copiedBefore,
            long totalBytes,
            String label,
            ProgressCallback callback
    ) throws IOException {
        long copied = copiedBefore;
        byte[] buf = new byte[COPY_BUFFER_BYTES];
        try (InputStream in = context.getContentResolver().openInputStream(srcUri);
             OutputStream out = new FileOutputStream(dstFile)) {
            if (in == null) {
                throw new IOException("无法读取所选文件");
            }
            int n;
            while ((n = in.read(buf)) > 0) {
                out.write(buf, 0, n);
                copied += n;
                if (callback != null) {
                    callback.onProgress(copied, totalBytes, label);
                }
            }
            out.flush();
        }
        return copied;
    }

    public static File siblingVolume(File mainFile, int volumeIndex) {
        return new File(mainFile.getParentFile(),
                String.format(Locale.ROOT, "%s.%03d", mainFile.getName(), volumeIndex));
    }

    private static int countLocalVolumes(File mainFile) {
        int count = 1;
        while (siblingVolume(mainFile, count).isFile()) {
            count++;
        }
        return count;
    }

    private static long computeLocalTotalBytes(File mainFile, int vols) {
        long total = mainFile.length();
        for (int v = 1; v < vols; v++) {
            total += siblingVolume(mainFile, v).length();
        }
        return total;
    }

    private static void collectHdpFiles(File dir, List<File> out, int depth) {
        if (depth > 3 || dir == null || !dir.isDirectory()) {
            return;
        }
        File[] children = dir.listFiles();
        if (children == null) {
            return;
        }
        for (File child : children) {
            if (child.isDirectory()) {
                collectHdpFiles(child, out, depth + 1);
            } else if (child.getName().toLowerCase(Locale.ROOT).endsWith(".hdp") && child.isFile()) {
                out.add(child);
            }
        }
    }

    private static String deriveDisplayName(File f) {
        String name = stripHdpExtension(f.getName());
        if ("main".equalsIgnoreCase(name) && f.getParentFile() != null) {
            String parent = f.getParentFile().getName();
            if (!"files".equalsIgnoreCase(parent) && !"games".equalsIgnoreCase(parent)) {
                return parent;
            }
        }
        return name;
    }

    public static String stripHdpExtension(String name) {
        if (name == null) return "game";
        if (name.toLowerCase(Locale.ROOT).endsWith(".hdp")) {
            return name.substring(0, name.length() - 4);
        }
        return name;
    }

    public static String sanitizeFileName(String raw) {
        if (raw == null) return "";
        return raw.trim().replaceAll("[\\\\/:*?\"<>|]+", "_");
    }

    public static final class DocumentInfo {
        public final String name;
        public final long sizeBytes;

        DocumentInfo(String name, long sizeBytes) {
            this.name = name;
            this.sizeBytes = sizeBytes;
        }
    }

    public static DocumentInfo queryDocumentInfo(Context context, Uri uri) {
        String name = uri.getLastPathSegment();
        if (name == null) {
            name = "game.hdp";
        }
        long sizeBytes = 0;
        try (Cursor cursor = context.getContentResolver().query(
                uri, new String[]{OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE},
                null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) {
                int nameColumn = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                String displayName = nameColumn < 0 ? null : cursor.getString(nameColumn);
                if (displayName != null && !displayName.isEmpty()) {
                    name = displayName;
                }
                int sizeColumn = cursor.getColumnIndex(OpenableColumns.SIZE);
                if (sizeColumn >= 0 && !cursor.isNull(sizeColumn)) {
                    sizeBytes = cursor.getLong(sizeColumn);
                }
            }
        } catch (Exception ignored) {
        }
        return new DocumentInfo(name, sizeBytes);
    }

    public static long querySize(Context context, Uri uri) {
        try (Cursor cursor = context.getContentResolver().query(
                uri, new String[]{OpenableColumns.SIZE}, null, null, null)) {
            if (cursor != null && cursor.moveToFirst() && !cursor.isNull(0)) {
                return cursor.getLong(0);
            }
        } catch (Exception ignored) {
        }
        return 0L;
    }

    public static String formatBytes(long bytes) {
        if (bytes >= 1024L * 1024L * 1024L) {
            return String.format(Locale.ROOT, "%.2f GB", bytes / (1024.0 * 1024.0 * 1024.0));
        }
        if (bytes >= 1024L * 1024L) {
            return String.format(Locale.ROOT, "%.1f MB", bytes / (1024.0 * 1024.0));
        }
        if (bytes >= 1024L) {
            return String.format(Locale.ROOT, "%.1f KB", bytes / 1024.0);
        }
        return bytes + " B";
    }
}
