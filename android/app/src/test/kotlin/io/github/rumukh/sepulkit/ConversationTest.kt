package io.github.rumukh.sepulkit

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.dragAndDrop
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performMouseInput
import io.github.rumukh.sepulkit.ui.ConversationScreen
import io.github.rumukh.sepulkit.ui.Theme
import io.github.rumukh.sepulkit.ui.Words
import org.junit.Assert.assertTrue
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

    @Test
    fun `a message doesn't cover the prompt`() {
        val told = scene("reply")
        val session = (told.first() as Show.Talk).session
        val phone = phone(told)
        compose.setContent {
            Theme {
                Box {
                    ConversationScreen(phone, session, null, {}, {}, {}, {})
                    Words(phone, Modifier.align(Alignment.BottomCenter))
                }
            }
        }
        phone.say(Word("This picture can't be read."))
        compose.mainClock.advanceTimeBy(1_000)
        val message = compose.onNodeWithText("This picture can't be read.").getBoundsInRoot()
        val prompt = compose.onNodeWithText("What should it do?").getBoundsInRoot()
        assertTrue("$message $prompt", message.bottom < prompt.top)
    }
}
