package placeholder.phone

import android.app.Application
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.ProcessLifecycleOwner

class App : Application() {
    lateinit var core: Core
        private set

    val wishes by lazy { Wishes(this) }

    override fun onCreate() {
        super.onCreate()
        core = Core(this)
        core.start()
        val look =
            object : DefaultLifecycleObserver {
                override fun onStart(owner: LifecycleOwner) = core.order(Order.Look(true))

                override fun onStop(owner: LifecycleOwner) {
                    core.phone.save()
                    core.order(Order.Look(false))
                }
            }
        ProcessLifecycleOwner.get().lifecycle.addObserver(look)
        Networks { core.order(Order.NetworkChanged) }.watch(this)
    }
}
