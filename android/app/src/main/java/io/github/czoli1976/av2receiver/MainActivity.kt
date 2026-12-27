package io.github.czoli1976.av2receiver

import android.app.Activity
import android.content.Intent
import android.graphics.Color
import android.graphics.Typeface
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.InputType
import android.view.Gravity
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.WindowManager
import android.widget.Button
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONObject
import java.util.Locale

/** One screen: a form to join, then the video with its statistics. */
class MainActivity : Activity(), SurfaceHolder.Callback {
    private data class Room(val url: String, val token: String)

    private val handler = Handler(Looper.getMainLooper())
    private val refresh = object : Runnable {
        override fun run() {
            showStatus()
            handler.postDelayed(this, 500)
        }
    }

    private lateinit var stage: FrameLayout
    private lateinit var video: SurfaceView
    private lateinit var form: LinearLayout
    private lateinit var url: EditText
    private lateinit var token: EditText
    private lateinit var status: TextView
    private lateinit var stats: TextView
    private lateinit var leave: Button

    /** The call to be in while the app is on the screen. */
    private var room: Room? = null
    private var size = 0 to 0

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        buildScreen()
        // After a restart the intent is the old one, and its call is over
        if (state == null) open(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        // onStart follows if the app was in the background
        open(intent)
    }

    private fun open(intent: Intent?) {
        val link = intent?.data ?: return
        if (link.scheme != "av2demo" || !link.isHierarchical) return
        url.setText(link.getQueryParameter("url").orEmpty())
        token.setText(link.getQueryParameter("token").orEmpty())
        join()
    }

    private fun join() {
        val wanted = Room(url.text.toString().trim(), token.text.toString().trim())
        if (wanted.url.isEmpty() || wanted.token.isEmpty()) return
        room = wanted
        if (started) connect(wanted)
        showStatus()
    }

    private fun connect(r: Room) =
        Native.join(r.url, r.token, "${Build.MODEL}, Android ${Build.VERSION.RELEASE}")

    private var started = false

    override fun onStart() {
        super.onStart()
        started = true
        room?.let { connect(it) }
        handler.post(refresh)
    }

    /** In the background there is nothing to show, and each call costs the sender an encoder. */
    override fun onStop() {
        started = false
        handler.removeCallbacks(refresh)
        Native.leave()
        super.onStop()
    }

    private fun showStatus() {
        val s = Native.status()?.let { JSONObject(it) }
        val inCall = room != null && s?.getBoolean("active") != false
        form.visibility = if (inCall) View.GONE else View.VISIBLE
        leave.visibility = if (inCall) View.VISIBLE else View.GONE
        if (inCall) {
            window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        } else {
            window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        }
        status.text = s?.getString("text") ?: getString(R.string.intro)

        val n = s?.getJSONObject("stats")
        val now = (n?.getInt("width") ?: 0) to (n?.getInt("height") ?: 0)
        val playing = inCall && now.first > 0 && now.second > 0
        // Otherwise the last picture stays
        video.visibility = if (playing) View.VISIBLE else View.INVISIBLE
        if (n == null || !playing) {
            stats.text = ""
            return
        }
        if (now != size) {
            size = now
            fit()
        }
        stats.text = String.format(
            Locale.US,
            "%s  %s  %d×%d\n%.1f fps  %.2f Mbps\ndecode %.1f ms  buffer %.0f ms\nlost %d  freezes %d",
            n.getString("codec"), n.getString("decoder"), now.first, now.second,
            n.getDouble("fps"), n.getDouble("mbps"),
            n.getDouble("decodeMs"), n.getDouble("jitterBufferMs"),
            n.getLong("lost"), n.getInt("freezes"),
        )
    }

    /** The largest size with the shape of the video. */
    private fun fit() {
        val (w, h) = size
        if (w == 0 || h == 0 || stage.width == 0 || stage.height == 0) return
        val scale = minOf(stage.width.toFloat() / w, stage.height.toFloat() / h)
        video.layoutParams = FrameLayout.LayoutParams(
            (w * scale).toInt(), (h * scale).toInt(), Gravity.CENTER,
        )
    }

    override fun surfaceCreated(holder: SurfaceHolder) = Native.setSurface(holder.surface)

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, w: Int, h: Int) = Unit

    override fun surfaceDestroyed(holder: SurfaceHolder) = Native.setSurface(null)

    private fun buildScreen() {
        val dp = resources.displayMetrics.density
        fun px(v: Int) = (v * dp).toInt()

        video = SurfaceView(this).also { it.holder.addCallback(this) }
        stage = FrameLayout(this).apply {
            setBackgroundColor(Color.BLACK)
            addView(video, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT, Gravity.CENTER))
            addOnLayoutChangeListener { _, l, t, r, b, ol, ot, or, ob ->
                if (r - l != or - ol || b - t != ob - ot) post { fit() }
            }
        }

        url = EditText(this).apply {
            setHint(R.string.url_hint)
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
        }
        token = EditText(this).apply {
            setHint(R.string.token_hint)
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
        }
        val joinButton = Button(this).apply {
            setText(R.string.join)
            setOnClickListener { join() }
        }
        form = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(url)
            addView(token)
            addView(joinButton)
        }
        status = TextView(this).apply { setTextColor(Color.WHITE) }
        stats = TextView(this).apply {
            setTextColor(Color.WHITE)
            typeface = Typeface.MONOSPACE
            textSize = 12f
        }
        leave = Button(this).apply {
            setText(R.string.leave)
            setOnClickListener {
                room = null
                Native.leave()
                showStatus()
            }
        }
        val panel = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(px(16), px(12), px(16), px(12))
            setBackgroundColor(Color.argb(140, 0, 0, 0))
            addView(status)
            addView(stats)
            addView(form)
            addView(leave, LinearLayout.LayoutParams(WRAP_CONTENT, WRAP_CONTENT))
        }
        val root = FrameLayout(this).apply {
            fitsSystemWindows = true
            addView(stage, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
            addView(panel, FrameLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT, Gravity.TOP))
        }
        setContentView(root)
    }
}
