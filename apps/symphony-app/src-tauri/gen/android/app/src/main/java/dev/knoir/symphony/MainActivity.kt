package dev.knoir.symphony

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.OpenableColumns
import android.util.Log
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import java.io.File
import java.io.FileOutputStream
import java.util.Locale
import java.util.concurrent.CompletableFuture
import java.util.concurrent.atomic.AtomicReference

class MainActivity : TauriActivity() {
    companion object {
        private const val TAG = "SymphonyMainActivity"
        private const val REQ_POST_NOTIFICATIONS = 4701
    }

    private val pendingModelPick = AtomicReference<CompletableFuture<String>?>(null)
    private val pendingFolderPick = AtomicReference<CompletableFuture<String>?>(null)
    private var appWebView: WebView? = null
    @Volatile
    private var lastInsetsJs: String? = null

    private val backPressedCallback = object : OnBackPressedCallback(false) {
        override fun handleOnBackPressed() {
            val webView = appWebView
            if (webView == null) {
                isEnabled = false
                onBackPressedDispatcher.onBackPressed()
                return
            }
            webView.evaluateJavascript(
                "(function(){try{return !!(window.__symphonyHandleBack && window.__symphonyHandleBack());}catch(_){return false;}})()"
            ) { result ->
                if (result != "true") {
                    isEnabled = false
                    onBackPressedDispatcher.onBackPressed()
                }
            }
        }
    }

    private inner class AndroidBackBridge {
        @JavascriptInterface
        fun setCanGoBack(canGoBack: Boolean) {
            runOnUiThread {
                backPressedCallback.isEnabled = canGoBack
            }
        }
    }

    private inner class AndroidSystemUiBridge {
        @JavascriptInterface
        fun setLightSystemBars(isLight: Boolean) {
            runOnUiThread {
                val controller = WindowCompat.getInsetsController(window, window.decorView)
                controller.isAppearanceLightStatusBars = isLight
                controller.isAppearanceLightNavigationBars = isLight
            }
        }

        @JavascriptInterface
        fun requestInsetsSync() {
            runOnUiThread {
                val webView = appWebView ?: return@runOnUiThread
                val cached = lastInsetsJs
                if (cached != null) {
                    webView.evaluateJavascript(cached, null)
                }
                ViewCompat.requestApplyInsets(webView)
            }
        }
    }

    private fun pushWindowInsetsToWebView(webView: WebView, insets: WindowInsetsCompat) {
        val density = resources.displayMetrics.density.coerceAtLeast(1f)
        val systemAndCutout = insets.getInsets(
            WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
        )
        val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
        val topDp = systemAndCutout.top / density
        val bottomDp = systemAndCutout.bottom / density
        val leftDp = systemAndCutout.left / density
        val rightDp = systemAndCutout.right / density
        val imeExtraDp = ((ime.bottom - systemAndCutout.bottom).coerceAtLeast(0)) / density

        val js = String.format(
            Locale.US,
            "(function(){var r=document.documentElement;if(!r)return;" +
                "r.style.setProperty('--android-inset-top','%.2fpx');" +
                "r.style.setProperty('--android-inset-bottom','%.2fpx');" +
                "r.style.setProperty('--android-inset-left','%.2fpx');" +
                "r.style.setProperty('--android-inset-right','%.2fpx');" +
                "r.style.setProperty('--android-ime-bottom','%.2fpx');})()",
            topDp,
            bottomDp,
            leftDp,
            rightDp,
            imeExtraDp,
        )
        lastInsetsJs = js
        webView.evaluateJavascript(js, null)
    }

