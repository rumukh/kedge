package placeholder.phone

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.CompositionLocalProvider
import placeholder.phone.ui.LocalGate
import placeholder.phone.ui.Main
import placeholder.phone.ui.Theme

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val app = application as App
        val lock = Lock(this, app.wishes)
        setContent {
            CompositionLocalProvider(LocalGate provides lock) {
                Theme { Main(app.core.phone, app.wishes, lock::hasLock) }
            }
        }
    }
}
