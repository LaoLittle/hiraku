package org.hiraku.app

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import android.widget.Toast
import java.io.File
import java.io.IOException
import java.util.Locale

/**
 * Upstream Hiraku HDP picker and JNI bridge (`org.hiraku.app.HdpPicker`).
 *
 * Preserves the exact native JNI signatures expected by `hiraku_engine::vfs::platform::android`
 * (`volumeCount`, `install`, `cancel`), while also exposing helpers for mounting local library
 * `.hdp` packages and persisting SAF references.
 */
class HdpPicker(
    private val activity: Activity,
    private val onInstalled: ((displayName: String, uri: Uri, sizeBytes: Long) -> Unit)? = null,
    private val onCancelled: (() -> Unit)? = null,
) {
    companion object {
        private const val MAIN = 0x4844
        private const val DIRECTORY = 0x4845

        init {
            System.loadLibrary("hiraku_app")
        }

        @JvmStatic private external fun volumeCount(fd: Int): Int
        @JvmStatic private external fun install(descriptors: IntArray): String?
        @JvmStatic private external fun cancel()

        @JvmStatic
        fun volumeCountFd(fd: Int): Int = volumeCount(fd)

        @JvmStatic
        fun installDescriptors(descriptors: IntArray): String? = install(descriptors)

        @JvmStatic
        fun cancelSelection() = cancel()

        /**
         * Mounts a local `.hdp` file (plus any `.001`, `.002`, ... continuation volumes)
         * zero-copy via `ParcelFileDescriptor` and closes all descriptors synchronously
         * after native `dup()` completes.
         */
        @Throws(IOException::class)
        fun installLocalFile(mainFile: File) {
            if (!mainFile.isFile) {
                throw IOException("找不到游戏包文件: ${mainFile.absolutePath}")
            }
            val opened = mutableListOf<ParcelFileDescriptor>()
            try {
                val mainPfd = ParcelFileDescriptor.open(mainFile, ParcelFileDescriptor.MODE_READ_ONLY)
                opened.add(mainPfd)
                val count = volumeCount(mainPfd.fd)
                if (count <= 0) {
                    throw IOException("无效的 HDP 主卷: ${mainFile.name}")
                }
                val descriptors = IntArray(count)
                descriptors[0] = mainPfd.fd
                for (index in 1 until count) {
                    val sibling = File(
                        mainFile.parentFile,
                        mainFile.name + String.format(Locale.ROOT, ".%03d", index)
                    )
                    if (!sibling.isFile) {
                        throw IOException("缺少续卷文件: ${sibling.name}")
                    }
                    val pfd = ParcelFileDescriptor.open(sibling, ParcelFileDescriptor.MODE_READ_ONLY)
                    opened.add(pfd)
                    descriptors[index] = pfd.fd
                }
                install(descriptors)?.let { throw IOException(it) }
            } finally {
                opened.forEach { runCatching { it.close() } }
            }
        }
    }

    private var main: Uri? = null
    private var mainName = ""
    private var mainSize = 0L
    private var count = 0
    private var showing = false

    fun open() {
        if (showing) return
        showing = true
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "*/*"
            addFlags(
                Intent.FLAG_GRANT_READ_URI_PERMISSION or
                    Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
            )
        }
        activity.startActivityForResult(intent, MAIN)
    }

    fun openPickedUri(uri: Uri) {
        try {
            main = uri
            val meta = queryMeta(uri)
            mainName = meta.first
            mainSize = meta.second
            if (!mainName.lowercase(Locale.ROOT).endsWith(".hdp")) {
                throw IOException("请选择主 .hdp 文件，而不是续卷")
            }
            count = openDescriptor(uri).use { volumeCount(it.fd) }
            if (count <= 0) throw IOException("所选文件不是有效的 HDP 主卷")
            if (count == 1) {
                installPackage(null)
            } else {
                showing = true
                openDirectory()
            }
        } catch (error: Exception) {
            showing = false
            Toast.makeText(activity, error.message, Toast.LENGTH_LONG).show()
            onCancelled?.invoke()
        }
    }

    fun onActivityResult(request: Int, result: Int, data: Intent?): Boolean {
        if (request != MAIN && request != DIRECTORY) return false
        val uri = data?.data
        if (result != Activity.RESULT_OK || uri == null) {
            showing = false
            if (onCancelled != null) {
                onCancelled.invoke()
            } else {
                cancel()
                activity.finish()
            }
            return true
        }
        try {
            if (request == MAIN) {
                runCatching {
                    activity.contentResolver.takePersistableUriPermission(
                        uri,
                        Intent.FLAG_GRANT_READ_URI_PERMISSION
                    )
                }
                main = uri
                val meta = queryMeta(uri)
                mainName = meta.first
                mainSize = meta.second
                if (!mainName.lowercase(Locale.ROOT).endsWith(".hdp")) {
                    throw IOException("请选择主 .hdp 文件，而不是续卷")
                }
                count = openDescriptor(uri).use { volumeCount(it.fd) }
                if (count <= 0) throw IOException("所选文件不是有效的 HDP 主卷")
                if (count == 1) installPackage(null) else openDirectory()
            } else {
                installPackage(uri)
            }
        } catch (error: Exception) {
            Toast.makeText(activity, error.message, Toast.LENGTH_LONG).show()
            if (request == DIRECTORY) openDirectory()
            else {
                showing = false
                if (onCancelled != null) onCancelled.invoke() else open()
            }
        }
        return true
    }

    private fun openDirectory() {
        Toast.makeText(
            activity,
            "请选择包含 $mainName 及其续卷的文件夹",
            Toast.LENGTH_LONG
        ).show()
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply {
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            putExtra(DocumentsContract.EXTRA_INITIAL_URI, main)
        }
        activity.startActivityForResult(intent, DIRECTORY)
    }

    private fun queryMeta(uri: Uri): Pair<String, Long> = activity.contentResolver.query(
        uri,
        arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE),
        null,
        null,
        null
    ).use { cursor ->
        if (cursor == null || !cursor.moveToFirst()) throw IOException("无法读取所选文件名")
        val name = cursor.getString(0) ?: throw IOException("所选文件没有文件名")
        val size = if (!cursor.isNull(1)) cursor.getLong(1) else 0L
        name to size
    }

    private fun openDescriptor(uri: Uri): ParcelFileDescriptor =
        activity.contentResolver.openFileDescriptor(uri, "r")
            ?: throw IOException("无法打开所选 HDP 文件")

    private fun installPackage(tree: Uri?) {
        val siblings = mutableMapOf<String, Uri>()
        if (tree != null) {
            val children = DocumentsContract.buildChildDocumentsUriUsingTree(
                tree,
                DocumentsContract.getTreeDocumentId(tree)
            )
            activity.contentResolver.query(
                children,
                arrayOf(
                    DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                    DocumentsContract.Document.COLUMN_DISPLAY_NAME
                ),
                null,
                null,
                null
            ).use { cursor ->
                if (cursor == null) throw IOException("无法读取所选文件夹")
                while (cursor.moveToNext()) {
                    siblings[cursor.getString(1)] =
                        DocumentsContract.buildDocumentUriUsingTree(tree, cursor.getString(0))
                }
            }
            if (mainName !in siblings) throw IOException("请选择包含 $mainName 的文件夹")
        }
        val opened = mutableListOf<ParcelFileDescriptor>()
        try {
            val descriptors = IntArray(count) { index ->
                val name = if (index == 0) mainName else mainName + String.format(Locale.ROOT, ".%03d", index)
                val uri = if (index == 0) main else siblings[name]
                if (uri == null) throw IOException("缺少续卷文件: $name")
                openDescriptor(uri).also { opened.add(it) }.fd
            }
            install(descriptors)?.let { throw IOException(it) }
            showing = false
            main?.let { onInstalled?.invoke(mainName, it, mainSize) }
        } finally {
            opened.forEach { runCatching { it.close() } }
        }
    }
}
