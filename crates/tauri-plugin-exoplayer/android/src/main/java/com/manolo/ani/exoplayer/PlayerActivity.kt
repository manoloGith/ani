package com.manolo.ani.exoplayer

import android.annotation.SuppressLint
import android.app.Activity
import android.content.Intent
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.TypedValue
import android.view.Gravity
import android.view.KeyEvent
import android.view.View
import android.view.WindowManager
import android.widget.Button
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DefaultHttpDataSource
import androidx.media3.exoplayer.DefaultLoadControl
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.ui.PlayerView
import org.json.JSONObject
import java.net.Socket

/**
 * Reproductor a pantalla completa con ExoPlayer (Media3).
 * Mando: OK = pausa/controles, izquierda/derecha = ±10 s, atrás = salir.
 * Devuelve la posición al cerrarse para guardar el progreso.
 */
@UnstableApi
class PlayerActivity : Activity() {
    companion object {
        const val EXTRA_ARGS = "args"
        const val RES_ACTION = "action"
        const val RES_POSITION = "position"
        const val RES_DURATION = "duration"
        const val RES_MESSAGE = "message"
        private const val SEEK_MS = 10_000L
    }

    private var player: ExoPlayer? = null
    private lateinit var view: PlayerView
    private lateinit var skipBtn: Button
    private lateinit var nextBtn: Button
    private lateinit var info: TextView
    private lateinit var topBtns: LinearLayout
    private lateinit var serversBtn: Button
    private lateinit var logBtn: Button
    private val handler = Handler(Looper.getMainLooper())
    private var finished = false
    private var progressPort = 0
    private var progressToken = ""
    private var lastReport = 0L

    /**
     * Avisa a la app (servidor local en 127.0.0.1) de por dónde va el episodio,
     * para que el progreso y Trakt se guarden aunque Android cierre la app.
     * Socket directo: Android bloquea HttpURLConnection sin TLS en release.
     */
    private fun report(pos: Double, dur: Double, done: Boolean) {
        if (progressPort <= 0 || dur <= 0) return
        val port = progressPort
        val path = "/progress?t=$progressToken&pos=$pos&dur=$dur&done=${if (done) 1 else 0}"
        Thread {
            try {
                Socket("127.0.0.1", port).use { s ->
                    s.soTimeout = 5000
                    s.getOutputStream().write("GET $path HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n".toByteArray())
                    s.getOutputStream().flush()
                    s.getInputStream().read(ByteArray(64))
                }
            } catch (_: Exception) {}
        }.start()
    }

    private var introStart = -1.0
    private var introEnd = -1.0
    private var recapStart = -1.0
    private var recapEnd = -1.0
    private var hasNext = false
    private var skipShownFor: String? = null

