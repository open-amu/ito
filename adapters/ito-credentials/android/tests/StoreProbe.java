// Runs only in a disposable application sandbox. It requests no permissions.
package io.github.openamu.ito;

import android.app.Activity;
import android.os.Bundle;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.util.Arrays;

public final class StoreProbe extends Activity {
    private static final String PROFILE = "com.github.open-amu.ito.sources.v1/profile/17/";
    private static final String REPLAY = PROFILE + "replay";
    private static final String FIRST = PROFILE + "encryption/1";
    private static final String SECOND = PROFILE + "encryption/2";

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

    private void verify(SourceKeyStore store) throws IOException {
        require(Arrays.equals(store.load(REPLAY), fixture(1)));
        require(Arrays.equals(store.load(FIRST), fixture(2)));
        require(store.load(REPLAY.replace("/17/", "/18/")) == null);
        require(store.insert(SECOND, fixture(3)));
        require(!store.insert(REPLAY, fixture(4)));
        require(Arrays.equals(store.load(FIRST), fixture(2)));
        require(Arrays.equals(store.load(SECOND), fixture(3)));
        File dir = new File(getNoBackupFilesDir(), "ito-source-keys-v1");
        File first = new File(dir, FIRST.replace('/', '_') + ".slot");
        File second = new File(dir, SECOND.replace('/', '_') + ".slot");
        // Swapping two sealed values in this test app must never reassign a slot.
        require(first.renameTo(second));
        require(store.load(SECOND) == null);
        require(store.load(FIRST) == null);
        require(!store.insert(SECOND, fixture(4)));
        require(Arrays.equals(store.load(REPLAY), fixture(1)));
    }

    @Override
    public void onCreate(Bundle state) {
        super.onCreate(state);
        SourceKeyStore store = new SourceKeyStore(getApplicationContext());
        boolean provision = "provision".equals(getIntent().getStringExtra("role"));
        new Thread(() -> {
            try {
                if (provision) provision(store);
                else verify(store);
                try (FileOutputStream result = openFileOutput(provision ? "ready" : "verified", MODE_PRIVATE)) {
                    result.write(1);
                    result.getFD().sync();
                }
            } catch (IOException failure) {
                throw new AssertionError("fixture failed");
            }
        }).start();
    }
}
