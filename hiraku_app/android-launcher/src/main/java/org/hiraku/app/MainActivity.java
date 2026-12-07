package org.hiraku.app;

import android.app.AlertDialog;
import android.app.Dialog;
import android.content.Intent;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.os.Process;
import android.os.SystemClock;
import android.os.Trace;
import android.graphics.drawable.ColorDrawable;
import android.text.InputType;
import android.util.Log;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewTreeObserver;
import android.view.Window;
import android.widget.Button;
import android.widget.BaseAdapter;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.ListView;
import android.widget.TextView;
import android.widget.Toast;

import com.google.androidgamesdk.GameActivity;

import java.io.File;
import java.io.IOException;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Objects;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Universal Hiraku Android Launcher Activity.
 *
 * Streams cross-platform .hdp packages on-demand via pread (zero Native Heap copy)
 * and provides built-in game import/export, library management, and PC-compatible
 * save archive (.zip) sync.
 */
public class MainActivity extends GameActivity {
    private static final String TAG = "HirakuLauncher";
    private static final long PROGRESS_INTERVAL_MS = 150;

    private static final int REQ_IMPORT_MAIN_HDP = 4101;
    private static final int REQ_IMPORT_VOLUME_HDP = 4102;
    private static final int REQ_EXPORT_SAVES_ZIP = 4103;
    private static final int REQ_IMPORT_SAVES_ZIP = 4104;
    private static final int REQ_EXPORT_GAME_HDP = 4105;

    private final ExecutorService ioExecutor = Executors.newSingleThreadExecutor();
    private final ExecutorService pickerExecutor = Executors.newSingleThreadExecutor();

    private Dialog libraryDialog;
    private LibraryAdapter libraryAdapter;
    private TextView libraryStatus;
    private TextView libraryFooter;
    private boolean scanInProgress;
    private boolean refreshNotification;
    private int scanGeneration;
    private boolean libraryReported;
    private long activityStartedAt;
    private volatile boolean selectionRequested = false;
    private boolean activityResumed = false;
    private boolean pickerFlowStarted;
    private boolean packageOperationInProgress;

    private final List<Uri> pendingImportUris = new ArrayList<>();
    private String pendingImportName = "";
    private int pendingExpectedVolumes = 0;

    private File pendingExportHdpFile = null;

