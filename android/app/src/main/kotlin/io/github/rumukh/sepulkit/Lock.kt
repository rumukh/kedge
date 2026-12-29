package io.github.rumukh.sepulkit

import android.app.KeyguardManager
import android.hardware.biometrics.BiometricManager.Authenticators
import android.hardware.biometrics.BiometricPrompt
import android.os.Build
import android.os.CancellationSignal
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.security.keystore.UserNotAuthenticatedException
import androidx.activity.ComponentActivity
import androidx.lifecycle.lifecycleScope
import java.security.GeneralSecurityException
import java.security.KeyStore
import java.security.ProviderException
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/** Everything that makes a computer do something goes through here, one thing after the other. */
fun interface Gate {
    /**
     * In a [place] where somebody does many things in a row, such as a game, they're only asked once,
     * until they leave it.
     */
    fun pass(place: Any?, act: () -> Unit)

    fun pass(act: () -> Unit) = pass(null, act)
}

/**
 * Asks for a fingerprint or for the code of the phone, unless somebody has given one a short time ago.
 * That includes unlocking the phone. So somebody who finds it unlocked can read, but not run commands
 * on the computers.
 */
class Lock(
    private val activity: ComponentActivity,
    private val wishes: Wishes,
    private val say: (String) -> Unit,
) : Gate {
    /** Something of another app was above this one when somebody touched it the last time. */
    var isCovered = false

    /** Where somebody is who doesn't have to say again who they are. */
    private var inside: Any? = null

    private val line = Mutex()

    private var isAsking = false

    override fun pass(place: Any?, act: () -> Unit) {
        // Whoever sees something else than what's here can't mean this.
        if (isCovered) {
            return say("Another app covers a part of this one, so that didn't count. Close it first.")
        }
        val asks = wishes.asks
        if (asks == Asks.Never || !hasLock()) return act()
        if (place != null && place === inside) return act()
        val enter = {
            if (place != null) inside = place
            act()
        }
        activity.lifecycleScope.launch {
            // A tap that comes later can't be the first one.
            val isKnown =
                line.withLock {
                    asks == Asks.AfterAWhile && withContext(Dispatchers.Default) { isFresh() }
                }
            if (isKnown) enter() else ask(enter)
        }
    }

    /** Nobody looks at the app any more. */
    fun leave() {
        inside = null
    }

    /** Without a lock screen, there's nothing that the phone could ask for. */
    fun hasLock(): Boolean = activity.getSystemService(KeyguardManager::class.java).isDeviceSecure

    /**
     * Whether the phone knows who's there. A key in the Keystore says it: it only works for some
     * minutes after somebody has unlocked the phone or has shown their finger.
     */
    private fun isFresh(): Boolean =
        try {
            val store = KeyStore.getInstance(STORE).apply { load(null) }
            val key = store.getKey(NAME, null) as SecretKey? ?: newKey()
            Cipher.getInstance("AES/GCM/NoPadding").init(Cipher.ENCRYPT_MODE, key)
            true
        } catch (_: UserNotAuthenticatedException) {
            false
        } catch (_: KeyPermanentlyInvalidatedException) {
            // The lock screen is another one now.
            KeyStore.getInstance(STORE).apply { load(null) }.deleteEntry(NAME)
            false
        } catch (_: GeneralSecurityException) {
            false
        } catch (_: ProviderException) {
            false
        }

    private fun newKey(): SecretKey {
        val wanted =
            KeyGenParameterSpec.Builder(NAME, KeyProperties.PURPOSE_ENCRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setUserAuthenticationRequired(true)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val ways = KeyProperties.AUTH_BIOMETRIC_STRONG or KeyProperties.AUTH_DEVICE_CREDENTIAL
            wanted.setUserAuthenticationParameters(SECONDS, ways)
        } else {
            @Suppress("DEPRECATION") wanted.setUserAuthenticationValidityDurationSeconds(SECONDS)
        }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE)
        generator.init(wanted.build())
        return generator.generateKey()
    }

    private fun ask(act: () -> Unit) {
        if (isAsking) return
        isAsking = true
        val prompt =
            BiometricPrompt.Builder(activity)
                .setTitle("Is it you?")
                .setDescription("The phone makes sure of that before a computer does something.")
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val ways = Authenticators.BIOMETRIC_STRONG or Authenticators.DEVICE_CREDENTIAL
            prompt.setAllowedAuthenticators(ways)
        } else {
            @Suppress("DEPRECATION") prompt.setDeviceCredentialAllowed(true)
        }
        val answer =
            object : BiometricPrompt.AuthenticationCallback() {
                override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                    isAsking = false
                    act()
                }

                override fun onAuthenticationError(code: Int, message: CharSequence) {
                    isAsking = false
                }
            }
        prompt.build().authenticate(CancellationSignal(), activity.mainExecutor, answer)
    }

    private companion object {
        const val STORE = "AndroidKeyStore"
        const val NAME = "somebody-is-here"
        const val SECONDS = 300
    }
}
