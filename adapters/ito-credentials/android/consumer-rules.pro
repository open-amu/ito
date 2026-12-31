# Called by the Rust adapter through JNI.
-keep class io.github.openamu.ito.SourceKeyStore {
    public <init>(android.content.Context);
    public byte[] load(java.lang.String);
    public boolean insert(java.lang.String, byte[]);
}
