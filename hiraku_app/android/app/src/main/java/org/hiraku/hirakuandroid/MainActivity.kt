package org.hiraku.hirakuandroid

import android.view.WindowInsets
import android.view.WindowInsetsController
import android.content.Intent
import org.hiraku.app.HdpPicker
import androidx.annotation.Keep
import com.google.androidgamesdk.GameActivity

@Keep
class MainActivity : GameActivity() {
    private val hdpPicker = HdpPicker(this)

    fun selectHdpPackage() {
        runOnUiThread { hdpPicker.open() }
    }

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (!hdpPicker.onActivityResult(requestCode, resultCode, data)) {
            super.onActivityResult(requestCode, resultCode, data)
        }
    }
    companion object {
        init {
            System.loadLibrary("hiraku_app")
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) {
            hideSystemUi()
        }
    }

    private fun hideSystemUi() {
        window.insetsController?.apply {
            hide(WindowInsets.Type.systemBars())
            systemBarsBehavior = WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        }
    }
}
