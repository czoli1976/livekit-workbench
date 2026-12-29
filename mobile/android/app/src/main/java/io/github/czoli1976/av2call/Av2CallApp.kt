package io.github.czoli1976.av2call

import android.app.Application

class Av2CallApp : Application() {
    override fun onCreate() {
        super.onCreate()
        Native.initializeContext(applicationContext)
    }
}
