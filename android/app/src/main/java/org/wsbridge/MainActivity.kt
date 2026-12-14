package org.wsbridge

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.provider.Settings
import android.text.InputType
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView

class MainActivity : Activity() {

    private lateinit var prefs: SharedPreferences
    private val inputs = LinkedHashMap<String, EditText>()
    private lateinit var statusView: TextView
    private lateinit var toggle: Button
    private val handler = Handler(Looper.getMainLooper())
    private val ticker = object : Runnable {
        override fun run() {
            render()
            handler.postDelayed(this, 1500)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        prefs = getSharedPreferences("cfg", MODE_PRIVATE)
        val pad = (16 * resources.displayMetrics.density).toInt()

        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(pad, pad * 2, pad, pad)
        }
        column.addView(TextView(this).apply { text = "WsBridge"; textSize = 24f })
        field(column, "Bridge URL", "url", "wss://your-domain.pages.dev/ws",
            InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI)
        field(column, "Token (optional)", "token", "",
            InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD)
        field(column, "Relay id (optional)", "relay", "", InputType.TYPE_CLASS_TEXT)
        field(column, "SNI / relay hostname (optional)", "sni", "empty = automatic",
            InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI)
        field(column, "Local port (127.0.0.1 only)", "port", "1080", InputType.TYPE_CLASS_NUMBER)

        toggle = Button(this).apply { setOnClickListener { onToggle() } }
        column.addView(toggle)
        statusView = TextView(this).apply { setPadding(0, pad, 0, pad) }
        column.addView(statusView)
        column.addView(Button(this).apply {
            text = "Allow running in background"
            setOnClickListener { requestBatteryExemption() }
        })
        setContentView(ScrollView(this).apply { addView(column) })
    }

    override fun onResume() {
        super.onResume()
        handler.post(ticker)
    }

    override fun onPause() {
        handler.removeCallbacks(ticker)
        save()
        super.onPause()
    }

    private fun field(parent: LinearLayout, label: String, key: String, hint: String, type: Int) {
        parent.addView(TextView(this).apply { text = label })
        val edit = EditText(this).apply {
            setSingleLine()
            inputType = type
            this.hint = hint
            setText(prefs.getString(key, if (key == "port") "1080" else ""))
        }
        inputs[key] = edit
        parent.addView(edit)
    }

    private fun save() {
        val editor = prefs.edit()
        for ((key, edit) in inputs) editor.putString(key, edit.text.toString().trim())
        editor.apply()
    }

    private fun onToggle() {
        if (BridgeService.running) {
            startService(Intent(this, BridgeService::class.java).setAction(BridgeService.ACTION_STOP))
            return
        }
        save()
        if (prefs.getString("url", "").isNullOrBlank()) {
            statusView.text = "Enter the bridge URL first."
            return
        }
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
        }
        startForegroundService(Intent(this, BridgeService::class.java).setAction(BridgeService.ACTION_START))
    }

    private fun requestBatteryExemption() {
        val pm = getSystemService(PowerManager::class.java)
        if (!pm.isIgnoringBatteryOptimizations(packageName)) {
            startActivity(
                Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$packageName"))
            )
        }
    }

    private fun render() {
        toggle.text = if (BridgeService.running) "Stop" else "Start"
        val port = BridgeService.port(prefs)
        statusView.text = BridgeService.status +
            "\n\nDelta Chat → Settings → Advanced → Proxy:\nsocks5://127.0.0.1:$port"
    }
}
