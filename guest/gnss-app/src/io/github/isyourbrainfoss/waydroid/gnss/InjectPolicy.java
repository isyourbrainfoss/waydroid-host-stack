package io.github.isyourbrainfoss.waydroid.gnss;

/** Network test-provider fixes use a 30 m accuracy floor. GPS keeps the real accuracy. */
public final class InjectPolicy {
    public static final float NETWORK_ACCURACY_FLOOR_M = 30f;

    private InjectPolicy() {}

    public static float networkAccuracyMeters(float acc) {
        if (!(acc >= NETWORK_ACCURACY_FLOOR_M)) {
            return NETWORK_ACCURACY_FLOOR_M;
        }
        return acc;
    }
}
