package io.vanta.browser

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.system.Os
import android.system.OsConstants
import java.nio.ByteBuffer
import java.nio.channels.FileChannel
import java.nio.file.FileAlreadyExistsException
import java.nio.file.Files
import java.nio.file.LinkOption
import java.nio.file.NoSuchFileException
import java.nio.file.Path
import java.nio.file.StandardCopyOption
import java.nio.file.StandardOpenOption
import java.nio.file.attribute.BasicFileAttributes
import java.security.KeyStore
import java.security.MessageDigest
import java.util.Locale
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import uniffi.vanta_core.SdkException
import uniffi.vanta_core.SecureStorageProvider

class AndroidCredentials(context: Context) :
    SecureStorageProvider by androidCredentialStore(context.applicationContext)

private fun androidCredentialStore(context: Context) = EncryptedCredentials(
    directory = { context.noBackupFilesDir.toPath().resolve("sdk-credentials") },
    keys = AndroidCredentialKeys(),
    syncDirectory = { directory ->
        val fd = Os.open(
            directory.toString(),
            OsConstants.O_RDONLY or OsConstants.O_NOFOLLOW or OsConstants.O_CLOEXEC,
            0,
        )
        try {
            Os.fsync(fd)
        } finally {
            Os.close(fd)
        }
    },
)

internal interface CredentialKeys {
    fun load(alias: String): SecretKey?
    fun create(alias: String): SecretKey
    fun delete(alias: String)
}

private class AndroidCredentialKeys : CredentialKeys {
    private val store by lazy {
        KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
    }

    override fun load(alias: String): SecretKey? = store.getKey(alias, null) as SecretKey?

    override fun create(alias: String): SecretKey {
        val options = KeyGenParameterSpec.Builder(
            alias,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
        )
            .setKeySize(256)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setRandomizedEncryptionRequired(true)
            .build()
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run {
            init(options)
            generateKey()
        }
    }

    override fun delete(alias: String) {
        if (store.containsAlias(alias)) store.deleteEntry(alias)
    }
}

internal class EncryptedCredentials(
    private val directory: () -> Path,
    private val keys: CredentialKeys,
    private val syncDirectory: (Path) -> Unit,
) : SecureStorageProvider {
    override fun getSecret(key: String): ByteArray? = guarded {
        val id = entryId(key)
        val encrypted = try {
            Files.readAllBytes(file(directory(), id))
        } catch (_: NoSuchFileException) {
            return@guarded null
        }
        check(encrypted.size >= 1 + NONCE_SIZE + TAG_SIZE && encrypted[0] == VERSION)
        val wrappingKey = checkNotNull(keys.load(alias(id)))
        val cipher = Cipher.getInstance(TRANSFORMATION).apply {
            val nonce = encrypted.copyOfRange(1, 1 + NONCE_SIZE)
            init(Cipher.DECRYPT_MODE, wrappingKey, GCMParameterSpec(TAG_SIZE * 8, nonce))
            authenticate(key)
        }
        cipher.doFinal(encrypted, 1 + NONCE_SIZE, encrypted.size - 1 - NONCE_SIZE)
    }

    override fun setSecret(key: String, `val`: ByteArray) = guarded {
        val id = entryId(key)
        val root = directory()
        val destination = file(root, id)
        val wrappingKey = keys.load(alias(id)) ?: run {
            // An unreadable credential must never be replaced using a new key.
            check(isMissing(destination))
            keys.create(alias(id))
        }
        val cipher = Cipher.getInstance(TRANSFORMATION).apply {
            init(Cipher.ENCRYPT_MODE, wrappingKey)
            authenticate(key)
        }
        val nonce = cipher.iv
        check(nonce.size == NONCE_SIZE)
        val record = byteArrayOf(VERSION) + nonce + cipher.doFinal(`val`)

        try {
            Files.createDirectory(root)
            syncDirectory(root.parent)
        } catch (_: FileAlreadyExistsException) {
            check(Files.isDirectory(root, LinkOption.NOFOLLOW_LINKS))
        }
        val temporary = Files.createTempFile(root, ".credential-", ".tmp")
        try {
            FileChannel.open(temporary, StandardOpenOption.WRITE).use { channel ->
                val bytes = ByteBuffer.wrap(record)
                while (bytes.hasRemaining()) channel.write(bytes)
                channel.force(true)
            }
            Files.move(temporary, destination, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING)
            syncDirectory(root)
        } finally {
            Files.deleteIfExists(temporary)
        }
    }

    override fun deleteSecret(key: String) = guarded {
        val id = entryId(key)
        val root = directory()
        if (Files.deleteIfExists(file(root, id))) syncDirectory(root)
        keys.delete(alias(id))
    }

    private fun Cipher.authenticate(key: String) {
        updateAAD(byteArrayOf(VERSION))
        updateAAD(key.encodeToByteArray())
    }

    private fun isMissing(path: Path): Boolean = try {
        Files.readAttributes(path, BasicFileAttributes::class.java, LinkOption.NOFOLLOW_LINKS)
        false
    } catch (_: NoSuchFileException) {
        true
    }

    private fun entryId(key: String): String = MessageDigest.getInstance("SHA-256")
        .digest(key.encodeToByteArray())
        .joinToString("") { "%02x".format(Locale.ROOT, it) }

    private fun alias(id: String) = "vanta.sdk.credential.v1.$id"

    private fun file(root: Path, id: String) = root.resolve("$id.bin")

    private fun <T> guarded(call: () -> T): T = synchronized(LOCK) {
        try {
            call()
        } catch (_: Exception) {
            // Platform and filesystem exceptions may contain internal paths or aliases.
            throw SdkException.CryptoException()
        }
    }

    private companion object {
        // Auth callbacks can arrive on different SDK workers or overlapping hosts.
        val LOCK = Any()
        const val VERSION: Byte = 1
        const val NONCE_SIZE = 12
        const val TAG_SIZE = 16
        const val TRANSFORMATION = "AES/GCM/NoPadding"
    }
}
