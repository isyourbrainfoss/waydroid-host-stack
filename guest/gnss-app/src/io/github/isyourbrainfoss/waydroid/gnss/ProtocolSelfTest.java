package io.github.isyourbrainfoss.waydroid.gnss;

/** JVM selftest. Not packaged into the APK. */
public final class ProtocolSelfTest {
    private static int fails;

    public static void main(String[] args) {
        DemandTracker tracker = new DemandTracker();
        tracker.set("gps", DemandTracker.Request.inactive());
        tracker.set("network", DemandTracker.Request.inactive());
        Protocol.Demand idle = tracker.compute();
        eq("DEMAND active=0 interval_ms=0 gps=0", Protocol.formatDemand(idle), "idle demand");

        tracker.set("network", DemandTracker.Request.active(5_000));
        Protocol.Demand net = tracker.compute();
        eq(false, net.gps, "network-only gps flag");
        eq(true, net.active, "network-only active");
        eq(5_000L, net.intervalMs, "network-only interval");
        eq("DEMAND active=1 interval_ms=5000 gps=0", Protocol.formatDemand(net), "network demand line");

        tracker.set("gps", DemandTracker.Request.active(1_000));
        Protocol.Demand both = tracker.compute();
        eq(true, both.gps, "gps flag");
        eq(1_000L, both.intervalMs, "min interval");
        eq("DEMAND active=1 interval_ms=1000 gps=1", Protocol.formatDemand(both), "both demand");

        DemandTracker bg = new DemandTracker();
        bg.set("network", DemandTracker.Request.active(24L * 3600L * 1000L));
        eq(false, bg.compute().active, "slow network (twilight 24 h) ignored");

        tracker.set("fused", DemandTracker.Request.active(100));
        eq(1_000L, tracker.compute().intervalMs, "fused ignored");

        try {
            Protocol.Demand parsed = Protocol.parseDemand("DEMAND gps=1 interval_ms=2000 active=1");
            eq(true, parsed.active, "parse active");
            eq(true, parsed.gps, "parse gps");
            eq(2_000L, parsed.intervalMs, "parse interval");
            Protocol.parseDemand("DEMAND active=2 interval_ms=1 gps=1");
            fail("bad bit should throw");
        } catch (Protocol.ParseException expected) {
            if (!expected.getMessage().contains("0 or 1")) {
                fail("unexpected demand error " + expected.getMessage());
            }
        }

        String canonical = "FIX 59.93516 10.946037 1.5 176.8 0 90 1717000000123";
        try {
            Protocol.Fix fix = Protocol.parseFix(canonical);
            eq(59.93516, fix.lat, "lat");
            eq(10.946037, fix.lon, "lon");
            eq(1.5, fix.accM, "acc");
            eq(176.8, fix.altM, "alt");
            eq(0.0, fix.speedMps, "speed");
            eq(90.0, fix.bearingDeg, "bearing");
            eq(1_717_000_000_123L, fix.unixMs, "unix");
        } catch (Protocol.ParseException e) {
            fail("canonical fix: " + e.getMessage());
        }

        Protocol.Fix bare = new Protocol.Fix(1, 2, 50, null, null, null, 5);
        eq("FIX 1 2 50 - - - 5", Protocol.formatFix(bare), "bare fix format");
        try {
            Protocol.Fix parsed = Protocol.parseFix(Protocol.formatFix(bare));
            eq(1.0, parsed.lat, "bare lat");
            eq(null, parsed.altM, "bare alt");
            eq(null, parsed.speedMps, "bare speed");
            Protocol.parseFix("FIX 91 0 1 - - - 1");
            fail("lat range");
        } catch (Protocol.ParseException expected) {
            if (!expected.getMessage().contains("range")) {
                fail("unexpected fix error " + expected.getMessage());
            }
        }

        try {
            eq(1, Protocol.parseHelloMajor("HELLO gnss 1"), "hello");
            Protocol.parseHelloMajor("HELLO other 1");
            fail("hello proto");
        } catch (Protocol.ParseException expected) {
            if (!"HELLO".equals(expected.getMessage())) {
                fail("unexpected hello error " + expected.getMessage());
            }
        }

        eq(30f, InjectPolicy.networkAccuracyMeters(1f), "floor low");
        eq(30f, InjectPolicy.networkAccuracyMeters(Float.NaN), "floor nan");
        eq(42f, InjectPolicy.networkAccuracyMeters(42f), "floor above");
        eq("1.5", Protocol.fmt(1.5), "fmt 1.5");
        eq("0", Protocol.fmt(0.0), "fmt 0");
        eq("0", Protocol.fmt(-0.0), "fmt -0");

        if (fails != 0) {
            System.err.println("PROTOCOL_SELFTEST_FAILED " + fails);
            System.exit(1);
        }
        System.out.println("PROTOCOL_SELFTEST_OK");
    }

    private static void eq(Object want, Object got, String what) {
        if (want == null ? got != null : !want.equals(got)) {
            fail(what + " want=" + want + " got=" + got);
        }
    }

    private static void fail(String msg) {
        fails++;
        System.err.println("FAIL " + msg);
    }
}