    static {
        System.loadLibrary("hiraku_app");
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        activityStartedAt = SystemClock.elapsedRealtime();
        super.onCreate(savedInstanceState);
        if (getWindow() != null) {
            getWindow().setBackgroundDrawable(new ColorDrawable(Color.parseColor("#11151E")));
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        activityResumed = true;
        if (selectionRequested && !pickerFlowStarted) {
            postShowChooserOrIntent();
        }
    }

    @Override
    protected void onPause() {
        activityResumed = false;
        super.onPause();
    }

    @Override
    protected void onDestroy() {
        boolean finishing = isFinishing();
        dismissLibraryDialog();
        ioExecutor.shutdownNow();
        pickerExecutor.shutdownNow();
        super.onDestroy();
        // Hiraku's native Android HDP selection uses process-wide OnceLock state.
        // Terminate cleanly when the Activity finishes so the next launch always
        // starts with a fresh native engine & picker instead of a blank screen.
        if (finishing) {
            Process.killProcess(Process.myPid());
        }
    }

    /**
     * Called by Rust (hiraku_engine::vfs::platform::android::request_selection)
     * on a background IO thread when no bundled assets/main.hdp exists.
     */
    @SuppressWarnings("unused")
    public void selectHdpPackage() {
        selectionRequested = true;
        runOnUiThread(this::postShowChooserOrIntent);
    }

    private void postShowChooserOrIntent() {
        if (!canUpdateUi() || pickerFlowStarted) {
            return;
        }
        View decor = getWindow() != null ? getWindow().getDecorView() : null;
        Runnable action = () -> {
            if (!canUpdateUi() || !activityResumed || pickerFlowStarted) {
                return;
            }
            pickerFlowStarted = true;
            if (tryLaunchFromIntent()) {
                return;
            }
            showLibraryDialog();
        };
        if (decor != null) {
            decor.post(action);
        } else {
            action.run();
        }
    }

    private boolean tryLaunchFromIntent() {
        Intent intent = getIntent();
        if (intent == null) {
            return false;
        }
        String directPath = intent.getStringExtra("hdp_path");
        Uri data = intent.getData();
        if (directPath != null && !directPath.trim().isEmpty()) {
            File target = new File(directPath.trim());
            mountPackage(() -> installFromLocalFile(target, "local:" + target.getAbsolutePath()),
                    () -> {
                        if (data != null) {
                            handlePickedMainUri(data, true);
                        } else {
                            showLibraryDialog();
                        }
                    });
            return true;
        }
        if (data != null) {
            handlePickedMainUri(data, true);
            return true;
        }
        return false;
    }

    // -------------------------------------------------------------------------
    // Launcher Library UI
    // -------------------------------------------------------------------------

    private void showLibraryDialog() {
        if (libraryDialog != null && libraryDialog.isShowing()) {
            return;
        }
        Dialog dialog = new Dialog(this, android.R.style.Theme_DeviceDefault_NoActionBar_Fullscreen);
        dialog.requestWindowFeature(Window.FEATURE_NO_TITLE);
        dialog.setCancelable(true);
        dialog.setOnCancelListener(d -> cancelAndExit());

        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(Color.parseColor("#11151E"));
        int pad = dp(18);
        root.setPadding(pad, dp(14), pad, dp(14));

        // Header row
        LinearLayout header = new LinearLayout(this);
        header.setOrientation(LinearLayout.HORIZONTAL);
        header.setGravity(Gravity.CENTER_VERTICAL);

        LinearLayout titleCol = new LinearLayout(this);
        titleCol.setOrientation(LinearLayout.VERTICAL);
        LinearLayout.LayoutParams titleColLp = new LinearLayout.LayoutParams(
                0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
        titleCol.setLayoutParams(titleColLp);

        TextView title = new TextView(this);
        title.setText("Hiraku 通用启动器");
        title.setTextColor(Color.WHITE);
        title.setTextSize(TypedValue.COMPLEX_UNIT_SP, 20);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        titleCol.addView(title);

        TextView subtitle = new TextView(this);
        subtitle.setText("同一 .hdp 包在 PC / Android 通用 · 按需流式读取 · 支持跨端存档同步");
        subtitle.setTextColor(Color.parseColor("#94A3B8"));
        subtitle.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12);
        titleCol.addView(subtitle);
        header.addView(titleCol);

        Button exitBtn = makeActionButton("退出", "#334155", "#E2E8F0");
        exitBtn.setOnClickListener(v -> cancelAndExit());
        header.addView(exitBtn);
        root.addView(header);

        // Action toolbar
        LinearLayout toolbar = new LinearLayout(this);
        toolbar.setOrientation(LinearLayout.HORIZONTAL);
        LinearLayout.LayoutParams tbLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        tbLp.topMargin = dp(12);
        tbLp.bottomMargin = dp(12);
        toolbar.setLayoutParams(tbLp);

        Button importBtn = makeActionButton("+ 导入游戏 (.hdp)", "#2563EB", "#FFFFFF");
        importBtn.setOnClickListener(v -> launchMainHdpPicker());
        toolbar.addView(importBtn, makeToolbarBtnLp(0));

        Button exportSaveBtn = makeActionButton("导出存档 (.zip)", "#1E293B", "#E2E8F0");
        exportSaveBtn.setOnClickListener(v -> launchExportSavesPicker());
        toolbar.addView(exportSaveBtn, makeToolbarBtnLp(dp(8)));

        Button importSaveBtn = makeActionButton("导入存档 (.zip)", "#1E293B", "#E2E8F0");
        importSaveBtn.setOnClickListener(v -> launchImportSavesPicker());
        toolbar.addView(importSaveBtn, makeToolbarBtnLp(dp(8)));

        Button refreshBtn = makeActionButton("刷新列表", "#1E293B", "#CBD5E1");
        refreshBtn.setOnClickListener(v -> refreshLibraryList(true));
        toolbar.addView(refreshBtn, makeToolbarBtnLp(dp(8)));

        root.addView(toolbar);

        FrameLayout content = new FrameLayout(this);
        root.addView(content, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));
        ListView list = new ListView(this);
        list.setDivider(null);
        list.setCacheColorHint(Color.TRANSPARENT);
        libraryAdapter = new LibraryAdapter();
        list.setAdapter(libraryAdapter);
        content.addView(list, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        libraryStatus = new TextView(this);
        libraryStatus.setText("正在读取游戏库…");
        libraryStatus.setTextColor(Color.parseColor("#94A3B8"));
        libraryStatus.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        libraryStatus.setGravity(Gravity.CENTER);
        libraryStatus.setPadding(dp(24), dp(16), dp(24), dp(16));
        content.addView(libraryStatus, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        // Footer path hint
        libraryFooter = new TextView(this);
        libraryFooter.setTextColor(Color.parseColor("#64748B"));
        libraryFooter.setTextSize(TypedValue.COMPLEX_UNIT_SP, 11);
        LinearLayout.LayoutParams footerLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        footerLp.topMargin = dp(8);
        root.addView(libraryFooter, footerLp);

        dialog.setContentView(root);
        libraryDialog = dialog;
        dialog.show();
        refreshLibraryList(false);
    }

    private void refreshLibraryList(boolean notifyWhenDone) {
        if (libraryDialog == null) {
            return;
        }
        scanGeneration++;
        refreshNotification |= notifyWhenDone;
        if (!scanInProgress) {
            scanLibrary();
        }
    }

    private void scanLibrary() {
        int generation = scanGeneration;
        scanInProgress = true;
        ioExecutor.execute(() -> {
            long startedAt = SystemClock.elapsedRealtime();
            Trace.beginSection("Hiraku scan library");
            try {
                File gamesDir = HdpLibraryManager.getImportedGamesDir(this);
                List<HdpLibraryManager.LibraryEntry> entries =
                        HdpLibraryManager.loadAllEntries(this, gamesDir.getParentFile());
                String lastId = HdpLibraryManager.getLastPlayedId(this);
                Log.i(TAG, "library_scan_ms=" + (SystemClock.elapsedRealtime() - startedAt)
                        + " entries=" + entries.size());
                runOnUiThread(() -> finishScan(generation, entries, lastId, gamesDir));
            } catch (RuntimeException e) {
                Log.e(TAG, "Library scan failed", e);
                runOnUiThread(() -> finishScan(generation, null, null, null));
            } finally {
                Trace.endSection();
            }
        });
    }

    private void finishScan(int generation, List<HdpLibraryManager.LibraryEntry> entries,
                            String lastId, File gamesDir) {
        scanInProgress = false;
        if (!canUpdateUi() || libraryDialog == null) {
            return;
        }
        if (generation != scanGeneration) {
            scanLibrary();
            return;
        }
        boolean notify = refreshNotification;
        refreshNotification = false;
        if (entries == null) {
            String message = "无法读取游戏库，请重试";
            if (libraryAdapter.getCount() == 0) {
                libraryStatus.setText(message);
            } else {
                Toast.makeText(this, message, Toast.LENGTH_LONG).show();
            }
            return;
        }
        libraryAdapter.replace(entries, lastId);
        libraryStatus.setText("尚未发现游戏包 (.hdp)\n\n"
                + "点击「+ 导入游戏 (.hdp)」选择文件，或将 .hdp 放到：\n"
                + gamesDir.getAbsolutePath());
        libraryStatus.setVisibility(entries.isEmpty() ? View.VISIBLE : View.GONE);
        libraryFooter.setText("本地游戏目录: " + gamesDir.getParentFile().getAbsolutePath());
        if (notify) {
            Toast.makeText(this, "已刷新游戏库", Toast.LENGTH_SHORT).show();
        }
        reportLibraryDrawn(libraryStatus.getRootView());
    }

    private void reportLibraryDrawn(View root) {
        if (libraryReported) {
            return;
        }
        root.getViewTreeObserver().addOnPreDrawListener(new ViewTreeObserver.OnPreDrawListener() {
            @Override
            public boolean onPreDraw() {
                root.getViewTreeObserver().removeOnPreDrawListener(this);
                root.post(() -> {
                    if (!libraryReported && canUpdateUi() && root.isAttachedToWindow()) {
                        libraryReported = true;
                        reportFullyDrawn();
                        Log.i(TAG, "library_ready_ms=" + (SystemClock.elapsedRealtime() - activityStartedAt));
                    }
                });
                return true;
            }
        });
    }

    private final class LibraryAdapter extends BaseAdapter {
        private List<HdpLibraryManager.LibraryEntry> entries = List.of();
        private String lastId;

        void replace(List<HdpLibraryManager.LibraryEntry> updated, String lastPlayedId) {
            if (Objects.equals(lastId, lastPlayedId) && entries.equals(updated)) {
                return;
            }
            entries = updated;
            lastId = lastPlayedId;
            notifyDataSetChanged();
        }

        @Override public int getCount() { return entries.size(); }
        @Override public HdpLibraryManager.LibraryEntry getItem(int position) { return entries.get(position); }
        @Override public long getItemId(int position) { return position; }

        @Override
        public View getView(int position, View recycled, ViewGroup parent) {
            View row = recycled == null ? buildGameCard() : recycled;
            GameCard card = (GameCard) row.getTag();
            HdpLibraryManager.LibraryEntry entry = getItem(position);
            boolean lastPlayed = entry.id.equals(lastId);
            card.entry = entry;
            card.title.setText(lastPlayed ? entry.displayName + "  [上次游玩]" : entry.displayName);
            card.subtitle.setText(entry.subtitle());
            card.background.setColor(Color.parseColor(lastPlayed ? "#1B283D" : "#1A202C"));
            card.background.setStroke(dp(1), Color.parseColor(lastPlayed ? "#3B82F6" : "#2D3748"));
            return row;
        }
    }

    private static final class GameCard {
        final TextView title;
        final TextView subtitle;
        final GradientDrawable background;
        HdpLibraryManager.LibraryEntry entry;

        GameCard(TextView title, TextView subtitle, GradientDrawable background) {
            this.title = title;
            this.subtitle = subtitle;
            this.background = background;
        }
    }

    private View buildGameCard() {
        LinearLayout card = new LinearLayout(this);
        card.setOrientation(LinearLayout.HORIZONTAL);
        card.setGravity(Gravity.CENTER_VERTICAL);
        GradientDrawable bg = new GradientDrawable();
        bg.setCornerRadius(dp(10));
        card.setBackground(bg);
        card.setPadding(dp(16), dp(12), dp(12), dp(12));

        LinearLayout.LayoutParams cardLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        cardLp.bottomMargin = dp(10);
        card.setLayoutParams(cardLp);

        LinearLayout infoCol = new LinearLayout(this);
        infoCol.setOrientation(LinearLayout.VERTICAL);
        infoCol.setLayoutParams(new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f));

        TextView nameTv = new TextView(this);
        nameTv.setTextColor(Color.WHITE);
        nameTv.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
        nameTv.setTypeface(Typeface.DEFAULT_BOLD);
        infoCol.addView(nameTv);

        TextView metaTv = new TextView(this);
        metaTv.setTextColor(Color.parseColor("#94A3B8"));
        metaTv.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12);
        LinearLayout.LayoutParams metaLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        metaLp.topMargin = dp(3);
        metaTv.setLayoutParams(metaLp);
        infoCol.addView(metaTv);

        card.addView(infoCol);

        GameCard holder = new GameCard(nameTv, metaTv, bg);
        Button playBtn = makeActionButton("启动", "#2563EB", "#FFFFFF");
        playBtn.setOnClickListener(v -> launchEntry(holder.entry));
        card.addView(playBtn, makeToolbarBtnLp(dp(8)));

        Button manageBtn = makeActionButton("管理", "#334155", "#E2E8F0");
        manageBtn.setOnClickListener(v -> showEntryManageDialog(holder.entry));
        card.addView(manageBtn, makeToolbarBtnLp(dp(8)));

        card.setOnClickListener(v -> launchEntry(holder.entry));
        card.setOnLongClickListener(v -> {
            showEntryManageDialog(holder.entry);
            return true;
        });
        FrameLayout row = new FrameLayout(this);
        row.setTag(holder);
        row.addView(card, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        row.setPadding(0, 0, 0, dp(10));
        return row;
    }

    private void showEntryManageDialog(HdpLibraryManager.LibraryEntry entry) {
        List<String> items = new ArrayList<>();
        List<Runnable> actions = new ArrayList<>();

        items.add("立即启动");
        actions.add(() -> launchEntry(entry));

        if (entry.isLocalFile && entry.localFile != null) {
            items.add("重命名");
            actions.add(() -> showRenameDialog(entry));

            if (entry.volumeCount == 1) {
                items.add("导出 .hdp 文件（分享给 PC / 其他设备）");
                actions.add(() -> launchExportGameHdpPicker(entry.localFile));
            }

            items.add("删除本地游戏包（释放存储空间）");
            actions.add(() -> confirmDeleteLocal(entry));
        } else if (entry.safUri != null) {
            items.add("导入拷贝到本地游戏库（脱离原路径离线运行）");
            actions.add(() -> {
                pendingImportUris.clear();
                pendingImportUris.add(entry.safUri);
                pendingImportName = entry.displayName + ".hdp";
                pendingExpectedVolumes = 1;
                startAsyncImportCopy(false);
            });

            items.add("从列表移除引用（不删除原文件）");
            actions.add(() -> {
                mutateLibrary(() -> HdpLibraryManager.removeSafReference(this, entry.safUri),
                        null, "移除引用失败");
            });
        }

        new AlertDialog.Builder(this)
                .setTitle(entry.displayName)
                .setItems(items.toArray(new String[0]), (d, which) -> actions.get(which).run())
                .setNegativeButton("取消", null)
                .show();
    }

    private void showRenameDialog(HdpLibraryManager.LibraryEntry entry) {
        EditText input = new EditText(this);
        input.setInputType(InputType.TYPE_CLASS_TEXT);
        input.setText(entry.displayName);
        input.setSelection(input.getText().length());

        new AlertDialog.Builder(this)
                .setTitle("重命名游戏包")
                .setView(input)
                .setPositiveButton("确定", (d, w) -> {
                    String name = input.getText().toString();
                    mutateLibrary(() -> HdpLibraryManager.renameLocalPackage(entry.localFile, name),
                            "重命名成功", "重命名失败");
                })
                .setNegativeButton("取消", null)
                .show();
    }

    private void confirmDeleteLocal(HdpLibraryManager.LibraryEntry entry) {
        new AlertDialog.Builder(this)
                .setTitle("确认删除")
                .setMessage("将删除本地文件 " + entry.localFile.getName()
                        + (entry.volumeCount > 1 ? " 及其全部 " + entry.volumeCount + " 个分卷" : "")
                        + "（不会删除你的存档）。")
                .setPositiveButton("删除", (d, w) -> mutateLibrary(() -> {
                    if (!HdpLibraryManager.deleteLocalPackage(entry.localFile)) {
                        throw new IOException("部分文件未能删除");
                    }
                }, "已删除", "删除失败"))
                .setNegativeButton("取消", null)
                .show();
    }

    private void mutateLibrary(FileOperation mutation, String success, String failure) {
        ProgressUi progress = showProgressDialog("正在更新游戏库", "");
        ioExecutor.execute(() -> {
            String error = null;
            try {
                mutation.run();
            } catch (IOException | RuntimeException e) {
                Log.w(TAG, failure, e);
                error = failure + ": " + e.getMessage();
            }
            String message = error == null ? success : error;
            runOnUiThread(() -> {
                if (!canUpdateUi()) {
                    return;
                }
                progress.dismiss();
                refreshLibraryList(false);
                if (message != null) {
                    Toast.makeText(this, message, Toast.LENGTH_LONG).show();
                }
            });
        });
    }

    // -------------------------------------------------------------------------
    // Launching HDP Packages
    // -------------------------------------------------------------------------

    private void launchEntry(HdpLibraryManager.LibraryEntry entry) {
        if (entry.isLocalFile && entry.localFile != null) {
            mountPackage(() -> installFromLocalFile(entry.localFile, entry.id), this::showLibraryDialog);
        } else if (entry.safUri != null) {
            mountPackage(() -> mountSingleSafUriDirect(entry.safUri, entry.displayName + ".hdp", entry.totalBytes),
                    this::showLibraryDialog);
        }
    }

    @FunctionalInterface
    private interface FileOperation {
        void run() throws IOException;
    }

    private void mountPackage(FileOperation mount, Runnable onFailure) {
        if (packageOperationInProgress || !canUpdateUi()) {
            return;
        }
        packageOperationInProgress = true;
        ProgressUi progress = showProgressDialog("正在打开游戏", "读取 HDP 索引…");
        long startedAt = SystemClock.elapsedRealtime();
        pickerExecutor.execute(() -> {
            Trace.beginSection("Hiraku mount HDP");
            String error = null;
            try {
                mount.run();
                Log.i(TAG, "hdp_mount_ms=" + (SystemClock.elapsedRealtime() - startedAt));
            } catch (IOException | RuntimeException e) {
                Log.w(TAG, "HDP mount failed", e);
                error = "打开游戏失败: " + e.getMessage();
            } finally {
                Trace.endSection();
            }
            String message = error;
            runOnUiThread(() -> {
                if (!canUpdateUi()) {
                    return;
                }
                packageOperationInProgress = false;
                if (message == null) {
                    dismissLibraryDialog();
                }
                progress.dismiss();
                if (message != null) {
                    Toast.makeText(this, message, Toast.LENGTH_LONG).show();
                    onFailure.run();
                }
            });
        });
    }

    private void installFromLocalFile(File mainFile, String entryId) throws IOException {
        if (!mainFile.isFile()) {
            throw new IOException("找不到 HDP 文件: " + mainFile.getName());
        }
        List<ParcelFileDescriptor> opened = new ArrayList<>();
        try {
            ParcelFileDescriptor first = ParcelFileDescriptor.open(mainFile, ParcelFileDescriptor.MODE_READ_ONLY);
            opened.add(first);
            int volumeCount = HdpPicker.volumeCount(first.getFd());
            if (volumeCount <= 0) {
                throw new IOException("无效的 HDP 文件: " + mainFile.getName());
            }
            for (int v = 1; v < volumeCount; v++) {
                File volFile = HdpLibraryManager.siblingVolume(mainFile, v);
                if (!volFile.isFile()) {
                    throw new IOException("缺少分卷文件: " + volFile.getName());
                }
                opened.add(ParcelFileDescriptor.open(volFile, ParcelFileDescriptor.MODE_READ_ONLY));
            }
            int[] fds = new int[opened.size()];
            for (int i = 0; i < opened.size(); i++) {
                fds[i] = opened.get(i).getFd();
            }
            installDescriptors(fds);
            recordLastPlayed(entryId, null, null, 0);
            Log.i(TAG, "Mounted local HDP volumes=" + volumeCount);
        } finally {
            closeQuietly(opened);
        }
    }

    private void mountSingleSafUriDirect(Uri uri, String displayName, long sizeBytes) throws IOException {
        List<ParcelFileDescriptor> opened = new ArrayList<>();
        try {
            ParcelFileDescriptor pfd = getContentResolver().openFileDescriptor(uri, "r");
            if (pfd == null) {
                throw new IOException("外部文件无法读取，请重新导入");
            }
            opened.add(pfd);
            int volumeCount = HdpPicker.volumeCount(pfd.getFd());
            if (volumeCount <= 0) {
                throw new IOException("所选文件不是有效的 HDP 主包 (.hdp)");
            }
            if (volumeCount != 1) {
                throw new IOException("多卷 HDP 请选择「导入到本地游戏库」");
            }
            installDescriptors(new int[]{pfd.getFd()});
            recordLastPlayed("saf:" + uri, uri, displayName, sizeBytes);
        } finally {
            closeQuietly(opened);
        }
    }

    private void installDescriptors(int[] fds) throws IOException {
        String error = HdpPicker.install(fds);
        if (error != null) {
            throw new IOException(error);
        }
    }

    private void recordLastPlayed(String entryId, Uri uri, String displayName, long sizeBytes) {
        try {
            if (uri != null) {
                HdpLibraryManager.addOrUpdateSafReference(this, uri, displayName, sizeBytes);
            }
            HdpLibraryManager.markLastPlayed(this, entryId);
        } catch (RuntimeException e) {
            Log.w(TAG, "Could not update last played HDP", e);
        }
    }

    // -------------------------------------------------------------------------
    // File Import / Export & Save Sync Pickers
    // -------------------------------------------------------------------------

    private void launchMainHdpPicker() {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("*/*");
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
        startActivityForResult(intent, REQ_IMPORT_MAIN_HDP);
    }

    private void launchNextVolumePicker() {
        int nextIdx = pendingImportUris.size();
        Toast.makeText(this, String.format(Locale.ROOT,
                "请选择分卷 .%03d (%d/%d)", nextIdx, nextIdx + 1, pendingExpectedVolumes),
                Toast.LENGTH_LONG).show();
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("*/*");
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        startActivityForResult(intent, REQ_IMPORT_VOLUME_HDP);
    }

    private void launchExportSavesPicker() {
        Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("application/zip");
        intent.putExtra(Intent.EXTRA_TITLE, "hiraku-saves.zip");
        startActivityForResult(intent, REQ_EXPORT_SAVES_ZIP);
    }

    private void launchImportSavesPicker() {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("application/zip");
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        startActivityForResult(intent, REQ_IMPORT_SAVES_ZIP);
    }

    private void launchExportGameHdpPicker(File hdpFile) {
        pendingExportHdpFile = hdpFile;
        Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("application/octet-stream");
        intent.putExtra(Intent.EXTRA_TITLE, hdpFile.getName());
        startActivityForResult(intent, REQ_EXPORT_GAME_HDP);
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (resultCode != RESULT_OK || data == null || data.getData() == null) {
            if (requestCode == REQ_IMPORT_VOLUME_HDP) {
                pendingImportUris.clear();
                showLibraryDialog();
            }
            return;
        }
        Uri uri = data.getData();

        if (requestCode == REQ_IMPORT_MAIN_HDP) {
            handlePickedMainUri(uri, false);
        } else if (requestCode == REQ_IMPORT_VOLUME_HDP) {
            if (pendingImportUris.isEmpty()) {
                showLibraryDialog();
                return;
            }
            pendingImportUris.add(uri);
            if (pendingImportUris.size() < pendingExpectedVolumes) {
                launchNextVolumePicker();
            } else {
                startAsyncImportCopy(false);
            }
        } else if (requestCode == REQ_EXPORT_SAVES_ZIP) {
            runSaveExport(uri);
        } else if (requestCode == REQ_IMPORT_SAVES_ZIP) {
            runSaveImport(uri);
        } else if (requestCode == REQ_EXPORT_GAME_HDP) {
            if (pendingExportHdpFile != null) {
                runHdpExport(pendingExportHdpFile, uri);
                pendingExportHdpFile = null;
            }
        }
    }

    private void handlePickedMainUri(Uri uri, boolean launchImmediatelyAfterImport) {
        if (packageOperationInProgress || !canUpdateUi()) {
            return;
        }
        packageOperationInProgress = true;
        ProgressUi progress = showProgressDialog("正在检查游戏包", "正在读取 HDP 文件…");
        pickerExecutor.execute(() -> {
            long startedAt = SystemClock.elapsedRealtime();
            Trace.beginSection("Hiraku inspect selected HDP");
            try {
                int volumeCount;
                try (ParcelFileDescriptor pfd = getContentResolver().openFileDescriptor(uri, "r")) {
                    if (pfd == null) {
                        throw new IOException("无法读取所选文件");
                    }
                    volumeCount = HdpPicker.volumeCount(pfd.getFd());
                }
                if (volumeCount <= 0) {
                    throw new IOException("所选文件不是有效的 HDP 主包 (.hdp)");
                }
                try {
                    getContentResolver().takePersistableUriPermission(
                            uri, Intent.FLAG_GRANT_READ_URI_PERMISSION);
                } catch (SecurityException ignored) {
                    // ACTION_VIEW can provide a temporary read grant only.
                }
                HdpLibraryManager.DocumentInfo info = HdpLibraryManager.queryDocumentInfo(this, uri);
                Log.i(TAG, "hdp_inspect_ms=" + (SystemClock.elapsedRealtime() - startedAt)
                        + " volumes=" + volumeCount);
                runOnUiThread(() -> {
                    if (!canUpdateUi()) {
                        return;
                    }
                    packageOperationInProgress = false;
                    progress.dismiss();
                    showPickedHdpOptions(uri, info, volumeCount, launchImmediatelyAfterImport);
                });
            } catch (IOException | RuntimeException e) {
                Log.w(TAG, "HDP inspection failed", e);
                runOnUiThread(() -> {
                    if (!canUpdateUi()) {
                        return;
                    }
                    packageOperationInProgress = false;
                    progress.dismiss();
                    Toast.makeText(this, "打开文件失败: " + e.getMessage(), Toast.LENGTH_LONG).show();
                    showLibraryDialog();
                });
            } finally {
                Trace.endSection();
            }
        });
    }

    private void showPickedHdpOptions(Uri uri, HdpLibraryManager.DocumentInfo info, int volumeCount,
                                      boolean launchImmediatelyAfterImport) {
        String displayName = info.name;
        long sizeBytes = info.sizeBytes;
        pendingImportUris.clear();
        pendingImportUris.add(uri);
        pendingImportName = displayName;
        pendingExpectedVolumes = volumeCount;

        if (volumeCount > 1) {
            new AlertDialog.Builder(this)
                    .setTitle("检测到多卷 HDP (" + volumeCount + " 卷)")
                    .setMessage("文件: " + displayName + "\n接下来将依次选择其余 " + (volumeCount - 1) + " 个分卷并导入到本地游戏库。")
                    .setPositiveButton("继续选择分卷", (d, w) -> launchNextVolumePicker())
                    .setNegativeButton("取消", (d, w) -> showLibraryDialog())
                    .setOnCancelListener(d -> showLibraryDialog())
                    .show();
            return;
        }

        String sizeHint = sizeBytes > 0 ? (" (" + HdpLibraryManager.formatBytes(sizeBytes) + ")") : "";
        new AlertDialog.Builder(this)
                .setTitle("导入方式 — " + displayName + sizeHint)
                .setMessage("同一 .hdp 文件可在 PC 与 Android 通用。\n\n"
                        + "• 直接挂载运行：零拷贝、不占双份空间，自动加入外部直挂列表。\n"
                        + "• 导入到本地游戏库：复制到启动器目录，删掉原下载文件也能稳定离线运行。")
                .setPositiveButton("直接挂载并启动", (d, w) ->
                        mountPackage(() -> mountSingleSafUriDirect(uri, displayName, sizeBytes),
                                this::showLibraryDialog))
                .setNeutralButton("导入到本地游戏库", (d, w) -> startAsyncImportCopy(launchImmediatelyAfterImport))
                .setNegativeButton("取消", (d, w) -> showLibraryDialog())
                .setOnCancelListener(d -> showLibraryDialog())
                .show();
    }

    private void startAsyncImportCopy(boolean launchAfter) {
        ProgressUi progress = showProgressDialog("正在导入游戏包", "准备复制...");
        List<Uri> urisCopy = new ArrayList<>(pendingImportUris);
        String nameCopy = pendingImportName;

        ioExecutor.execute(() -> {
            try {
                File imported = HdpLibraryManager.importVolumesFromUris(
                        this, urisCopy, nameCopy, copyProgress(progress)
                );
                runOnUiThread(() -> {
                    if (!canUpdateUi()) {
                        return;
                    }
                    progress.dismiss();
                    Toast.makeText(this, "导入完成: " + imported.getName(), Toast.LENGTH_SHORT).show();
                    if (launchAfter) {
                        mountPackage(() -> installFromLocalFile(imported, "local:" + imported.getAbsolutePath()),
                                this::showLibraryDialog);
                    } else if (libraryDialog == null) {
                        showLibraryDialog();
                    } else {
                        refreshLibraryList(false);
                    }
                });
            } catch (IOException | SecurityException e) {
                Log.e(TAG, "Import failed", e);
                runOnUiThread(() -> {
                    if (!canUpdateUi()) {
                        return;
                    }
                    progress.dismiss();
                    Toast.makeText(this, "导入失败: " + e.getMessage(), Toast.LENGTH_LONG).show();
                    showLibraryDialog();
                });
            }
        });
    }

    private void runHdpExport(File srcFile, Uri destUri) {
        ProgressUi progress = showProgressDialog("正在导出通用 .hdp", srcFile.getName());
        ioExecutor.execute(() -> {
            try {
                HdpLibraryManager.exportLocalFileToUri(
                        this, srcFile, destUri, copyProgress(progress)
                );
                runOnUiThread(() -> {
                    if (!canUpdateUi()) {
                        return;
                    }
                    progress.dismiss();
                    Toast.makeText(this, "导出成功，可直接拷到 PC 或其他手机使用", Toast.LENGTH_LONG).show();
                });
            } catch (IOException | SecurityException e) {
                runOnUiThread(() -> {
                    if (!canUpdateUi()) {
                        return;
                    }
                    progress.dismiss();
                    Toast.makeText(this, "导出失败: " + e.getMessage(), Toast.LENGTH_LONG).show();
                });
            }
        });
    }

    private void runSaveExport(Uri destUri) {
        ProgressUi progress = showProgressDialog("正在导出跨端存档", "打包 saves/ 与 config/ ...");
        ioExecutor.execute(() -> {
            try {
                int count = SaveSyncManager.exportSavesToZip(this, destUri);
                runOnUiThread(() -> {
                    progress.dismiss();
                    if (count == 0) {
                        Toast.makeText(this, "当前暂无存档文件可导出", Toast.LENGTH_LONG).show();
                    } else {
                        Toast.makeText(this, "已导出 " + count + " 个存档/配置文件（PC/Android 通用）", Toast.LENGTH_LONG).show();
                    }
                });
            } catch (IOException e) {
                runOnUiThread(() -> {
                    progress.dismiss();
                    Toast.makeText(this, "导出存档失败: " + e.getMessage(), Toast.LENGTH_LONG).show();
                });
            }
        });
    }

    private void runSaveImport(Uri srcUri) {
        ProgressUi progress = showProgressDialog("正在导入跨端存档", "解压 saves/ 与 config/ ...");
        ioExecutor.execute(() -> {
            try {
                int count = SaveSyncManager.importSavesFromZip(this, srcUri);
                runOnUiThread(() -> {
                    progress.dismiss();
                    if (count == 0) {
                        Toast.makeText(this, "压缩包内未找到 saves/ 或 config/ 目录", Toast.LENGTH_LONG).show();
                    } else {
                        Toast.makeText(this, "成功导入 " + count + " 个存档/配置文件", Toast.LENGTH_LONG).show();
                    }
                });
            } catch (IOException e) {
                runOnUiThread(() -> {
                    progress.dismiss();
                    Toast.makeText(this, "导入存档失败: " + e.getMessage(), Toast.LENGTH_LONG).show();
                });
            }
        });
    }

    // -------------------------------------------------------------------------
    // Helpers
    // -------------------------------------------------------------------------

    private boolean canUpdateUi() {
        return !isFinishing() && !isDestroyed();
    }

    private HdpLibraryManager.ProgressCallback copyProgress(ProgressUi progress) {
        return new HdpLibraryManager.ProgressCallback() {
            private long nextUpdateAt;

            @Override
            public void onProgress(long copied, long total, String status) {
                long now = SystemClock.elapsedRealtime();
                if (now >= nextUpdateAt) {
                    nextUpdateAt = now + PROGRESS_INTERVAL_MS;
                    runOnUiThread(() -> {
                        if (canUpdateUi()) {
                            progress.update(copied, total, status);
                        }
                    });
                }
            }
        };
    }

    private static final class ProgressUi {
        final AlertDialog dialog;
        final ProgressBar bar;
        final TextView detail;

        ProgressUi(AlertDialog dialog, ProgressBar bar, TextView detail) {
            this.dialog = dialog;
            this.bar = bar;
            this.detail = detail;
        }

        void update(long copied, long total, String status) {
            if (total > 0) {
                bar.setIndeterminate(false);
                int pct = (int) Math.min(100, (copied * 100L) / total);
                bar.setProgress(pct);
                detail.setText(String.format(Locale.ROOT, "%s\n%s / %s (%d%%)",
                        status, HdpLibraryManager.formatBytes(copied),
                        HdpLibraryManager.formatBytes(total), pct));
            } else {
                bar.setIndeterminate(true);
                detail.setText(status + "\n" + HdpLibraryManager.formatBytes(copied));
            }
        }

        void dismiss() {
            if (dialog.isShowing()) {
                dialog.dismiss();
            }
        }
    }

    private ProgressUi showProgressDialog(String title, String initialText) {
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(dp(20), dp(16), dp(20), dp(16));

        TextView detail = new TextView(this);
        detail.setText(initialText);
        detail.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        box.addView(detail);

        ProgressBar bar = new ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal);
        bar.setMax(100);
        bar.setIndeterminate(true);
        LinearLayout.LayoutParams barLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        barLp.topMargin = dp(12);
        bar.setLayoutParams(barLp);
        box.addView(bar);

        AlertDialog dlg = new AlertDialog.Builder(this)
                .setTitle(title)
                .setView(box)
                .setCancelable(false)
                .create();
        dlg.show();
        return new ProgressUi(dlg, bar, detail);
    }

