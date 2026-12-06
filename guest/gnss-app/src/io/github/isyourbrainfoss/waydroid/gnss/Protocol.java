package io.github.isyourbrainfoss.waydroid.gnss;

import java.util.Locale;

/**
 * GNSS on-demand line protocol v1. Spec: protocol/gnss-v1.md.
 * No Android imports, so the selftest runs on a desktop JVM.
 */
public final class Protocol {
    public static final int MAJOR = 1;
    public static final String HELLO = "HELLO gnss 1";

    public static final class Demand {
        public final boolean active;
        public final long intervalMs;
        public final boolean gps;

        public Demand(boolean active, long intervalMs, boolean gps) {
            this.active = active;
            this.intervalMs = intervalMs;
            this.gps = gps;
        }
    }

    public static final class Fix {
        public final double lat;
        public final double lon;
        public final double accM;
        public final Double altM;
        public final Double speedMps;
        public final Double bearingDeg;
        public final long unixMs;

        public Fix(double lat, double lon, double accM, Double altM, Double speedMps,
                Double bearingDeg, long unixMs) {
            this.lat = lat;
            this.lon = lon;
            this.accM = accM;
            this.altM = altM;
            this.speedMps = speedMps;
            this.bearingDeg = bearingDeg;
            this.unixMs = unixMs;
        }
    }

    public static final class ParseException extends Exception {
        public ParseException(String message) {
            super(message);
        }
    }

    private Protocol() {}

    public static String fmt(double x) {
        if (!Double.isFinite(x) || x == 0.0d) {
            return "0";
        }
        String s = String.format(Locale.US, "%.7f", x);
        int end = s.length();
        while (end > 0 && s.charAt(end - 1) == '0') {
            end--;
        }
        if (end > 0 && s.charAt(end - 1) == '.') {
            end--;
        }
        return end == 0 ? "0" : s.substring(0, end);
    }

    private static String fmtOpt(Double v) {
        if (v == null || !Double.isFinite(v)) {
            return "-";
        }
        return fmt(v);
    }

    public static String formatDemand(Demand d) {
        return "DEMAND active=" + (d.active ? "1" : "0")
                + " interval_ms=" + d.intervalMs
                + " gps=" + (d.gps ? "1" : "0");
    }

    public static String formatFix(Fix f) {
        return "FIX " + fmt(f.lat) + " " + fmt(f.lon) + " " + fmt(f.accM) + " "
                + fmtOpt(f.altM) + " " + fmtOpt(f.speedMps) + " " + fmtOpt(f.bearingDeg) + " "
                + f.unixMs;
    }

    public static Demand parseDemand(String line) throws ParseException {
        String[] parts = split(line);
        if (parts.length < 2 || !"DEMAND".equals(parts[0])) {
            throw new ParseException("not a DEMAND line");
        }
        Boolean active = null;
        Long interval = null;
        Boolean gps = null;
        for (int i = 1; i < parts.length; i++) {
            int eq = parts[i].indexOf('=');
            if (eq <= 0) {
                throw new ParseException("DEMAND token " + parts[i]);
            }
            String k = parts[i].substring(0, eq);
            String v = parts[i].substring(eq + 1);
            switch (k) {
                case "active":
                    active = bit(v);
                    break;
                case "interval_ms":
                    try {
                        interval = Long.parseLong(v);
                    } catch (NumberFormatException e) {
                        throw new ParseException("DEMAND interval_ms");
                    }
                    if (interval < 0) {
                        throw new ParseException("DEMAND interval_ms");
                    }
                    break;
                case "gps":
                    gps = bit(v);
                    break;
                default:
                    throw new ParseException("DEMAND unknown key " + k);
            }
        }
        if (active == null || interval == null || gps == null) {
            throw new ParseException("DEMAND missing field");
        }
        return new Demand(active, interval, gps);
    }

    public static Fix parseFix(String line) throws ParseException {
        String[] p = split(line);
        if (p.length != 8 || !"FIX".equals(p[0])) {
            throw new ParseException("FIX field count");
        }
        double lat = required(p[1], "lat");
        double lon = required(p[2], "lon");
        double acc = required(p[3], "acc");
        if (lat < -90.0 || lat > 90.0 || lon < -180.0 || lon > 180.0) {
            throw new ParseException("FIX lat/lon out of range");
        }
        if (acc < 0.0) {
            throw new ParseException("FIX accuracy");
        }
        return new Fix(lat, lon, acc, optional(p[4], "alt"), optional(p[5], "speed"),
                optional(p[6], "bearing"), unix(p[7]));
    }

    public static int parseHelloMajor(String line) throws ParseException {
        String[] p = split(line);
        if (p.length != 3 || !"HELLO".equals(p[0]) || !"gnss".equals(p[1])) {
            throw new ParseException("HELLO");
        }
        try {
            return Integer.parseInt(p[2]);
        } catch (NumberFormatException e) {
            throw new ParseException("HELLO major");
        }
    }

    private static String[] split(String line) {
        return line.trim().split("\\s+");
    }

    private static boolean bit(String v) throws ParseException {
        if ("0".equals(v)) {
            return false;
        }
        if ("1".equals(v)) {
            return true;
        }
        throw new ParseException("expected 0 or 1, got " + v);
    }

    private static double required(String tok, String name) throws ParseException {
        if ("-".equals(tok)) {
            throw new ParseException("FIX " + name + " required");
        }
        try {
            double v = Double.parseDouble(tok);
            if (!Double.isFinite(v)) {
                throw new ParseException("FIX " + name);
            }
            return v;
        } catch (NumberFormatException e) {
            throw new ParseException("FIX " + name);
        }
    }

    private static Double optional(String tok, String name) throws ParseException {
        if ("-".equals(tok)) {
            return null;
        }
        try {
            double v = Double.parseDouble(tok);
            if (!Double.isFinite(v)) {
                throw new ParseException("FIX " + name);
            }
            return v;
        } catch (NumberFormatException e) {
            throw new ParseException("FIX " + name);
        }
    }

    private static long unix(String tok) throws ParseException {
        try {
            return Long.parseLong(tok);
        } catch (NumberFormatException e) {
            throw new ParseException("FIX unix_ms");
        }
    }
}
