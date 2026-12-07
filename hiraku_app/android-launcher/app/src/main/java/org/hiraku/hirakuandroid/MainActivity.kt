package org.hiraku.hirakuandroid

import android.app.AlertDialog
import android.app.Dialog
import android.content.Intent
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Bundle
import android.os.Process
import android.text.InputType
import android.util.Log
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.Window
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.widget.BaseAdapter
import android.widget.Button
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ListView
import android.widget.ProgressBar
import android.widget.TextView
import android.widget.Toast
import androidx.annotation.Keep
import com.google.androidgamesdk.GameActivity
import org.hiraku.app.HdpLibraryManager
import org.hiraku.app.HdpPicker
import org.hiraku.app.SaveSyncManager
import java.io.File
import java.util.Locale
import java.util.concurrent.Executors

/**
 * Hiraku Android Launcher Activity, built directly on upstream
 * `hiraku_app/android/app/src/main/java/org/hiraku/hirakuandroid/MainActivity.kt`.
 *
 * Preserves upstream immersive fullscreen (`hideSystemUi`), `@Keep` JNI entrypoint
 * (`selectHdpPackage`), and `HdpPicker` SAF multi-volume flow, while adding a local
 * `.hdp` game library and PC-compatible save archive (`.zip`) sync overlay.
 */
@Keep
class MainActivity : GameActivity() {

    companion object {
        private const val TAG = "HirakuLauncher"
        private const val REQ_IMPORT_HDP = 0x4901
        private const val REQ_EXPORT_SAVES = 0x4902
        private const val REQ_IMPORT_SAVES = 0x4903
        private const val REQ_EXPORT_GAME = 0x4904

        init {
            System.loadLibrary("hiraku_app")
        }
    }

    private val ioExecutor = Executors.newSingleThreadExecutor()

    private val hdpPicker by lazy {
        HdpPicker(
            activity = this,
            onInstalled = { name, uri, sizeBytes ->
                HdpLibraryManager.addOrUpdateSafReference(this, uri, name, sizeBytes)
                HdpLibraryManager.markLastPlayed(this, "saf:$uri")
                dismissLibraryDialog()
                hideSystemUi()
            },
            onCancelled = {
                // Return to library if dialog is open; otherwise exit cleanly.
                if (libraryDialog == null || libraryDialog?.isShowing != true) {
                    showLibraryDialog()
                }
            }
        )
    }