    private val openModelDocumentLauncher =
        registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri: Uri? ->
            handlePickedModelUri(uri)
        }

    private val openDocumentTreeLauncher =
        registerForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri: Uri? ->
            handlePickedFolderUri(uri)
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        SymphonyNativeBridge.initialize(applicationContext)
        SymphonyNativeBridge.attachActivity(this)
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        onBackPressedDispatcher.addCallback(this, backPressedCallback)

        requestNotificationPermissionIfNeeded()
        handleNotificationTapIntent(intent)
        if (SymphonyMeshForegroundService.isPersistedShareEnabled(applicationContext)) {
            startMeshForegroundService()
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleNotificationTapIntent(intent)
    }

    private fun handleNotificationTapIntent(intent: Intent?) {
        if (intent?.action != SymphonyNotifications.ACTION_NOTIFICATION_TAP) return
        val key = intent.getStringExtra(SymphonyNotifications.EXTRA_KEY).orEmpty()
        if (key.isBlank()) return
        val actionId = intent.getStringExtra(SymphonyNotifications.EXTRA_ACTION_ID) ?: "default"
        val navJson = intent.getStringExtra(SymphonyNotifications.EXTRA_NAV_JSON).orEmpty()
        val approvalId = intent.getStringExtra(SymphonyNotifications.EXTRA_APPROVAL_ID).orEmpty()
        val goalId = intent.getStringExtra(SymphonyNotifications.EXTRA_GOAL_ID).orEmpty()
        SymphonyNotifications.cancelNotification(applicationContext, key)
        SymphonyNativeBridge.notifyNotificationInteraction(
            key = key,
            actionId = actionId,
            navigationJson = navJson,
            approvalId = approvalId,
            goalId = goalId,
        )
    }

    override fun onResume() {
        super.onResume()
        SymphonyNativeBridge.attachActivity(this)
        appWebView?.onResume()
        appWebView?.resumeTimers()
        SymphonyNativeBridge.notifyAppForegroundChanged(true)
        if (SymphonyMeshForegroundService.isPersistedShareEnabled(applicationContext)) {
            startMeshForegroundService()
        }
    }

    override fun onStop() {
        SymphonyNativeBridge.notifyAppForegroundChanged(false)
        if (!SymphonyMeshForegroundService.isPersistedShareEnabled(applicationContext)) {
            appWebView?.onPause()
            appWebView?.pauseTimers()
        }
        super.onStop()
    }

    override fun onDestroy() {
        appWebView = null
        pendingModelPick.getAndSet(null)?.complete("")
        pendingFolderPick.getAndSet(null)?.complete("")
        SymphonyNativeBridge.detachActivity(this)
        super.onDestroy()
    }

    override fun onWebViewCreate(webView: WebView) {
        super.onWebViewCreate(webView)
        webView.setBackgroundColor(Color.parseColor("#09090B"))
        appWebView = webView
        webView.addJavascriptInterface(AndroidBackBridge(), "__SYMPHONY_ANDROID_BACK__")
        webView.addJavascriptInterface(AndroidSystemUiBridge(), "__SYMPHONY_ANDROID_UI__")
        webView.settings.setSupportZoom(false)
        webView.settings.builtInZoomControls = false
        webView.settings.displayZoomControls = false

        ViewCompat.setOnApplyWindowInsetsListener(webView) { view, windowInsets ->
            pushWindowInsetsToWebView(webView, windowInsets)
            ViewCompat.onApplyWindowInsets(view, windowInsets)
        }
        ViewCompat.requestApplyInsets(webView)
    }

    /**
     * Launches Android's Storage Access Framework document picker for a `.litertlm` / `.task`
     * model file, copies the selected file into `<filesDir>/models/`, and returns its local path.
     * Returns `""` if cancelled or `"ERR:<reason>"` on failure. Must be called off the UI thread.
     */
    fun pickAndStageLocalModelFile(): String {
        val future = CompletableFuture<String>()
        pendingModelPick.getAndSet(future)?.complete("")

        runOnUiThread {
            try {
                openModelDocumentLauncher.launch(arrayOf("*/*"))
            } catch (err: Throwable) {
                Log.w(TAG, "Failed to launch SAF document picker: ${err.message}")
                if (pendingModelPick.compareAndSet(future, null)) {
                    future.complete("ERR:Unable to open Android file picker: ${err.message ?: err.javaClass.simpleName}")
                }
            }
        }

        return try {
            future.get()
        } catch (err: Throwable) {
            pendingModelPick.compareAndSet(future, null)
            "ERR:Model file selection interrupted: ${err.message ?: err.javaClass.simpleName}"
        }
    }

    private fun handlePickedModelUri(uri: Uri?) {
        val future = pendingModelPick.getAndSet(null) ?: return
        if (uri == null) {
            future.complete("")
            return
        }

        val appCtx = applicationContext
        Thread({
            var partFile: File? = null
            try {
                val rawName = resolveDocumentDisplayName(uri)
                    ?.substringAfterLast('/')
                    ?.substringAfterLast('\\')
                    ?.trim()
                    .orEmpty()
                val lowerName = rawName.lowercase()
                if (!lowerName.endsWith(".litertlm") && !lowerName.endsWith(".task")) {
                    future.complete(
                        "ERR:Unsupported model format for Android LiteRT-LM: expected a .litertlm or .task file (GGUF files cannot be loaded on Android)."
                    )
                    return@Thread
                }

                val safeName = rawName.replace(Regex("[^A-Za-z0-9._-]"), "_")
                val modelsDir = File(appCtx.filesDir, "models")
                if (!modelsDir.exists() && !modelsDir.mkdirs()) {
                    future.complete("ERR:Failed to create app models directory")
                    return@Thread
                }

                val targetFile = File(modelsDir, safeName)
                val tempPart = File(modelsDir, "$safeName.part")
                partFile = tempPart
                if (tempPart.exists()) {
                    tempPart.delete()
                }

                val input = appCtx.contentResolver.openInputStream(uri)
                if (input == null) {
                    future.complete("ERR:Unable to read selected file from Android storage")
                    return@Thread
                }

                input.use { src ->
                    FileOutputStream(tempPart).use { dst ->
                        val buffer = ByteArray(1024 * 1024)
                        while (true) {
                            val n = src.read(buffer)
                            if (n <= 0) break
                            dst.write(buffer, 0, n)
                        }
                        dst.flush()
                    }
                }

                if (targetFile.exists()) {
                    targetFile.delete()
                }
                if (!tempPart.renameTo(targetFile)) {
                    tempPart.delete()
                    future.complete("ERR:Failed to finalize copied model file in app storage")
                    return@Thread
                }
                partFile = null

                Log.i(TAG, "Staged Android model via SAF: ${targetFile.absolutePath}")
                future.complete(targetFile.absolutePath)
            } catch (err: Throwable) {
                try {
                    partFile?.delete()
                } catch (_: Throwable) {
                }
                Log.w(TAG, "Failed to copy picked model file: ${err.message}", err)
                future.complete("ERR:Failed to import selected model file: ${err.message ?: err.javaClass.simpleName}")
            }
        }, "symphony-saf-model-import").apply {
            isDaemon = true
            start()
        }
    }

    /**
     * Launches Android's Storage Access Framework folder picker (`ACTION_OPEN_DOCUMENT_TREE`),
     * persists read/write URI permission (falling back to read-only if write is unsupported),
     * and returns the selected `content://` tree URI.
     * Returns `""` if cancelled or `"ERR:<reason>"` on failure. Must be called off the UI thread.
     */
    fun pickScopedFolder(): String {
        val future = CompletableFuture<String>()
        pendingFolderPick.getAndSet(future)?.complete("")

        runOnUiThread {
            try {
                openDocumentTreeLauncher.launch(null)
            } catch (err: Throwable) {
                Log.w(TAG, "Failed to launch SAF folder picker: ${err.message}")
                if (pendingFolderPick.compareAndSet(future, null)) {
                    future.complete("ERR:Unable to open Android folder picker: ${err.message ?: err.javaClass.simpleName}")
                }
            }
        }

        return try {
            future.get()
        } catch (err: Throwable) {
            pendingFolderPick.compareAndSet(future, null)
            "ERR:Folder selection interrupted: ${err.message ?: err.javaClass.simpleName}"
        }
    }

    private fun handlePickedFolderUri(uri: Uri?) {
        val future = pendingFolderPick.getAndSet(null) ?: return
        if (uri == null) {
            future.complete("")
            return
        }
        try {
            try {
                contentResolver.takePersistableUriPermission(
                    uri,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
                )
                Log.i(TAG, "Persisted read/write SAF folder access: $uri")
            } catch (writeErr: SecurityException) {
                Log.w(
                    TAG,
                    "Write SAF permission unavailable for $uri, falling back to read-only: ${writeErr.message}"
                )
                contentResolver.takePersistableUriPermission(
                    uri,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION,
                )
                Log.i(TAG, "Persisted read-only SAF folder access: $uri")
            }
            future.complete(uri.toString())
        } catch (err: Throwable) {
            Log.w(TAG, "Failed to persist SAF folder permission: ${err.message}", err)
            future.complete("ERR:Unable to persist access to selected folder: ${err.message ?: err.javaClass.simpleName}")
        }
    }

    private fun resolveDocumentDisplayName(uri: Uri): String? {
        try {
            contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (idx >= 0) {
                        val name = cursor.getString(idx)
                        if (!name.isNullOrBlank()) return name
                    }
                }
            }
        } catch (err: Throwable) {
            Log.w(TAG, "OpenableColumns query failed: ${err.message}")
        }
        return uri.lastPathSegment
    }

    fun requestNotificationPermissionExplicit(): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            val granted = ContextCompat.checkSelfPermission(
                this,
                Manifest.permission.POST_NOTIFICATIONS
            ) == PackageManager.PERMISSION_GRANTED
            if (!granted) {
                runOnUiThread {
                    ActivityCompat.requestPermissions(
                        this,
                        arrayOf(Manifest.permission.POST_NOTIFICATIONS),
                        REQ_POST_NOTIFICATIONS
                    )
                }
                return true
            }
        }
        return false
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
