package dev.knoir.symphony

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.webkit.WebView
import androidx.activity.enableEdgeToEdge
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat

class MainActivity : TauriActivity() {
    companion object {
        private const val REQ_POST_NOTIFICATIONS = 4701
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        SymphonyNativeBridge.initialize(applicationContext)
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)

        requestNotificationPermissionIfNeeded()
        startMeshForegroundService()
    }

    override fun onResume() {
        super.onResume()
        startMeshForegroundService()
    }

    override fun onWebViewCreate(webView: WebView) {
        super.onWebViewCreate(webView)
        webView.settings.setSupportZoom(false)
        webView.settings.builtInZoomControls = false
        webView.settings.displayZoomControls = false
    }

    private fun requestNotificationPermissionIfNeeded() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            val granted = ContextCompat.checkSelfPermission(
                this,
                Manifest.permission.POST_NOTIFICATIONS
            ) == PackageManager.PERMISSION_GRANTED
            if (!granted) {
                ActivityCompat.requestPermissions(
                    this,
                    arrayOf(Manifest.permission.POST_NOTIFICATIONS),
                    REQ_POST_NOTIFICATIONS
                )
            }
        }
    }

    private fun startMeshForegroundService() {
        val intent = Intent(this, SymphonyMeshForegroundService::class.java).apply {
            action = SymphonyMeshForegroundService.ACTION_START_DEFAULT
        }
        try {
            ContextCompat.startForegroundService(this, intent)
        } catch (_: Throwable) {
        }
    }
}
