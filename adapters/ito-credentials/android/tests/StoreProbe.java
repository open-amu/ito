// Runs only in a disposable application sandbox. It requests no permissions.
package io.github.openamu.ito;

import android.app.Activity;
import android.app.Instrumentation;
import android.os.Bundle;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.util.Arrays;
import java.util.concurrent.CyclicBarrier;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;

public final class StoreProbe extends Instrumentation {
    private static final String PROFILE = "com.github.open-amu.ito.sources.v1/profile/17/";
    private static final String REPLAY = PROFILE + "replay";
    private static final String FIRST = PROFILE + "encryption/1";
    private static final String SECOND = PROFILE + "encryption/2";
    private static final String CONTESTED = PROFILE + "encryption/3";

    private static void require(boolean test) {
        if (!test) throw new AssertionError("store contract not met");
    }

    private static byte[] fixture(int value) {
        byte[] bytes = new byte[32];
        Arrays.fill(bytes, (byte) value);
        return bytes;
    }

    private static void provision(SourceKeyStore store) {
        require(store.load(REPLAY) == null);
        require(store.load(FIRST) == null);
        require(!store.insert(FIRST, new byte[31]));
        require(!store.insert(FIRST, new byte[33]));
        byte[] initial = fixture(1);
        require(store.insert(REPLAY, initial));
        require(Arrays.equals(initial, fixture(0)));
        require(store.insert(FIRST, fixture(2)));
        require(!store.insert(FIRST, fixture(3)));
        require(Arrays.equals(store.load(FIRST), fixture(2)));
        require(store.load(SECOND) == null);
        require(!store.insert("../foreign", fixture(3)));
    }

    private FutureTask<Boolean> contender(CyclicBarrier start, int value) {
        return new FutureTask<>(() -> {
            SourceKeyStore store = new SourceKeyStore(getTargetContext());
            byte[] key = fixture(value);
            start.await(5, TimeUnit.SECONDS);
            boolean inserted = store.insert(CONTESTED, key);
            require(Arrays.equals(key, fixture(0)));
            return inserted;
        });
    }

    private void concurrentInsert(SourceKeyStore store)
            throws InterruptedException, ExecutionException, TimeoutException {
        CyclicBarrier start = new CyclicBarrier(2);
        FutureTask<Boolean> left = contender(start, 5);
        FutureTask<Boolean> right = contender(start, 6);
        new Thread(left).start();
        new Thread(right).start();
        boolean won = left.get(10, TimeUnit.SECONDS);
        require(won != right.get(10, TimeUnit.SECONDS));
        require(Arrays.equals(store.load(CONTESTED), fixture(won ? 5 : 6)));
    }

    private void verify(SourceKeyStore store)
            throws IOException, InterruptedException, ExecutionException, TimeoutException {
        require(Arrays.equals(store.load(REPLAY), fixture(1)));
        require(Arrays.equals(store.load(FIRST), fixture(2)));
        require(store.load(REPLAY.replace("/17/", "/18/")) == null);
        require(store.insert(SECOND, fixture(3)));
        require(!store.insert(REPLAY, fixture(4)));
        require(Arrays.equals(store.load(FIRST), fixture(2)));
        require(Arrays.equals(store.load(SECOND), fixture(3)));
        concurrentInsert(store);
        File dir = new File(getTargetContext().getNoBackupFilesDir(), "ito-source-keys-v1");
        File empty = new File(dir, PROFILE.replace('/', '_') + "encryption_4.slot");
        require(empty.createNewFile());
        require(!store.insert(PROFILE + "encryption/4", fixture(7)));
        require(empty.length() == 0);
        File first = new File(dir, FIRST.replace('/', '_') + ".slot");
        File second = new File(dir, SECOND.replace('/', '_') + ".slot");
        // Swapping two sealed values in this test app must never reassign a slot.
        require(first.renameTo(second));
        require(store.load(SECOND) == null);
        require(store.load(FIRST) == null);
        require(!store.insert(SECOND, fixture(4)));
        require(Arrays.equals(store.load(REPLAY), fixture(1)));
    }

    private String role;

    @Override
    public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        role = arguments.getString("role");
        start();
    }

    @Override
    public void onStart() {
        SourceKeyStore store = new SourceKeyStore(getTargetContext());
        boolean provision = "provision".equals(role);
        try {
            if (provision) provision(store);
            else if ("verify".equals(role)) verify(store);
            else throw new AssertionError("unknown role");
            String marker = provision ? "ready" : "verified";
            try (FileOutputStream result = getTargetContext().openFileOutput(marker, 0)) {
                result.write(1);
                result.getFD().sync();
            }
            finish(Activity.RESULT_OK, new Bundle());
        } catch (InterruptedException interrupted) {
            Thread.currentThread().interrupt();
            finish(Activity.RESULT_CANCELED, new Bundle());
        } catch (IOException | ExecutionException | TimeoutException | AssertionError failure) {
            finish(Activity.RESULT_CANCELED, new Bundle());
        }
    }
}
