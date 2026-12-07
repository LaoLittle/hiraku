package org.hiraku.app;

import android.content.Context;
import android.net.Uri;

import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;
import java.util.zip.ZipOutputStream;

/**
 * Cross-platform save & preference archive sync (.zip).
 *
 * Hiraku stores identical saves/ and config/ layouts on Windows, Linux, macOS,
 * and Android (internal_data_path / getFilesDir()). Exporting a zip here and
 * extracting it beside main.hdp on PC (or importing a PC zip on Android)
 * transfers progress and preferences seamlessly across devices.
 */
public final class SaveSyncManager {
    private static final String[] SYNC_DIRS = new String[]{"saves", "config"};

    private SaveSyncManager() {}

    public static int exportSavesToZip(Context context, Uri destUri) throws IOException {
        File root = context.getFilesDir();
        int count = 0;
        try (OutputStream rawOut = context.getContentResolver().openOutputStream(destUri, "w")) {
            if (rawOut == null) {
                throw new IOException("无法打开导出文件");
            }
            try (ZipOutputStream zos = new ZipOutputStream(new BufferedOutputStream(rawOut))) {
                for (String sub : SYNC_DIRS) {
                    File dir = new File(root, sub);
                    if (dir.isDirectory()) {
                        count += addDirRecursive(dir, sub, zos);
                    }
                }
                zos.finish();
            }
        }
        return count;
    }

    public static int importSavesFromZip(Context context, Uri srcUri) throws IOException {
        File root = context.getFilesDir();
        String canonicalRoot = root.getCanonicalPath() + File.separator;
        int count = 0;
        byte[] buf = new byte[64 * 1024];
        try (InputStream rawIn = context.getContentResolver().openInputStream(srcUri)) {
            if (rawIn == null) {
                throw new IOException("无法打开存档压缩包");
            }
            try (ZipInputStream zis = new ZipInputStream(new BufferedInputStream(rawIn))) {
                ZipEntry entry;
                while ((entry = zis.getNextEntry()) != null) {
                    String name = entry.getName().replace('\\', '/');
                    while (name.startsWith("/")) {
                        name = name.substring(1);
                    }
                    if (name.isEmpty() || entry.isDirectory()) {
                        continue;
                    }
                    if (!name.startsWith("saves/") && !name.startsWith("config/")) {
                        continue;
                    }
                    File outFile = new File(root, name);
                    if (!outFile.getCanonicalPath().startsWith(canonicalRoot)) {
                        throw new IOException("检测到非法压缩路径: " + name);
                    }
                    File parent = outFile.getParentFile();
                    if (parent != null && !parent.exists()) {
                        //noinspection ResultOfMethodCallIgnored
                        parent.mkdirs();
                    }
                    try (FileOutputStream fos = new FileOutputStream(outFile)) {
                        int n;
                        while ((n = zis.read(buf)) > 0) {
                            fos.write(buf, 0, n);
                        }
                    }
                    count++;
                }
            }
        }
        return count;
    }

    private static int addDirRecursive(File dir, String relPrefix, ZipOutputStream zos) throws IOException {
        File[] children = dir.listFiles();
        if (children == null) {
            return 0;
        }
        int count = 0;
        byte[] buf = new byte[64 * 1024];
        for (File child : children) {
            String rel = relPrefix + "/" + child.getName();
            if (child.isDirectory()) {
                count += addDirRecursive(child, rel, zos);
            } else if (child.isFile()) {
                zos.putNextEntry(new ZipEntry(rel));
                try (InputStream in = new BufferedInputStream(new FileInputStream(child))) {
                    int n;
                    while ((n = in.read(buf)) > 0) {
                        zos.write(buf, 0, n);
                    }
                }
                zos.closeEntry();
                count++;
            }
        }
        return count;
    }
}
