package io.vanta.browser

import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.security.KeyStore
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Locale
import java.util.UUID
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test
import uniffi.vanta_core.SdkException

class AndroidCredentialsDeviceTest {
    @Test
    fun androidKeyStoreEncryptsAndDeletesCredentials() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val id = "device-test-${UUID.randomUUID()}"
        val hash = MessageDigest.getInstance("SHA-256").digest(id.encodeToByteArray())
            .joinToString("") { "%02x".format(Locale.ROOT, it) }
        val file = File(context.noBackupFilesDir, "sdk-credentials/$hash.bin")
        val alias = "vanta.sdk.credential.v1.$hash"
        val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        val credentials = AndroidCredentials(context)
        val plaintext = ByteArray(64).apply(SecureRandom()::nextBytes)

        try {
            credentials.setSecret(id, plaintext)
            val first = file.readBytes()
            val key = requireNotNull(keyStore.getKey(alias, null))
            assertEquals("AES", key.algorithm)
            assertNull("AndroidKeyStore key must not be exportable", key.encoded)
            assertEquals(1 + 12 + plaintext.size + 16, first.size)
            assertFalse(first.asList().windowed(plaintext.size).contains(plaintext.asList()))
            assertArrayEquals(plaintext, AndroidCredentials(context).getSecret(id))

            credentials.setSecret(id, plaintext)
            val second = file.readBytes()
            assertFalse(
                "Replacing credentials must use a fresh GCM nonce",
                first.copyOfRange(1, 13).contentEquals(second.copyOfRange(1, 13)),
            )
            assertArrayEquals(plaintext, AndroidCredentials(context).getSecret(id))

            second[second.lastIndex] = (second.last().toInt() xor 1).toByte()
            file.writeBytes(second)
            assertThrows(SdkException.CryptoException::class.java) { credentials.getSecret(id) }
        } finally {
            plaintext.fill(0)
            credentials.deleteSecret(id)
        }

        keyStore.load(null)
        assertFalse(file.exists())
        assertFalse(keyStore.containsAlias(alias))
        assertNull(credentials.getSecret(id))
    }
}
