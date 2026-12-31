package com.manolo.ani.exoplayer

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.core.content.FileProvider
import java.io.File
import androidx.activity.result.ActivityResult
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

@TauriPlugin
class ExoPlayerPlugin(private val activity: Activity) : Plugin(activity) {
    @Command
    fun play(invoke: Invoke) {
        try {
            val args = invoke.getArgs()
            val intent = Intent(activity, PlayerActivity::class.java)
            // Se pasa todo como JSON: PlayerActivity lo interpreta.
            intent.putExtra(PlayerActivity.EXTRA_ARGS, args.toString())
            startActivityForResult(invoke, intent, "onPlayerResult")
        } catch (ex: Exception) {
            invoke.reject(ex.message ?: "no se pudo abrir el reproductor")
        }
    }

    /** Abre el instalador del sistema con el APK descargado (actualización de la app). */
    @Command
    fun installApk(invoke: Invoke) {
        try {
            val path = invoke.getArgs().getString("path")
            if (path.isEmpty()) throw Exception("falta la ruta del APK")
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !activity.packageManager.canRequestPackageInstalls()) {
                val s = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:" + activity.packageName))
                s.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                activity.startActivity(s)
                invoke.reject("Permite «Instalar apps desconocidas» para Ani y vuelve a pulsar Actualizar.")
                return
            }
            val uri = FileProvider.getUriForFile(activity, activity.packageName + ".aniupdate", File(path))
            val i = Intent(Intent.ACTION_VIEW)
            i.setDataAndType(uri, "application/vnd.android.package-archive")
            i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
            activity.startActivity(i)
            invoke.resolve(JSObject())
        } catch (ex: Exception) {
            invoke.reject(ex.message ?: "no se pudo abrir el instalador")
        }
    }

    @ActivityCallback
    fun onPlayerResult(invoke: Invoke, result: ActivityResult) {
        val data = result.data
        val ret = JSObject()
        ret.put("action", data?.getStringExtra(PlayerActivity.RES_ACTION) ?: "back")
        ret.put("position", data?.getDoubleExtra(PlayerActivity.RES_POSITION, 0.0) ?: 0.0)
        ret.put("duration", data?.getDoubleExtra(PlayerActivity.RES_DURATION, 0.0) ?: 0.0)
        data?.getStringExtra(PlayerActivity.RES_MESSAGE)?.let { ret.put("message", it) }
        invoke.resolve(ret)
    }
}
