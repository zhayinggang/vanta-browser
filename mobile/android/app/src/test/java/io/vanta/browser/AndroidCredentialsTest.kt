package io.vanta.browser

import java.nio.file.Files
import java.nio.file.Path
import java.nio.file.StandardCopyOption
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.vanta_core.SdkException

class AndroidCredentialsTest {
    @get:Rule val folder = TemporaryFolder()

    @Test
    fun ciphertextReopensAndReplacementUsesFreshNonce() {
        val root = vaultPath()
        val keys = MemoryKeys()
        val syncs = mutableListOf<Path>()
        val vault = EncryptedCredentials({ root }, keys) { syncs.add(it) }
        val account = "https://example.invalid/user-a/session"
        val secret = "test-passphrase-that-is-never-persisted".encodeToByteArray()
        vault.setSecret(account, secret)
        val entry = filesIn(root).single()
        val original = Files.readAllBytes(entry)
        assertFalse(original.toString(Charsets.ISO_8859_1).contains(secret.decodeToString()))
        assertFalse(entry.fileName.toString().contains("user-a"))
        assertEquals(listOf(root.parent, root), syncs)
        assertArrayEquals(secret, store(root, keys).getSecret(account))

        vault.setSecret(account, secret)
        val replacement = Files.readAllBytes(entry)
        assertFalse(original.copyOfRange(1, 13).contentEquals(replacement.copyOfRange(1, 13)))
        assertEquals(listOf(entry), filesIn(root))
        assertArrayEquals(secret, store(root, keys).getSecret(account))
    }

    @Test
    fun absentKeysAndRepeatedDeletionDoNotCreateData() {
        val root = vaultPath()
        val keys = MemoryKeys()
        val vault = store(root, keys)
        assertNull(vault.getSecret("missing"))
        vault.deleteSecret("missing")
        assertFalse(Files.exists(root))
        assertTrue(keys.entries.isEmpty())

        vault.setSecret("saved", byteArrayOf())
        assertArrayEquals(byteArrayOf(), vault.getSecret("saved"))
        vault.deleteSecret("saved")
        vault.deleteSecret("saved")
        assertNull(vault.getSecret("saved"))
        assertTrue(filesIn(root).isEmpty())
        assertTrue(keys.entries.isEmpty())
    }

    @Test
    fun ciphertextAlterationFailsAuthentication() {
        val root = vaultPath()
        val vault = store(root, MemoryKeys())
        vault.setSecret("account", "credential".encodeToByteArray())
        val path = filesIn(root).single()
        val changed = Files.readAllBytes(path)
        changed[changed.lastIndex] = (changed.last().toInt() xor 1).toByte()
        Files.write(path, changed)
        assertThrows(SdkException.CryptoException::class.java) { vault.getSecret("account") }
    }

    @Test
    fun copiedCiphertextCannotOpenInAnotherScopeEvenWithTheSameEncryptionKey() {
        val root = vaultPath()
        val vault = store(root, MemoryKeys(generateKey()))
        val account = "https://origin-a.invalid/account"
        val other = "https://origin-b.invalid/account"
        vault.setSecret(account, "origin-a-secret".encodeToByteArray())
        val source = filesIn(root).single()
        vault.setSecret(other, "origin-b-secret".encodeToByteArray())
        val destination = filesIn(root).single { it != source }
        Files.copy(source, destination, StandardCopyOption.REPLACE_EXISTING)
        assertThrows(SdkException.CryptoException::class.java) { vault.getSecret(other) }
        assertArrayEquals("origin-a-secret".encodeToByteArray(), vault.getSecret(account))
    }

    @Test
    fun missingKeystoreKeyDoesNotRegenerateOverCiphertext() {
        val root = vaultPath()
        val keys = MemoryKeys()
        val vault = store(root, keys)
        val original = "original-session".encodeToByteArray()
        vault.setSecret("session", original)
        val path = filesIn(root).single()
        val sealed = Files.readAllBytes(path)
        keys.entries.clear()

        assertThrows(SdkException.CryptoException::class.java) { vault.getSecret("session") }
        assertThrows(SdkException.CryptoException::class.java) { vault.setSecret("session", original) }
        assertTrue(keys.entries.isEmpty())
        assertArrayEquals(sealed, Files.readAllBytes(path))

        vault.deleteSecret("session")
        assertNull(vault.getSecret("session"))
        vault.setSecret("session", original)
        assertArrayEquals(original, vault.getSecret("session"))
    }

    @Test
    fun overlappingHostsOnlyObserveCompleteReplacements() {
        val root = vaultPath()
        val keys = MemoryKeys()
        val hosts = listOf(store(root, keys), store(root, keys))
        val pool = Executors.newFixedThreadPool(4)
        val start = CountDownLatch(1)
        val values = List(8) { index -> ByteArray(300 + index) { index.toByte() } }
        try {
            val writes = values.mapIndexed { index, value ->
                pool.submit {
                    check(start.await(5, TimeUnit.SECONDS))
                    val host = hosts[index % hosts.size]
                    host.setSecret("session", value)
                    val observed = host.getSecret("session")
                    assertTrue(values.any { it.contentEquals(observed) })
                }
            }
            start.countDown()
            writes.forEach { it.get(5, TimeUnit.SECONDS) }
        } finally {
            pool.shutdownNow()
        }
        assertEquals(1, keys.entries.size)
        assertEquals(1, filesIn(root).size)
    }

    private fun vaultPath(): Path = folder.root.toPath().resolve("vault")

    private fun store(root: Path, keys: CredentialKeys) = EncryptedCredentials({ root }, keys) {}

    private fun filesIn(root: Path): List<Path> = Files.list(root).use { it.toList() }

    private class MemoryKeys(private val sharedKey: SecretKey? = null) : CredentialKeys {
        val entries = mutableMapOf<String, SecretKey>()

        override fun load(alias: String): SecretKey? = entries[alias]

        override fun create(alias: String): SecretKey = (sharedKey ?: generateKey()).also { entries[alias] = it }

        override fun delete(alias: String) {
            entries.remove(alias)
        }
    }

    private companion object {
        fun generateKey(): SecretKey = KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()
    }
}
