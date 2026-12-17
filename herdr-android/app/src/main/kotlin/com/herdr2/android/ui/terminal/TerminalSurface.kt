package com.herdr2.android.ui.terminal

import android.annotation.SuppressLint
import android.graphics.Color
import android.util.Base64
import android.view.ViewGroup
import android.webkit.JavascriptInterface
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.viewinterop.AndroidView
import com.herdr2.network.TerminalStreamEvent
import kotlinx.coroutines.flow.SharedFlow

/**
 * Abstract terminal renderer surface so v1's offline MIT xterm.js backend can be swapped
 * cleanly with a native `libghostty-vt` JNI + Compose Canvas renderer in the future.
 */
@Composable
fun TerminalSurface(
    outputStream: SharedFlow<TerminalStreamEvent>,
    fontSizeSp: Int,
    panCols: Int,
    onReady: (cols: Int, rows: Int) -> Unit,
    onResize: (cols: Int, rows: Int) -> Unit,
    onInputBytes: (ByteArray) -> Unit,
    modifier: Modifier = Modifier,
) {
    XtermTerminalSurface(
        outputStream = outputStream,
        fontSizeSp = fontSizeSp,
        panCols = panCols,
        onReady = onReady,
        onResize = onResize,
        onInputBytes = onInputBytes,
        modifier = modifier,
    )
}

@SuppressLint("SetJavaScriptEnabled")
@Composable
private fun XtermTerminalSurface(
    outputStream: SharedFlow<TerminalStreamEvent>,
    fontSizeSp: Int,
    panCols: Int,
    onReady: (cols: Int, rows: Int) -> Unit,
    onResize: (cols: Int, rows: Int) -> Unit,
    onInputBytes: (ByteArray) -> Unit,
    modifier: Modifier = Modifier,
) {
    val latestOnReady by rememberUpdatedState(onReady)
    val latestOnResize by rememberUpdatedState(onResize)
    val latestOnInput by rememberUpdatedState(onInputBytes)

    var webViewRef by remember { mutableStateOf<WebView?>(null) }
    var jsReady by remember { mutableStateOf(false) }

    val bridge = remember {
        object {
            @JavascriptInterface
            fun onReady(cols: Int, rows: Int) {
                jsReady = true
                latestOnReady(cols, rows)
            }

            @JavascriptInterface
            fun onResize(cols: Int, rows: Int) {
                latestOnResize(cols, rows)
            }

            @JavascriptInterface
            fun onInput(base64Bytes: String) {
                val decoded = runCatching { Base64.decode(base64Bytes, Base64.DEFAULT) }.getOrNull() ?: return
                if (decoded.isNotEmpty()) {
                    latestOnInput(decoded)
                }
            }
        }
    }

    LaunchedEffect(jsReady, fontSizeSp) {
        if (jsReady) {
            webViewRef?.evaluateJavascript("window.herdrTerm && window.herdrTerm.setFontSize($fontSizeSp);", null)
        }
    }

    LaunchedEffect(jsReady, panCols) {
        if (jsReady) {
            webViewRef?.evaluateJavascript("window.herdrTerm && window.herdrTerm.setPanCols($panCols);", null)
        }
    }

    LaunchedEffect(outputStream, jsReady) {
        if (!jsReady) return@LaunchedEffect
        outputStream.collect { ev ->
            val wv = webViewRef ?: return@collect
            when (ev) {
                is TerminalStreamEvent.Output -> {
                    val b64 = Base64.encodeToString(ev.bytes, Base64.NO_WRAP)
                    wv.post {
                        wv.evaluateJavascript("window.herdrTerm && window.herdrTerm.writeBase64('$b64');", null)
                    }
                }
                is TerminalStreamEvent.RemoteResize -> {
                    wv.post {
                        wv.evaluateJavascript(
                            "window.herdrTerm && window.herdrTerm.resizeFromRemote(${ev.cols}, ${ev.rows});",
                            null,
                        )
                    }
                }
                is TerminalStreamEvent.Closed -> Unit
            }
        }
    }

    DisposableEffect(Unit) {
        onDispose {
            webViewRef?.let { wv ->
                wv.removeJavascriptInterface("HerdrBridge")
                wv.destroy()
            }
            webViewRef = null
        }
    }

    AndroidView(
        modifier = modifier,
        factory = { context ->
            WebView(context).apply {
                layoutParams = ViewGroup.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                )
                setBackgroundColor(Color.parseColor("#0E1117"))
                isFocusable = true
                isFocusableInTouchMode = true
                settings.apply {
                    javaScriptEnabled = true
                    domStorageEnabled = false
                    allowFileAccess = true
                    cacheMode = WebSettings.LOAD_NO_CACHE
                    setSupportZoom(false)
                    builtInZoomControls = false
                }
                webViewClient = WebViewClient()
                addJavascriptInterface(bridge, "HerdrBridge")
                loadUrl("file:///android_asset/terminal/index.html")
                webViewRef = this
            }
        },
    )
}
