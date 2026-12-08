package dev.knoir.symphony

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import android.util.Log
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Hardware-backed `AndroidKeyStore` AES-256-GCM secret wrapper (`PLAN.md` §4.2).
 *
 * Encrypts Symphony's Ed25519 Mesh Root CA and node mTLS private keys under a non-exportable
 * `AndroidKeyStore` master key before storing ciphertexts in app-private `SharedPreferences`.
 */
class SymphonyKeystoreStore(context: Context) {
    companion object {
        private const val TAG = "SymphonyKeystore"
        private const val ANDROID_KEYSTORE = "AndroidKeyStore"
        private const val KEY_ALIAS = "dev.symphony.mesh.master_aes256_gcm"
        private const val PREFS_NAME = "symphony_keystore_vault"
        private const val GCM_TAG_BITS = 128
    }

    private val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    @Synchronized
    private fun getOrCreateMasterKey(): SecretKey {
        val ks = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
        val existing = ks.getEntry(KEY_ALIAS, null) as? KeyStore.SecretKeyEntry
        if (existing != null) {
            return existing.secretKey
        }

        val keyGen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
        val spec = KeyGenParameterSpec.Builder(
            KEY_ALIAS,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
        keyGen.init(spec)
        return keyGen.generateKey()
    }

    @Suppress("unused") // Invoked from Rust JNI (`AndroidKeystoreSecretStore`)
    fun putSecretBase64(key: String, plaintextBase64: String): Boolean {
        return try {
            val plainBytes = Base64.decode(plaintextBase64, Base64.DEFAULT)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, getOrCreateMasterKey())
            val iv = cipher.iv
            val ciphertext = cipher.doFinal(plainBytes)

            val ivB64 = Base64.encodeToString(iv, Base64.NO_WRAP)
            val ctB64 = Base64.encodeToString(ciphertext, Base64.NO_WRAP)
            prefs.edit().putString(key, "$ivB64:$ctB64").commit()
        } catch (err: Throwable) {
            Log.e(TAG, "putSecretBase64 failed for $key: ${err.message}")
            false
        }
    }

    @Suppress("unused") // Invoked from Rust JNI (`AndroidKeystoreSecretStore`)
    fun getSecretBase64(key: String): String? {
        val packed = prefs.getString(key, null) ?: return null
        val sep = packed.indexOf(':')
        if (sep <= 0) return null
        return try {
            val iv = Base64.decode(packed.substring(0, sep), Base64.DEFAULT)
            val ciphertext = Base64.decode(packed.substring(sep + 1), Base64.DEFAULT)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(
                Cipher.DECRYPT_MODE,
                getOrCreateMasterKey(),
                GCMParameterSpec(GCM_TAG_BITS, iv)
            )
            val plainBytes = cipher.doFinal(ciphertext)
            Base64.encodeToString(plainBytes, Base64.NO_WRAP)
        } catch (err: Throwable) {
            Log.e(TAG, "getSecretBase64 failed for $key: ${err.message}")
            null
        }
    }

    @Suppress("unused") // Invoked from Rust JNI (`AndroidKeystoreSecretStore`)
    fun deleteSecret(key: String): Boolean {
        return prefs.edit().remove(key).commit()
    }
}
