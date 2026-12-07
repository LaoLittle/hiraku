package org.hiraku.app;

/**
 * JNI bridge to hiraku_engine::vfs::platform::android HdpPicker entrypoints.
 *
 * The native runtime duplicates each passed file descriptor synchronously before
 * returning, so callers must close their ParcelFileDescriptors afterwards.
 */
public final class HdpPicker {
    static {
        System.loadLibrary("hiraku_app");
    }

    private HdpPicker() {}

    /** Returns the volume count of the main HDP volume, or -1 if invalid. */
    public static native int volumeCount(int fd);

    /**
     * Installs one or more HDP volume descriptors (volume 0 first).
     * Returns null on success, or an error description string on failure.
     */
    public static native String install(int[] descriptors);

    /** Notifies the native engine that package selection was cancelled. */
    public static native void cancel();
}
