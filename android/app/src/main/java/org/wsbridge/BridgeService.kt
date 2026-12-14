package org.wsbridge

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.content.pm.ServiceInfo
import android.graphics.drawable.Icon
import android.net.ConnectivityManager
import android.net.Network
import android.os.Build
import android.os.IBinder
import java.io.File

/**
 * Runs the Rust `wsbridge` binary (shipped as libwsbridge.so) in a foreground service,
 * restarts it if it exits, and restarts it when the default network changes so that
 * Delta Chat reconnects on the new network.
 */
class BridgeService : Service() {

    companion object {
        const val ACTION_START = "org.wsbridge.START"
        const val ACTION_STOP = "org.wsbridge.STOP"
        private const val CHANNEL = "bridge"
        private const val NOTIFICATION_ID = 1

        @Volatile var running = false
        @Volatile var status = "Stopped"

        fun port(p: SharedPreferences): String =
            clean(p.getString("port", "") ?: "").ifEmpty { "1080" }

        private fun clean(s: String) = s.replace("\n", "").replace("\r", "").trim()

        /** `key=value` lines for the Rust binary. */
        fun configText(p: SharedPreferences): String {
            val sb = StringBuilder()
            sb.append("url=").append(clean(p.getString("url", "") ?: "")).append('\n')
            for (k in listOf("token", "relay", "sni")) {
                val v = clean(p.getString(k, "") ?: "")
                if (v.isNotEmpty()) sb.append(k).append('=').append(v).append('\n')
            }
            sb.append("port=").append(port(p)).append('\n')
            return sb.toString()
        }
    }

    private var worker: Thread? = null
    @Volatile private var stopping = false
    @Volatile private var process: Process? = null
    private var networkCallback: ConnectivityManager.NetworkCallback? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            shutdown()
            stopSelf()
            return START_NOT_STICKY
        }
        val notification = notification("Starting…")
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        } else {
            startForeground(NOTIFICATION_ID, notification)
        }
        if (worker == null) {
            stopping = false
            running = true
            worker = Thread({ supervise() }, "wsbridge-supervisor").also { it.start() }
            watchNetwork()
        }
        return START_STICKY
    }

    override fun onDestroy() {
        shutdown()
        super.onDestroy()
    }

    private fun supervise() {
        val exe = File(applicationInfo.nativeLibraryDir, "libwsbridge.so")
        val conf = File(filesDir, "wsbridge.conf")
        val prefs = getSharedPreferences("cfg", Context.MODE_PRIVATE)
        while (!stopping) {
            try {
                conf.writeText(configText(prefs))
                conf.setReadable(false, false)
                conf.setReadable(true, true)
                val p = ProcessBuilder(exe.path, "--config", conf.path, "-v")
                    .redirectErrorStream(true)
                    .start()
                process = p
                status = "Running on 127.0.0.1:${port(prefs)}"
                update(status)
                p.inputStream.bufferedReader().forEachLine { line ->
                    if (line.contains("error")) status = "Running — last error: ${line.substringAfter("error:").trim()}"
                }
                val code = p.waitFor()
                if (!stopping) status = "Exited ($code), restarting…"
            } catch (e: Exception) {
                status = "Error: ${e.message}"
            }
            if (!stopping) {
                update(status)
                try { Thread.sleep(1500) } catch (_: InterruptedException) { }
            }
        }
        running = false
        status = "Stopped"
    }

    /** A different default network (Wi-Fi <-> mobile): restart so that apps reconnect. */
    private fun watchNetwork() {
        val cm = getSystemService(ConnectivityManager::class.java) ?: return
        val cb = object : ConnectivityManager.NetworkCallback() {
            private var current: Network? = null
            override fun onAvailable(network: Network) {
                val previous = current
                current = network
                if (previous != null && previous != network) process?.destroy()
            }
            override fun onLost(network: Network) {
                if (current == network) current = null
            }
        }
        networkCallback = cb
        try { cm.registerDefaultNetworkCallback(cb) } catch (_: Exception) { }
    }

    private fun shutdown() {
        stopping = true
        networkCallback?.let {
            try { getSystemService(ConnectivityManager::class.java)?.unregisterNetworkCallback(it) } catch (_: Exception) { }
        }
        networkCallback = null
        process?.destroy()
        worker = null
        running = false
        status = "Stopped"
    }

    private fun update(text: String) {
        getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, notification(text))
    }

    private fun notification(text: String): Notification {
        val nm = getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(NotificationChannel(CHANNEL, "Bridge", NotificationManager.IMPORTANCE_LOW))
        val open = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE
        )
        val stop = PendingIntent.getService(
            this, 1, Intent(this, BridgeService::class.java).setAction(ACTION_STOP), PendingIntent.FLAG_IMMUTABLE
        )
        return Notification.Builder(this, CHANNEL)
            .setContentTitle("WsBridge")
            .setContentText(text)
            .setSmallIcon(android.R.drawable.stat_notify_sync)
            .setContentIntent(open)
            .setOngoing(true)
            .addAction(
                Notification.Action.Builder(
                    Icon.createWithResource(this, android.R.drawable.ic_menu_close_clear_cancel), "Stop", stop
                ).build()
            )
            .build()
    }
}