    private var libraryDialog: Dialog? = null
    private var libraryAdapter: LibraryAdapter? = null
    private var libraryStatus: TextView? = null
    private var libraryFooter: TextView? = null
    private var pendingExportFile: File? = null
    private var pickerFlowStarted = false
    private var packageMounted = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window?.let { w ->
            w.setBackgroundDrawable(ColorDrawable(Color.parseColor("#0B0F17")))
            w.setDecorFitsSystemWindows(false)
            w.attributes = w.attributes.apply {
                layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            }
        }
        hideSystemUi()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) {
            hideSystemUi()
        }
    }

    private fun hideSystemUi() {
        window?.insetsController?.apply {
            hide(WindowInsets.Type.systemBars())
            systemBarsBehavior = WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        }
    }

    override fun onDestroy() {
        val finishing = isFinishing
        dismissLibraryDialog()
        ioExecutor.shutdownNow()
        super.onDestroy()
        // Hiraku's native Android HDP selection uses process-wide OnceLock state.
        // Terminate cleanly on finish so the next launch starts with a fresh engine.
        if (finishing) {
            Process.killProcess(Process.myPid())
        }
    }

    /**
     * Called by Rust (`hiraku_engine::vfs::platform::android::request_selection`)
     * when no bundled `assets/main.hdp` exists.
     */
    @Keep
    fun selectHdpPackage() {
        runOnUiThread {
            if (isFinishing || isDestroyed || pickerFlowStarted) return@runOnUiThread
            pickerFlowStarted = true
            if (tryLaunchFromIntent()) return@runOnUiThread
            showLibraryDialog()
        }
    }

    private fun tryLaunchFromIntent(): Boolean {
        val intent = intent ?: return false
        val directPath = intent.getStringExtra("hdp_path")?.trim()
        if (!directPath.isNullOrEmpty()) {
            val file = File(directPath)
            mountLocalFile(file, "local:${file.absolutePath}")
            return true
        }
        val data = intent.data
        if (data != null) {
            hdpPicker.openPickedUri(data)
            return true
        }
        return false
    }

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (hdpPicker.onActivityResult(requestCode, resultCode, data)) {
            return
        }
        val uri = data?.data
        if (resultCode == RESULT_OK && uri != null) {
            when (requestCode) {
                REQ_IMPORT_HDP -> {
                    importHdpToLibrary(uri)
                    return
                }
                REQ_EXPORT_SAVES -> {
                    exportSavesZip(uri)
                    return
                }
                REQ_IMPORT_SAVES -> {
                    importSavesZip(uri)
                    return
                }
                REQ_EXPORT_GAME -> {
                    val file = pendingExportFile
                    pendingExportFile = null
                    if (file != null) {
                        exportLocalGame(file, uri)
                        return
                    }
                }
            }
        }
        super.onActivityResult(requestCode, resultCode, data)
    }

    // -------------------------------------------------------------------------
    // Local Mount / Cancel
    // -------------------------------------------------------------------------

    private fun mountLocalFile(file: File, entryId: String) {
        ioExecutor.execute {
            try {
                HdpPicker.installLocalFile(file)
                HdpLibraryManager.markLastPlayed(this, entryId)
                packageMounted = true
                runOnUiThread {
                    dismissLibraryDialog()
                    hideSystemUi()
                }
            } catch (e: Exception) {
                Log.e(TAG, "Failed to mount local HDP: ${file.absolutePath}", e)
                runOnUiThread {
                    Toast.makeText(this, "启动失败: ${e.message}", Toast.LENGTH_LONG).show()
                    showLibraryDialog()
                }
            }
        }
    }

    private fun cancelAndExit() {
        dismissLibraryDialog()
        if (!packageMounted) {
            HdpPicker.cancelSelection()
        }
        finish()
    }

    private fun dismissLibraryDialog() {
        libraryDialog?.let { dlg ->
            if (dlg.isShowing) {
                runCatching { dlg.dismiss() }
            }
        }
        libraryDialog = null
    }

    // -------------------------------------------------------------------------
    // Library UI Dialog
    // -------------------------------------------------------------------------

    private fun showLibraryDialog() {
        if (isFinishing || isDestroyed) return
        if (libraryDialog?.isShowing == true) {
            refreshLibraryList(false)
            return
        }

        val dialog = Dialog(this, android.R.style.Theme_DeviceDefault_NoActionBar_Fullscreen)
        dialog.requestWindowFeature(Window.FEATURE_NO_TITLE)
        dialog.setCancelable(true)
        dialog.setOnCancelListener { cancelAndExit() }

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#11151E"))
            setPadding(dp(18), dp(14), dp(18), dp(14))
        }

        // Header
        val header = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        val titleCol = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        }
        titleCol.addView(TextView(this).apply {
            text = "Hiraku 通用启动器 (v0.1.8)"
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 20f)
            typeface = Typeface.DEFAULT_BOLD
        })
        titleCol.addView(TextView(this).apply {
            text = "单文件 .hdp 按需流式读取 · 支持本地库与跨端存档同步"
            setTextColor(Color.parseColor("#94A3B8"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
        })
        header.addView(titleCol)
        header.addView(makeActionButton("退出", "#334155", "#E2E8F0") { cancelAndExit() })
        root.addView(header)

        // Toolbar
        val toolbar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = dp(12)
                bottomMargin = dp(12)
            }
        }
        toolbar.addView(
            makeActionButton("打开外部 .hdp", "#2563EB", "#FFFFFF") { hdpPicker.open() },
            makeToolbarLp(0)
        )
        toolbar.addView(
            makeActionButton("+ 导入到库", "#0F766E", "#FFFFFF") { launchImportHdpPicker() },
            makeToolbarLp(dp(8))
        )
        toolbar.addView(
            makeActionButton("导出存档", "#1E293B", "#E2E8F0") { launchExportSavesPicker() },
            makeToolbarLp(dp(8))
        )
        toolbar.addView(
            makeActionButton("导入存档", "#1E293B", "#E2E8F0") { launchImportSavesPicker() },
            makeToolbarLp(dp(8))
        )
        toolbar.addView(
            makeActionButton("刷新", "#1E293B", "#CBD5E1") { refreshLibraryList(true) },
            makeToolbarLp(dp(8))
        )
        root.addView(toolbar)

        // List + Empty Status
        val content = FrameLayout(this)
        root.addView(content, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))

        val adapter = LibraryAdapter()
        libraryAdapter = adapter
        val listView = ListView(this).apply {
            divider = null
            cacheColorHint = Color.TRANSPARENT
            this.adapter = adapter
        }
        content.addView(
            listView,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT
            )
        )

        val statusTv = TextView(this).apply {
            text = "正在扫描游戏库…"
            setTextColor(Color.parseColor("#94A3B8"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
            gravity = Gravity.CENTER
            setPadding(dp(24), dp(16), dp(24), dp(16))
        }
        libraryStatus = statusTv
        content.addView(
            statusTv,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT
            )
        )

        val footerTv = TextView(this).apply {
            setTextColor(Color.parseColor("#64748B"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
            ).apply {
                topMargin = dp(8)
            }
        }
        libraryFooter = footerTv
        root.addView(footerTv)

        dialog.setContentView(root)
        libraryDialog = dialog
        dialog.show()
        refreshLibraryList(false)
    }

    private fun refreshLibraryList(notifyWhenDone: Boolean) {
        ioExecutor.execute {
            val gamesDir = HdpLibraryManager.getImportedGamesDir(this)
            val rootDir = gamesDir.parentFile ?: gamesDir
            val entries = HdpLibraryManager.loadAllEntries(this, rootDir)
            val lastId = HdpLibraryManager.getLastPlayedId(this)
            runOnUiThread {
                if (isFinishing || isDestroyed || libraryDialog == null) return@runOnUiThread
                libraryAdapter?.replace(entries, lastId)
                libraryStatus?.text =
                    "尚未发现游戏包 (.hdp)\n\n点击「打开外部 .hdp」直接挂载，或将 .hdp 放到：\n${gamesDir.absolutePath}"
                libraryStatus?.visibility = if (entries.isEmpty()) View.VISIBLE else View.GONE
                libraryFooter?.text = "本地游戏目录: ${rootDir.absolutePath}"
                if (notifyWhenDone) {
                    Toast.makeText(this, "已刷新游戏库 (${entries.size})", Toast.LENGTH_SHORT).show()
                }
            }
        }
    }

    private inner class LibraryAdapter : BaseAdapter() {
        private var entries: List<HdpLibraryManager.LibraryEntry> = emptyList()
        private var lastId: String? = null

        fun replace(updated: List<HdpLibraryManager.LibraryEntry>, lastPlayedId: String?) {
            entries = updated
            lastId = lastPlayedId
            notifyDataSetChanged()
        }

        override fun getCount(): Int = entries.size
        override fun getItem(position: Int): HdpLibraryManager.LibraryEntry = entries[position]
        override fun getItemId(position: Int): Long = position.toLong()

        override fun getView(position: Int, convertView: View?, parent: ViewGroup?): View {
            val entry = getItem(position)
            val isLast = entry.id == lastId
            val card = LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(dp(16), dp(12), dp(12), dp(12))
                background = GradientDrawable().apply {
                    cornerRadius = dp(10).toFloat()
                    setColor(Color.parseColor(if (isLast) "#1B283D" else "#1A202C"))
                    setStroke(dp(1), Color.parseColor(if (isLast) "#3B82F6" else "#2D3748"))
                }
            }

            val infoCol = LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.VERTICAL
                layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
            }
            infoCol.addView(TextView(this@MainActivity).apply {
                text = if (isLast) "${entry.displayName}  [上次游玩]" else entry.displayName
                setTextColor(Color.WHITE)
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 16f)
                typeface = Typeface.DEFAULT_BOLD
            })
            infoCol.addView(TextView(this@MainActivity).apply {
                text = entry.subtitle()
                setTextColor(Color.parseColor("#94A3B8"))
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            })
            card.addView(infoCol)

            card.addView(makeActionButton("启动", "#2563EB", "#FFFFFF") {
                if (entry.isLocalFile && entry.localFile != null) {
                    mountLocalFile(entry.localFile, entry.id)
                } else if (entry.safUri != null) {
                    hdpPicker.openPickedUri(entry.safUri)
                }
            })

            card.addView(
                makeActionButton("管理", "#334155", "#E2E8F0") { showEntryActions(entry) }.apply {
                    layoutParams = LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.WRAP_CONTENT,
                        ViewGroup.LayoutParams.WRAP_CONTENT
                    ).apply { leftMargin = dp(8) }
                }
            )

            val wrapper = FrameLayout(this@MainActivity).apply {
                setPadding(0, 0, 0, dp(10))
                addView(card)
            }
            return wrapper
        }
    }

    private fun showEntryActions(entry: HdpLibraryManager.LibraryEntry) {
        val options = if (entry.isLocalFile) {
            arrayOf("重命名", "导出 .hdp", "删除")
        } else {
            arrayOf("从列表移除")
        }
        AlertDialog.Builder(this)
            .setTitle(entry.displayName)
            .setItems(options) { _, which ->
                if (!entry.isLocalFile) {
                    entry.safUri?.let { HdpLibraryManager.removeSafReference(this, it) }
                    refreshLibraryList(false)
                    return@setItems
                }
                val file = entry.localFile ?: return@setItems
                when (which) {
                    0 -> promptRename(file, entry.displayName)
                    1 -> launchExportGamePicker(file)
                    2 -> confirmDelete(file, entry.displayName)
                }
            }
            .show()
    }

    private fun promptRename(file: File, currentName: String) {
        val input = EditText(this).apply {
            inputType = InputType.TYPE_CLASS_TEXT
            setText(currentName)
            setSelection(text.length)
        }
        AlertDialog.Builder(this)
            .setTitle("重命名游戏包")
            .setView(input)
            .setPositiveButton("确定") { _, _ ->
                val target = input.text.toString().trim()
                ioExecutor.execute {
                    try {
                        HdpLibraryManager.renameLocalPackage(file, target)
                        runOnUiThread {
                            Toast.makeText(this, "重命名成功", Toast.LENGTH_SHORT).show()
                            refreshLibraryList(false)
                        }
                    } catch (e: Exception) {
                        runOnUiThread {
                            Toast.makeText(this, "重命名失败: ${e.message}", Toast.LENGTH_LONG).show()
                        }
                    }
                }
            }
            .setNegativeButton("取消", null)
            .show()
    }

    private fun confirmDelete(file: File, title: String) {
        AlertDialog.Builder(this)
            .setTitle("删除 $title")
            .setMessage("将从本地游戏库删除该 .hdp 文件，存档不会丢失。")
            .setPositiveButton("删除") { _, _ ->
                ioExecutor.execute {
                    val ok = HdpLibraryManager.deleteLocalPackage(file)
                    runOnUiThread {
                        Toast.makeText(this, if (ok) "已删除" else "删除失败", Toast.LENGTH_SHORT).show()
                        refreshLibraryList(false)
                    }
                }
            }
            .setNegativeButton("取消", null)
            .show()
    }

    // -------------------------------------------------------------------------
    // Import / Export Pickers
    // -------------------------------------------------------------------------

    private fun launchImportHdpPicker() {
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "*/*"
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        startActivityForResult(intent, REQ_IMPORT_HDP)
    }

    private fun launchExportSavesPicker() {
        val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "application/zip"
            putExtra(Intent.EXTRA_TITLE, "hiraku-saves.zip")
        }
        startActivityForResult(intent, REQ_EXPORT_SAVES)
    }

    private fun launchImportSavesPicker() {
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "application/zip"
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        startActivityForResult(intent, REQ_IMPORT_SAVES)
    }

    private fun launchExportGamePicker(file: File) {
        pendingExportFile = file
        val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "application/octet-stream"
            putExtra(Intent.EXTRA_TITLE, file.name)
        }
        startActivityForResult(intent, REQ_EXPORT_GAME)
    }

    private fun importHdpToLibrary(uri: Uri) {
        val progress = showProgressDialog("正在导入游戏包…")
        ioExecutor.execute {
            try {
                val baseName = HdpLibraryManager.queryDocumentInfo(this, uri).name
                val imported = HdpLibraryManager.importVolumesFromUris(
                    this,
                    listOf(uri),
                    baseName
                ) { copied, total, status ->
                    runOnUiThread {
                        val pct = if (total > 0L) ((copied * 100L) / total).toInt() else 0
                        progress.second.text = "$status ($pct%)"
                    }
                }
                runOnUiThread {
                    progress.first.dismiss()
                    Toast.makeText(this, "已导入: ${imported.name}", Toast.LENGTH_SHORT).show()
                    refreshLibraryList(false)
                }
            } catch (e: Exception) {
                runOnUiThread {
                    progress.first.dismiss()
                    Toast.makeText(this, "导入失败: ${e.message}", Toast.LENGTH_LONG).show()
                }
            }
        }
    }

    private fun exportLocalGame(file: File, destUri: Uri) {
        val progress = showProgressDialog("正在导出 ${file.name}…")
        ioExecutor.execute {
            try {
                HdpLibraryManager.exportLocalFileToUri(this, file, destUri) { copied, total, status ->
                    runOnUiThread {
                        val pct = if (total > 0L) ((copied * 100L) / total).toInt() else 0
                        progress.second.text = "$status ($pct%)"
                    }
                }
                runOnUiThread {
                    progress.first.dismiss()
                    Toast.makeText(this, "导出完成", Toast.LENGTH_SHORT).show()
                }
            } catch (e: Exception) {
                runOnUiThread {
                    progress.first.dismiss()
                    Toast.makeText(this, "导出失败: ${e.message}", Toast.LENGTH_LONG).show()
                }
            }
        }
    }

    private fun exportSavesZip(destUri: Uri) {
        ioExecutor.execute {
            try {
                val count = SaveSyncManager.exportSavesToZip(this, destUri)
                runOnUiThread {
                    Toast.makeText(
                        this,
                        String.format(Locale.ROOT, "已导出 %d 个存档/配置文件", count),
                        Toast.LENGTH_LONG
                    ).show()
                }
            } catch (e: Exception) {
                runOnUiThread {
                    Toast.makeText(this, "导出存档失败: ${e.message}", Toast.LENGTH_LONG).show()
                }
            }
        }
    }

    private fun importSavesZip(srcUri: Uri) {
        ioExecutor.execute {
            try {
                val count = SaveSyncManager.importSavesFromZip(this, srcUri)
                runOnUiThread {
                    Toast.makeText(
                        this,
                        String.format(Locale.ROOT, "已导入 %d 个存档/配置文件", count),
                        Toast.LENGTH_LONG
                    ).show()
                }
            } catch (e: Exception) {
                runOnUiThread {
                    Toast.makeText(this, "导入存档失败: ${e.message}", Toast.LENGTH_LONG).show()
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // UI Helpers
    // -------------------------------------------------------------------------

    private fun showProgressDialog(initialText: String): Pair<AlertDialog, TextView> {
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(20), dp(18), dp(20), dp(18))
        }
        box.addView(ProgressBar(this))
        val tv = TextView(this).apply {
            text = initialText
            setPadding(dp(14), 0, 0, 0)
        }
        box.addView(tv)
        val dialog = AlertDialog.Builder(this)
            .setCancelable(false)
            .setView(box)
            .create()
        dialog.show()
        return dialog to tv
    }

    private fun makeActionButton(
        label: String,
        bgHex: String,
        fgHex: String,
        onClick: () -> Unit
    ): Button = Button(this).apply {
        text = label
        isAllCaps = false
        setTextColor(Color.parseColor(fgHex))
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
        setPadding(dp(14), dp(8), dp(14), dp(8))
        minHeight = 0
        minimumHeight = 0
        background = GradientDrawable().apply {
            cornerRadius = dp(8).toFloat()
            setColor(Color.parseColor(bgHex))
        }
        setOnClickListener { onClick() }
    }

    private fun makeToolbarLp(leftMarginPx: Int): LinearLayout.LayoutParams =
        LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.WRAP_CONTENT,
            ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply {
            leftMargin = leftMarginPx
        }

    private fun dp(value: Int): Int =
        TypedValue.applyDimension(
            TypedValue.COMPLEX_UNIT_DIP,
            value.toFloat(),
            resources.displayMetrics
        ).toInt()
}
