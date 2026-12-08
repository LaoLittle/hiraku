package org.hiraku.app

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import android.widget.Toast
import java.io.IOException
import java.util.Locale

class HdpPicker(private val activity: Activity) {
    companion object {
        private const val MAIN = 0x4844
        private const val DIRECTORY = 0x4845
        @JvmStatic private external fun volumeCount(fd: Int): Int
        @JvmStatic private external fun installNamed(name: String, descriptors: IntArray): String?
        @JvmStatic private external fun cancel()
    }

    private var main: Uri? = null
    private var mainName = ""
    private var count = 0
    private var showing = false

    fun open() {
        if (showing) return
        showing = true
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "*/*"
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        activity.startActivityForResult(intent, MAIN)
    }

    fun onActivityResult(request: Int, result: Int, data: Intent?): Boolean {
        if (request != MAIN && request != DIRECTORY) return false
        val uri = data?.data
        if (result != Activity.RESULT_OK || uri == null) {
            showing = false
            cancel()
            return true
        }
        try {
            if (request == MAIN) {
                main = uri
                mainName = displayName(uri)
                if (!mainName.lowercase(Locale.ROOT).endsWith(".hdp")) {
                    throw IOException("Select the main .hdp file, not a continuation volume")
                }
                count = openDescriptor(uri).use { volumeCount(it.fd) }
                if (count <= 0) throw IOException("The selected file is not a valid HDP main volume")
                if (count == 1) installPackage(null) else openDirectory()
            } else {
                installPackage(uri)
            }
        } catch (error: Exception) {
            Toast.makeText(activity, error.message, Toast.LENGTH_LONG).show()
            if (request == DIRECTORY) openDirectory()
            else { showing = false; open() }
        }
        return true
    }

    private fun openDirectory() {
        Toast.makeText(activity, "Select the folder containing $mainName and its continuation volumes", Toast.LENGTH_LONG).show()
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply {
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            putExtra(DocumentsContract.EXTRA_INITIAL_URI, main)
        }
        activity.startActivityForResult(intent, DIRECTORY)
    }

    private fun displayName(uri: Uri): String = activity.contentResolver.query(
        uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null
    ).use { cursor ->
        if (cursor == null || !cursor.moveToFirst()) throw IOException("Cannot read selected file name")
        cursor.getString(0) ?: throw IOException("Selected file has no name")
    }

    private fun openDescriptor(uri: Uri): ParcelFileDescriptor =
        activity.contentResolver.openFileDescriptor(uri, "r")
            ?: throw IOException("Cannot open selected HDP file")

    private fun installPackage(tree: Uri?) {
        val siblings = mutableMapOf<String, Uri>()
        if (tree != null) {
            val children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree))
            activity.contentResolver.query(children, arrayOf(
                DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                DocumentsContract.Document.COLUMN_DISPLAY_NAME
            ), null, null, null).use { cursor ->
                if (cursor == null) throw IOException("Cannot read selected folder")
                while (cursor.moveToNext()) {
                    siblings[cursor.getString(1)] = DocumentsContract.buildDocumentUriUsingTree(tree, cursor.getString(0))
                }
            }
            if (mainName !in siblings) throw IOException("Select the folder containing $mainName")
        }
        val opened = mutableListOf<ParcelFileDescriptor>()
        try {
            val descriptors = IntArray(count) { index ->
                val name = if (index == 0) mainName else mainName + String.format(Locale.ROOT, ".%03d", index)
                val uri = if (index == 0) main else siblings[name]
                if (uri == null) throw IOException("Missing continuation volume: $name")
                openDescriptor(uri).also { opened.add(it) }.fd
            }
            installNamed(mainName, descriptors)?.let { throw IOException(it) }
            showing = false
        } finally {
            opened.forEach { it.close() }
        }
    }
}