    private fun dp(v: Int): Int = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, v.toFloat(), resources.displayMetrics).toInt()

    private fun pill(text: String): Button = Button(this).apply {
        this.text = text
        isAllCaps = false
        setTextColor(Color.BLACK)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 18f)
        typeface = Typeface.DEFAULT_BOLD
        setPadding(dp(22), dp(10), dp(22), dp(10))
        background = GradientDrawable().apply {
            cornerRadius = dp(10).toFloat()
            setColor(Color.WHITE)
        }
        isFocusable = true
        isFocusableInTouchMode = true
        setOnFocusChangeListener { v, has ->
            (v.background as GradientDrawable).setStroke(if (has) dp(4) else 0, Color.parseColor("#E50914"))
        }
        visibility = View.GONE
    }

    @SuppressLint("SetTextI18n")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        val args = JSONObject(intent.getStringExtra(EXTRA_ARGS) ?: "{}")
        introStart = args.optDouble("intro_start", -1.0)
        introEnd = args.optDouble("intro_end", -1.0)
        recapStart = args.optDouble("recap_start", -1.0)
        recapEnd = args.optDouble("recap_end", -1.0)
        hasNext = args.optBoolean("has_next", false)
        progressPort = args.optInt("progress_port", 0)
        progressToken = args.optString("progress_token", "")

        val root = FrameLayout(this).apply { setBackgroundColor(Color.BLACK) }
        view = PlayerView(this).apply {
            useController = true
            setShowNextButton(false)
            setShowPreviousButton(false)
            controllerShowTimeoutMs = 4000
            setShowBuffering(PlayerView.SHOW_BUFFERING_WHEN_PLAYING)
        }
        root.addView(view, FrameLayout.LayoutParams(-1, -1))

        info = TextView(this).apply {
            text = args.optString("title") + "\n" + args.optString("subtitle")
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 18f)
            setShadowLayer(6f, 0f, 0f, Color.BLACK)
            setPadding(dp(32), dp(24), dp(32), 0)
        }
        root.addView(info, FrameLayout.LayoutParams(-2, -2, Gravity.TOP or Gravity.START))

        // Arriba a la derecha, con los controles: elegir otro servidor y ver el registro.
        topBtns = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL; visibility = View.GONE }
        serversBtn = pill("Servidores").apply { visibility = View.VISIBLE }
        logBtn = pill("Registro").apply { visibility = View.VISIBLE }
        topBtns.addView(serversBtn)
        topBtns.addView(logBtn, LinearLayout.LayoutParams(-2, -2).apply { leftMargin = dp(12) })
        root.addView(topBtns, FrameLayout.LayoutParams(-2, -2, Gravity.TOP or Gravity.END).apply {
            rightMargin = dp(32); topMargin = dp(24)
        })
        serversBtn.setOnClickListener { finishWith("servers", null) }
        logBtn.setOnClickListener { finishWith("log", null) }

        val btns = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        skipBtn = pill("Saltar intro")
        nextBtn = pill("Siguiente episodio ▶")
        btns.addView(skipBtn)
        btns.addView(nextBtn, LinearLayout.LayoutParams(-2, -2).apply { leftMargin = dp(12) })
        root.addView(btns, FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM or Gravity.END).apply {
            rightMargin = dp(40); bottomMargin = dp(110)
        })
        setContentView(root)

        view.setControllerVisibilityListener(PlayerView.ControllerVisibilityListener { vis ->
            info.visibility = vis
            topBtns.visibility = vis
        })

        skipBtn.setOnClickListener { skip() }
        nextBtn.setOnClickListener { finishWith("next", null) }

        // Cabeceras (Referer, User-Agent…) para todas las peticiones, también los segmentos HLS.
        val headers = HashMap<String, String>()
        args.optJSONObject("headers")?.let { h -> h.keys().forEach { k -> headers[k] = h.optString(k) } }
        val ua = headers.remove("User-Agent") ?: headers.remove("user-agent")
            ?: "Mozilla/5.0 (Linux; Android 12) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36"
        val http = DefaultHttpDataSource.Factory()
            .setUserAgent(ua)
            .setDefaultRequestProperties(headers)
            .setAllowCrossProtocolRedirects(true)
            .setConnectTimeoutMs(20_000)
            .setReadTimeoutMs(30_000)

        // Colchón amplio: hasta 3 minutos por delante.
        val load = DefaultLoadControl.Builder()
            .setBufferDurationsMs(30_000, 180_000, 2_500, 5_000)
            .setPrioritizeTimeOverSizeThresholds(true)
            .build()

        val p = ExoPlayer.Builder(this)
            .setMediaSourceFactory(DefaultMediaSourceFactory(http))
            .setLoadControl(load)
            .setSeekBackIncrementMs(SEEK_MS)
            .setSeekForwardIncrementMs(SEEK_MS)
            .build()
        player = p
        view.player = p

        val item = MediaItem.Builder().setUri(args.optString("url"))
        if (args.optString("kind") == "hls") item.setMimeType(MimeTypes.APPLICATION_M3U8)
        p.setMediaItem(item.build())
        val start = (args.optDouble("start", 0.0) * 1000).toLong()
        if (start > 5000) p.seekTo(start)
        p.addListener(object : Player.Listener {
            override fun onPlaybackStateChanged(state: Int) {
                if (state == Player.STATE_ENDED) finishWith("ended", null)
            }

            override fun onPlayerError(error: PlaybackException) {
                finishWith("error", error.errorCodeName + ": " + (error.cause?.message ?: error.message ?: ""))
            }
        })
        p.playWhenReady = true
        p.prepare()
        handler.post(ticker)
    }

    /** Botones de saltar intro/resumen y siguiente episodio en los créditos. */
    private val ticker = object : Runnable {
        override fun run() {
            val p = player ?: return
            val t = p.currentPosition / 1000.0
            val dur = if (p.duration == C.TIME_UNSET) 0.0 else p.duration / 1000.0
            val seg = when {
                inSeg(t, recapStart, recapEnd, dur) -> "recap"
                inSeg(t, introStart, introEnd, dur) -> "intro"
                else -> null
            }
            if (seg != null) {
                skipBtn.text = if (seg == "intro") "Saltar intro" else "Saltar resumen"
                if (skipShownFor != seg) {
                    skipShownFor = seg
                    skipBtn.visibility = View.VISIBLE
                    if (!view.isControllerFullyVisible) skipBtn.requestFocus()
                }
            } else if (skipBtn.visibility == View.VISIBLE) {
                skipBtn.visibility = View.GONE
                skipShownFor = null
            }
            if (hasNext && dur > 120 && dur - t < 30 && nextBtn.visibility != View.VISIBLE) {
                nextBtn.visibility = View.VISIBLE
                nextBtn.requestFocus()
            }
            val now = System.currentTimeMillis()
            if (p.isPlaying && now - lastReport > 15_000) {
                lastReport = now
                report(t, dur, false)
            }
            handler.postDelayed(this, 500)
        }
    }

    private fun inSeg(t: Double, s: Double, e: Double, dur: Double): Boolean {
        if (s < 0) return false
        val end = if (e > 0) e else dur
        return t >= s && t < end - 1
    }

    private fun skip() {
        val p = player ?: return
        val dur = if (p.duration == C.TIME_UNSET) 0.0 else p.duration / 1000.0
        val end = when (skipShownFor) {
            "recap" -> if (recapEnd > 0) recapEnd else dur
            else -> if (introEnd > 0) introEnd else dur
        }
        p.seekTo((end * 1000).toLong())
        skipBtn.visibility = View.GONE
        skipShownFor = null
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        val p = player
        if (p != null && event.action == KeyEvent.ACTION_DOWN && !view.isControllerFullyVisible &&
            skipBtn.visibility != View.VISIBLE && nextBtn.visibility != View.VISIBLE) {
            when (event.keyCode) {
                KeyEvent.KEYCODE_DPAD_LEFT -> { p.seekBack(); view.showController(); return true }
                KeyEvent.KEYCODE_DPAD_RIGHT -> { p.seekForward(); view.showController(); return true }
                KeyEvent.KEYCODE_DPAD_CENTER, KeyEvent.KEYCODE_ENTER -> {
                    if (p.isPlaying) p.pause() else p.play()
                    view.showController()
                    return true
                }
            }
        }
        if (event.action == KeyEvent.ACTION_DOWN) {
            when (event.keyCode) {
                KeyEvent.KEYCODE_MEDIA_NEXT -> { finishWith("next", null); return true }
                KeyEvent.KEYCODE_MENU -> { finishWith("servers", null); return true }
                KeyEvent.KEYCODE_MEDIA_PREVIOUS -> { finishWith("prev", null); return true }
                KeyEvent.KEYCODE_BACK, KeyEvent.KEYCODE_ESCAPE -> {
                    if (view.isControllerFullyVisible) { view.hideController(); return true }
                    finishWith("back", null)
                    return true
                }
            }
        }
        // Con «Saltar intro» o «Siguiente» en pantalla, el foco lo gestionan los botones.
        if ((skipBtn.visibility == View.VISIBLE || nextBtn.visibility == View.VISIBLE) && !view.isControllerFullyVisible) {
            if (event.keyCode == KeyEvent.KEYCODE_DPAD_UP || event.keyCode == KeyEvent.KEYCODE_DPAD_DOWN) {
                if (event.action == KeyEvent.ACTION_DOWN) view.showController()
                return true
            }
            return super.dispatchKeyEvent(event)
        }
        // Botones de arriba: abajo vuelve a los controles; izquierda/derecha entre ellos.
        val onTop = currentFocus === serversBtn || currentFocus === logBtn
        if (onTop && view.isControllerFullyVisible) {
            if (event.action == KeyEvent.ACTION_DOWN) view.showController()
            if (event.keyCode == KeyEvent.KEYCODE_DPAD_DOWN) {
                if (event.action == KeyEvent.ACTION_DOWN) { view.requestFocus(); view.showController() }
                return true
            }
            if (event.keyCode == KeyEvent.KEYCODE_DPAD_RIGHT && currentFocus === serversBtn) {
                if (event.action == KeyEvent.ACTION_DOWN) logBtn.requestFocus()
                return true
            }
            if (event.keyCode == KeyEvent.KEYCODE_DPAD_LEFT && currentFocus === logBtn) {
                if (event.action == KeyEvent.ACTION_DOWN) serversBtn.requestFocus()
                return true
            }
            return super.dispatchKeyEvent(event)
        }
        // Arriba desde los controles (si ya no se puede subir más): a los botones de arriba.
        if (view.isControllerFullyVisible && event.keyCode == KeyEvent.KEYCODE_DPAD_UP && event.action == KeyEvent.ACTION_DOWN) {
            val before = currentFocus
            val handled = view.dispatchKeyEvent(event)
            if (!handled || currentFocus === before) {
                serversBtn.requestFocus()
                view.showController()
            }
            return true
        }
        return view.dispatchKeyEvent(event) || super.dispatchKeyEvent(event)
    }

    private fun finishWith(action: String, message: String?) {
        if (finished) return
        finished = true
        val p = player
        if (p != null && p.duration != C.TIME_UNSET) report(p.currentPosition / 1000.0, p.duration / 1000.0, action == "ended")
        val data = Intent()
        data.putExtra(RES_ACTION, action)
        data.putExtra(RES_POSITION, (p?.currentPosition ?: 0L) / 1000.0)
        data.putExtra(RES_DURATION, if (p == null || p.duration == C.TIME_UNSET) 0.0 else p.duration / 1000.0)
        if (message != null) data.putExtra(RES_MESSAGE, message)
        setResult(RESULT_OK, data)
        finish()
    }

    override fun onStop() {
        super.onStop()
        // Al pulsar Home se guarda y se cierra para liberar el decodificador.
        if (!finished && !isChangingConfigurations) finishWith("back", null)
    }

    override fun onDestroy() {
        handler.removeCallbacksAndMessages(null)
        player?.release()
        player = null
        super.onDestroy()
    }
}
