package io.github.rumukh.sepulkit

import android.app.Application
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.dragAndDrop
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performMouseInput
import io.github.rumukh.sepulkit.ui.ConversationScreen
import io.github.rumukh.sepulkit.ui.Theme
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36], application = Application::class, qualifiers = "w411dp-h891dp-420dpi")
class ConversationTest {
    @get:Rule val compose = createComposeRule()

    /** Somebody selects a few paragraphs, and then turns the phone or comes back from another screen. */
    @Test
    fun `the app is still there after something was selected`() {
        val told = scene("reply")
        val session = (told.first() as Show.Talk).session
        val phone = phone(told)
        val screen = StateRestorationTester(compose)
        screen.setContent { Theme { ConversationScreen(phone, session, null, {}, {}, {}, {}) } }
        // With a finger, there would be a magnifier, and that doesn't work without a phone.
        compose.onRoot().performMouseInput {
            dragAndDrop(Offset(width * 0.3f, height * 0.12f), Offset(width * 0.5f, height * 0.5f))
        }
        screen.emulateSavedInstanceStateRestore()
        compose.onNodeWithText("What helps").assertExists()
    }
}
