/*
 * The per-application wrapping key stays in AndroidKeyStore. Only freshly
 * sealed slot records can be published in the host's no-backup directory.
 */
package io.github.openamu.ito;

import android.content.Context;
import android.os.UserManager;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;

import java.io.DataInputStream;
import java.io.File;
import java.io.FileDescriptor;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.RandomAccessFile;
import java.nio.channels.FileLock;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.KeyStore;
import java.util.Arrays;
import java.util.concurrent.atomic.AtomicBoolean;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/** API 24+ companion for ito_credentials::AndroidKeyStore. No automatic recovery on key loss. */
public final class SourceKeyStore {
    private static final String PROVIDER = "AndroidKeyStore";
    private static final String WRAPPING = "com.github.open-amu.ito.sources.v1.wrapping";
    private static final int NONCE = 12;
    private static final int KEY = 32;
    private static final int TAG = 16;
    // A second channel closing in this VM can release the first channel's file lock.
    private static final AtomicBoolean INSERTING = new AtomicBoolean();
    private final File root;
    private final UserManager user;

    /** Supply the normal credential-protected application context, never a direct-boot context. */
    public SourceKeyStore(Context context) {
        if (context.isDeviceProtectedStorage()) throw new IllegalArgumentException();
        root = new File(context.getNoBackupFilesDir(), "ito-source-keys-v1");
        user = context.getSystemService(UserManager.class);
    }

    private File slot(String account) throws IOException {
        if (account == null || !account.matches("com[.]github[.]open-amu[.]ito[.]sources[.]v1/"
                + "profile/[1-9][0-9]{0,19}/(replay|encryption/[1-9][0-9]{0,19})")) {
            throw new IOException();
        }
        if (!user.isUserUnlocked() || (!root.isDirectory() && !root.mkdir())) {
            throw new IOException();
        }
        return new File(root, account.replace('/', '_') + ".slot");
    }

    private SecretKey wrapping(boolean create) throws IOException, GeneralSecurityException {
        KeyStore service = KeyStore.getInstance(PROVIDER);
        service.load(null);
        if (service.containsAlias(WRAPPING)) {
            return (SecretKey) service.getKey(WRAPPING, null);
        }
        // If any existing record has lost its protector, refuse to provision.
        String[] existing = root.list((dir, name) -> name.endsWith(".slot"));
        if (!create || existing == null || existing.length != 0) throw new IOException();
        KeyGenerator generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, PROVIDER);
        generator.init(new KeyGenParameterSpec.Builder(WRAPPING,
                KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256).build());
        return generator.generateKey();
    }

    /** Return one borrowed-to-Rust slot or null on any missing or invalid proof. */
    public byte[] load(String account) {
        try (DataInputStream input = new DataInputStream(new FileInputStream(slot(account)))) {
            byte[] nonce = new byte[NONCE];
            byte[] blob = new byte[KEY + TAG];
            input.readFully(nonce);
            input.readFully(blob);
            if (input.read() != -1) return null;
            Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
            cipher.init(Cipher.DECRYPT_MODE, wrapping(false), new GCMParameterSpec(TAG * 8, nonce));
            cipher.updateAAD(account.getBytes(StandardCharsets.UTF_8));
            return cipher.doFinal(blob);
        } catch (IOException | GeneralSecurityException | RuntimeException unavailable) {
            return null;
        }
    }

    /** Clears the input. A failed publication may have reached disk. Recheck before retrying. */
    public boolean insert(String account, byte[] key) {
        if (key == null) return false;
        boolean acquired = INSERTING.compareAndSet(false, true);
        try {
            if (!acquired || key.length != KEY) return false;
            File target = slot(account);
            try (RandomAccessFile lock = new RandomAccessFile(new File(root, "insert.lock"), "rw");
                 FileLock guard = lock.getChannel().tryLock()) {
                if (guard == null || !absent(target)) return false;
                Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
                cipher.init(Cipher.ENCRYPT_MODE, wrapping(true));
                cipher.updateAAD(account.getBytes(StandardCharsets.UTF_8));
                byte[] nonce = cipher.getIV();
                byte[] blob = cipher.doFinal(key);
                if (nonce.length != NONCE || blob.length != KEY + TAG) return false;
                publish(target, nonce, blob);
                return true;
            }
        } catch (IOException | ErrnoException | GeneralSecurityException | RuntimeException unavailable) {
            return false;
        } finally {
            if (acquired) INSERTING.set(false);
            Arrays.fill(key, (byte) 0);
        }
    }

    // Only ENOENT authorizes creation. A dangling link still occupies its slot.
    private static boolean absent(File target) {
        try {
            Os.lstat(target.getAbsolutePath());
            return false;
        } catch (ErrnoException error) {
            return error.errno == OsConstants.ENOENT;
        }
    }

    private static void syncDirectory(File directory) throws ErrnoException, IOException {
        FileDescriptor fd = Os.open(directory.getAbsolutePath(),
                OsConstants.O_RDONLY | OsConstants.O_NOFOLLOW | OsConstants.O_CLOEXEC, 0);
        try {
            if (!OsConstants.S_ISDIR(Os.fstat(fd).st_mode)) throw new IOException();
            Os.fsync(fd);
        } finally {
            Os.close(fd);
        }
    }

    // All writers of this app-private directory hold insert.lock from the
    // absence check through publication. Android can deny hard links here.
    private void publish(File target, byte[] nonce, byte[] blob) throws IOException, ErrnoException {
        File staging = File.createTempFile("sealed", ".pending", root);
        try {
            try (FileOutputStream output = new FileOutputStream(staging)) {
                output.write(nonce);
                output.write(blob);
                output.getFD().sync();
            }
            Os.rename(staging.getAbsolutePath(), target.getAbsolutePath());
            syncDirectory(root);
            // The first lookup may have created the slot directory.
            syncDirectory(root.getParentFile());
        } finally {
            staging.delete();
        }
    }
}