    private Button makeActionButton(String label, String bgHex, String textHex) {
        Button btn = new Button(this);
        btn.setText(label);
        btn.setAllCaps(false);
        btn.setTextColor(Color.parseColor(textHex));
        btn.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        GradientDrawable bg = new GradientDrawable();
        bg.setColor(Color.parseColor(bgHex));
        bg.setCornerRadius(dp(8));
        btn.setBackground(bg);
        btn.setPadding(dp(14), dp(8), dp(14), dp(8));
        btn.setMinHeight(0);
        btn.setMinimumHeight(dp(38));
        return btn;
    }

    private LinearLayout.LayoutParams makeToolbarBtnLp(int leftMarginPx) {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        lp.leftMargin = leftMarginPx;
        return lp;
    }

    private int dp(int value) {
        return Math.round(TypedValue.applyDimension(
                TypedValue.COMPLEX_UNIT_DIP, value, getResources().getDisplayMetrics()));
    }

    private void dismissLibraryDialog() {
        if (libraryDialog != null && libraryDialog.isShowing()) {
            libraryDialog.dismiss();
        }
        libraryDialog = null;
        libraryAdapter = null;
        libraryStatus = null;
        libraryFooter = null;
        refreshNotification = false;
    }

    private static void closeQuietly(List<ParcelFileDescriptor> list) {
        for (ParcelFileDescriptor pfd : list) {
            try {
                pfd.close();
            } catch (IOException ignored) {
            }
        }
    }

    private void cancelAndExit() {
        dismissLibraryDialog();
        HdpPicker.cancel();
        finishAffinity();
        Process.killProcess(Process.myPid());
    }
}
