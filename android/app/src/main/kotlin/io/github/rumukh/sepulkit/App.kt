package io.github.rumukh.sepulkit

import android.app.Application
import android.os.Handler
import android.os.Looper
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.ProcessLifecycleOwner

class App : Application() {
    lateinit var core: Core
        private set

    lateinit var background: Background
        private set

    val wishes by lazy { Wishes(this) }

    val updates by lazy { Updates(this) }

    override fun onCreate() {
        super.onCreate()
        core = Core(this)
        background = Background(this, core, wishes)
        val main = Handler(Looper.getMainLooper())
        core.start({ main.post { wishes.noteLostKey(true) } }, background::take)
        background.apply()
        val look =
            object : DefaultLifecycleObserver {
                override fun onStart(owner: LifecycleOwner) {
                    core.order(Order.Look(true))
                    background.open()
                    background.notices.removeUpdate()
                }

                override fun onStop(owner: LifecycleOwner) {
                    core.phone.save()
                    core.order(Order.Look(false))
                    background.close()
                }
            }
        ProcessLifecycleOwner.get().lifecycle.addObserver(look)
        Networks { core.order(Order.NetworkChanged) }.watch(this)
        InHand(background::wake).watch(this)
    }

    /** The less it needs in the background, the longer Android lets it live. */
    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        if (level >= TRIM_MEMORY_UI_HIDDEN) core.phone.pictures.forget()
    }
}
