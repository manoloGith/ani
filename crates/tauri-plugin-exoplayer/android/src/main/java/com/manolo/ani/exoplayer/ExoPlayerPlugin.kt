package com.manolo.ani.exoplayer

import android.app.Activity
import android.content.Intent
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
