package io.github.rumukh.sepulkit

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import java.io.File
import java.io.FileNotFoundException
import java.security.KeyStore
import javax.crypto.AEADBadTagException
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Keeps the key that proves to other devices which phone this is.
 *
 * It's in a file, encrypted with another key that never leaves the Android Keystore. So a copy of
 * the file is worth nothing anywhere else, and backups don't have it either.
 */
class Vault(folder: File) {
    private val file = AtomicFile(folder.resolve("device-key"))

    /** Whether there was one that nobody can read any more. */
    var hasLostKey = false
        private set

    /**
     * Returns the key. The first time, [new] makes it, and also if the old one is lost for good. Then
     * other devices don't know this phone any more. Everything else that goes wrong is an exception,
     * because it may work the next time. Takes a moment.
     */
    fun open(new: () -> ByteArray): ByteArray = read() ?: new().also(::write)

    private fun read(): ByteArray? {
        val bytes =
            try {
                file.readFully()
            } catch (_: FileNotFoundException) {
                return null
            }
        val key = if (bytes.size > START_BYTES) decrypt(bytes) else null
        hasLostKey = key == null
        return key
    }

    private fun decrypt(bytes: ByteArray): ByteArray? {
        val wrapper = wrapper() ?: return null
        return try {
            val cipher = Cipher.getInstance(METHOD)
            val start = GCMParameterSpec(TAG_BITS, bytes, 0, START_BYTES)
            cipher.init(Cipher.DECRYPT_MODE, wrapper, start)
            cipher.doFinal(bytes, START_BYTES, bytes.size - START_BYTES)
        } catch (_: AEADBadTagException) {
            null
        } catch (_: KeyPermanentlyInvalidatedException) {
            null
        }
    }

    private fun write(key: ByteArray) {
        val cipher = Cipher.getInstance(METHOD)
        cipher.init(Cipher.ENCRYPT_MODE, wrapper() ?: newWrapper())
        check(cipher.iv.size == START_BYTES)
        val stream = file.startWrite()
        try {
            stream.write(cipher.iv)
            stream.write(cipher.doFinal(key))
            file.finishWrite(stream)
        } catch (error: Throwable) {
            file.failWrite(stream)
            throw error
        }
    }

    private fun wrapper(): SecretKey? {
        val store = KeyStore.getInstance(STORE).apply { load(null) }
        return store.getKey(NAME, null) as SecretKey?
    }

    /**
     * It works without a fingerprint and while the phone is locked, because the app also has to
     * connect then.
     */
    private fun newWrapper(): SecretKey {
        val purposes = KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
        val wanted =
            KeyGenParameterSpec.Builder(NAME, purposes)
                .setKeySize(256)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .build()
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE)
        generator.init(wanted)
        return generator.generateKey()
    }

    private companion object {
        const val STORE = "AndroidKeyStore"
        const val NAME = "device"
        const val METHOD = "AES/GCM/NoPadding"
        const val START_BYTES = 12
        const val TAG_BITS = 128
    }
}
