package io.github.isyourbrainfoss.waydroid.gnss;

/**
 * Folds the latest gps and network provider requests into one DEMAND.
 * Fused requests are ignored here; Android mirrors them onto gps/network.
 */
public final class DemandTracker {
    /**
     * Network requests slower than this are background housekeeping (e.g. the
     * system twilight service asks network every 24 h) and must not start GNSS.
     */
    public static final long NETWORK_MAX_INTERVAL_MS = 5L * 60L * 1000L;

    public static final class Request {
        public final boolean active;
        public final long intervalMs;

        private Request(boolean active, long intervalMs) {
            this.active = active;
            this.intervalMs = intervalMs;
        }

        public static Request inactive() {
            return new Request(false, 0);
        }

        /** Active request. {@code Long.MAX_VALUE} is ProviderRequest's disabled interval. */
        public static Request active(long intervalMs) {
            if (intervalMs < 0 || intervalMs == Long.MAX_VALUE) {
                intervalMs = 0;
            }
            return new Request(true, intervalMs);
        }
    }

    private Request gps = Request.inactive();
    private Request network = Request.inactive();

    public void set(String provider, Request request) {
        if (request == null) {
            request = Request.inactive();
        }
        if ("gps".equals(provider)) {
            gps = request;
        } else if ("network".equals(provider)) {
            network = request;
        }
    }

    public Protocol.Demand compute() {
        boolean g = gps.active;
        boolean n = network.active && network.intervalMs <= NETWORK_MAX_INTERVAL_MS;
        if (!g && !n) {
            return new Protocol.Demand(false, 0, false);
        }
        long interval;
        if (g && n) {
            interval = Math.min(gps.intervalMs, network.intervalMs);
        } else if (g) {
            interval = gps.intervalMs;
        } else {
            interval = network.intervalMs;
        }
        return new Protocol.Demand(true, interval, g);
    }
}
