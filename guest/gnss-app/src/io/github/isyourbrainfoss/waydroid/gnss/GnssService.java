package io.github.isyourbrainfoss.waydroid.gnss;

import android.app.AppOpsManager;
import android.app.Service;
import android.content.Intent;
import android.location.Location;
import android.location.LocationManager;
import android.location.provider.ProviderProperties;
import android.net.LocalSocket;
import android.net.LocalSocketAddress;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.IBinder;
import android.os.Process;
import android.os.SystemClock;
import android.os.UserHandle;
import android.provider.Settings;
import android.util.Log;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.Executor;

/**
 * Single guest-side GNSS client: watches provider requests and injects host
 * fixes into the gps and network test providers.
 *
 * addProviderRequestListener is @SystemApi. The app is hidden-api whitelisted
 * and calls it through reflection against the public android.jar.
 */
public final class GnssService extends Service {
    static final String TAG = "WaydroidGnss";
    static final String PKG = "io.github.isyourbrainfoss.waydroid.gnss";
    static final String HOST_SOCKET = "/run/waydroid-gnss/host.sock";

    private final DemandTracker tracker = new DemandTracker();
    private final Object ioLock = new Object();

    private HandlerThread callbackThread;
    private Handler callbackHandler;
    private Thread worker;
    private volatile boolean running;
    private LocationManager locationManager;
    private OutputStream hostOut;
    private String lastDemandLine = "";
    private boolean listenersRegistered;

    @Override
    public void onCreate() {
        super.onCreate();
        startWorker();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        startWorker();
        return START_STICKY;
    }

    @Override
    public void onDestroy() {
        running = false;
        synchronized (ioLock) {
            hostOut = null;
        }
        if (worker != null) {
            worker.interrupt();
        }
        if (callbackThread != null) {
            callbackThread.quitSafely();
        }
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    private synchronized void startWorker() {
        if (worker != null) {
            return;
        }
        running = true;
        callbackThread = new HandlerThread("waydroid-gnss-cb");
        callbackThread.start();
        callbackHandler = new Handler(callbackThread.getLooper());
        worker = new Thread(new Runnable() {
            @Override
            public void run() {
                prepareThenServe();
            }
        }, "waydroid-gnss");
        worker.start();
    }

    private void prepareThenServe() {
        long backoff = 1000;
        while (running && !listenersRegistered) {
            try {
                locationManager = getSystemService(LocationManager.class);
                if (locationManager == null) {
                    throw new IllegalStateException("no LocationManager");
                }
                grantMockLocation();
                enableLocationSettings();
                ensureProviders();
                registerListeners();
                listenersRegistered = true;
                Log.i(TAG, "provider listeners registered");
            } catch (Throwable t) {
                Throwable c = (t instanceof java.lang.reflect.InvocationTargetException && t.getCause() != null) ? t.getCause() : t;
                Log.w(TAG, "location setup not ready: " + c);
                if (!sleep(backoff)) {
                    return;
                }
                backoff = Math.min(backoff * 2, 30_000);
            }
        }
        socketLoop();
    }

    private void grantMockLocation() {
        try {
            AppOpsManager ops = getSystemService(AppOpsManager.class);
            if (ops == null) {
                Log.w(TAG, "no AppOpsManager");
                return;
            }
            if (ops.unsafeCheckOpNoThrow(AppOpsManager.OPSTR_MOCK_LOCATION, Process.myUid(), PKG)
                    == AppOpsManager.MODE_ALLOWED) {
                return; // already granted (host appops fallback or an earlier run)
            }
            // setMode(String, int, String, int) is @SystemApi and is not in android.jar.
            // MANAGE_APP_OPS_MODES is not grantable to a priv-app on A13; the host
            // installer/post step grants the appop instead (see docs).
            java.lang.reflect.Method setMode = AppOpsManager.class.getMethod(
                    "setMode", String.class, int.class, String.class, int.class);
            setMode.invoke(ops, AppOpsManager.OPSTR_MOCK_LOCATION, Process.myUid(), PKG,
                    AppOpsManager.MODE_ALLOWED);
            Log.i(TAG, "mock_location appop allowed");
        } catch (Throwable t) {
            Log.w(TAG, "mock_location self-grant failed; host appops fallback is required", t);
        }
    }

    private void enableLocationSettings() {
        try {
            Settings.Global.putInt(getContentResolver(), Settings.Global.DEVELOPMENT_SETTINGS_ENABLED, 1);
        } catch (Throwable t) {
            Log.w(TAG, "development_settings_enabled: " + t.getMessage());
        }
        try {
            Settings.Secure.putInt(getContentResolver(), "mock_location", 1);
        } catch (Throwable t) {
            Log.w(TAG, "secure mock_location: " + t.getMessage());
        }
        try {
            Method m = LocationManager.class.getMethod("setLocationEnabledForUser", boolean.class, UserHandle.class);
            m.invoke(locationManager, Boolean.TRUE, Process.myUserHandle());
        } catch (Throwable t) {
            Log.w(TAG, "setLocationEnabledForUser: " + t.getMessage());
        }
    }

    private void ensureProviders() {
        ProviderProperties props = new ProviderProperties.Builder()
                .setHasAltitudeSupport(true)
                .setHasSpeedSupport(true)
                .setHasBearingSupport(true)
                .setPowerUsage(ProviderProperties.POWER_USAGE_LOW)
                .setAccuracy(ProviderProperties.ACCURACY_FINE)
                .build();
        for (String name : new String[] {"gps", "network"}) {
            try {
                locationManager.addTestProvider(name, props);
            } catch (IllegalArgumentException already) {
                Log.i(TAG, name + " test provider already present");
            }
            locationManager.setTestProviderEnabled(name, true);
        }
    }

    private void registerListeners() throws Exception {
        final Class<?> iface = Class.forName("android.location.provider.ProviderRequest$ChangedListener");
        Method add = locationManager.getClass().getMethod(
                "addProviderRequestChangedListener", Executor.class, iface);
        Object listener = Proxy.newProxyInstance(
                iface.getClassLoader(),
                new Class<?>[] {iface},
                new java.lang.reflect.InvocationHandler() {
                    @Override
                    public Object invoke(Object proxy, Method method, Object[] args) {
                        // ListenerTransportManager keys listeners in a map, so the
                        // proxy must answer the Object methods (null -> NPE before).
                        String mn = method.getName();
                        if ("hashCode".equals(mn) && (args == null || args.length == 0)) {
                            return System.identityHashCode(proxy);
                        }
                        if ("equals".equals(mn) && args != null && args.length == 1) {
                            return proxy == args[0];
                        }
                        if ("toString".equals(mn) && (args == null || args.length == 0)) {
                            return "WaydroidGnssProviderRequestListener@"
                                    + Integer.toHexString(System.identityHashCode(proxy));
                        }
                        if ("onProviderRequestChanged".equals(mn)
                                && args != null && args.length >= 2 && args[0] instanceof String) {
                            final String provider = (String) args[0];
                            final Object request = args[1];
                            callbackHandler.post(new Runnable() {
                                @Override
                                public void run() {
                                    onRequest(provider, request);
                                }
                            });
                        }
                        return null;
                    }
                });
        Executor exec = new Executor() {
            @Override
            public void execute(Runnable command) {
                callbackHandler.post(command);
            }
        };
        add.invoke(locationManager, exec, listener);
    }

    private void onRequest(String provider, Object request) {
        if (!"gps".equals(provider) && !"network".equals(provider)) {
            return;
        }
        boolean active = requestActive(request);
        DemandTracker.Request next = active
                ? DemandTracker.Request.active(requestInterval(request))
                : DemandTracker.Request.inactive();
        synchronized (ioLock) {
            tracker.set(provider, next);
        }
        sendDemand();
    }

    private static boolean requestActive(Object request) {
        try {
            Method m = request.getClass().getMethod("isActive");
            Object v = m.invoke(request);
            if (v instanceof Boolean) {
                return (Boolean) v;
            }
        } catch (ReflectiveOperationException ignored) {
            // Fall through to the interval sentinel.
        }
        return requestInterval(request) != Long.MAX_VALUE;
    }

    private static long requestInterval(Object request) {
        try {
            Method m = request.getClass().getMethod("getIntervalMillis");
            Object v = m.invoke(request);
            if (v instanceof Long) {
                return (Long) v;
            }
        } catch (ReflectiveOperationException e) {
            Log.w(TAG, "getIntervalMillis", e);
        }
        return 0;
    }

    private void sendDemand() {
        Protocol.Demand demand;
        synchronized (ioLock) {
            demand = tracker.compute();
        }
        String line = Protocol.formatDemand(demand);
        synchronized (ioLock) {
            if (line.equals(lastDemandLine)) {
                return;
            }
            if (writeLocked(line + "\n")) {
                lastDemandLine = line;
                Log.i(TAG, line);
            }
        }
    }

    /** Caller holds ioLock. */
    private boolean writeLocked(String text) {
        OutputStream out = hostOut;
        if (out == null) {
            return false;
        }
        try {
            out.write(text.getBytes(StandardCharsets.UTF_8));
            out.flush();
            return true;
        } catch (Exception e) {
            Log.w(TAG, "host write: " + e.getMessage());
            hostOut = null;
            return false;
        }
    }

    private void socketLoop() {
        long backoff = 1000;
        while (running) {
            LocalSocket socket = new LocalSocket();
            try {
                socket.connect(new LocalSocketAddress(
                        HOST_SOCKET, LocalSocketAddress.Namespace.FILESYSTEM));
                backoff = 1000;
                Log.i(TAG, "connected " + HOST_SOCKET);
                synchronized (ioLock) {
                    hostOut = socket.getOutputStream();
                    lastDemandLine = "";
                    writeLocked(Protocol.HELLO + "\n");
                }
                sendDemand();
                BufferedReader reader = new BufferedReader(
                        new InputStreamReader(socket.getInputStream(), StandardCharsets.UTF_8));
                String line;
                while (running && (line = reader.readLine()) != null) {
                    handleHostLine(line);
                }
            } catch (Exception e) {
                if (running) {
                    Log.w(TAG, "host socket: " + e.getMessage());
                }
            } finally {
                synchronized (ioLock) {
                    hostOut = null;
                }
                try {
                    socket.close();
                } catch (Exception ignored) {
                    // already closed
                }
            }
            if (!running) {
                break;
            }
            if (!sleep(backoff)) {
                break;
            }
            backoff = Math.min(backoff * 2, 30_000);
        }
    }

    private void handleHostLine(String line) {
        if (line.startsWith("FIX ")) {
            try {
                inject(Protocol.parseFix(line));
            } catch (Exception e) {
                Log.w(TAG, "inject: " + e.getMessage());
            }
            return;
        }
        if (line.startsWith("HELLO ")) {
            try {
                int major = Protocol.parseHelloMajor(line);
                if (major != Protocol.MAJOR) {
                    Log.e(TAG, "host protocol major " + major);
                }
            } catch (Protocol.ParseException e) {
                Log.w(TAG, e.getMessage());
            }
        }
    }

    private void inject(Protocol.Fix fix) {
        try {
            put("gps", fix, (float) fix.accM);
            put("network", fix, InjectPolicy.networkAccuracyMeters((float) fix.accM));
        } catch (IllegalArgumentException missing) {
            Log.w(TAG, "test provider missing, recreating");
            try {
                ensureProviders();
                put("gps", fix, (float) fix.accM);
                put("network", fix, InjectPolicy.networkAccuracyMeters((float) fix.accM));
            } catch (RuntimeException e) {
                Log.w(TAG, "inject retry failed", e);
            }
        } catch (SecurityException se) {
            Log.w(TAG, "mock location denied; re-granting appop", se);
            grantMockLocation();
        }
    }

    private void put(String provider, Protocol.Fix fix, float accuracy) {
        Location loc = new Location(provider);
        loc.setLatitude(fix.lat);
        loc.setLongitude(fix.lon);
        loc.setAccuracy(accuracy);
        loc.setTime(fix.unixMs);
        loc.setElapsedRealtimeNanos(SystemClock.elapsedRealtimeNanos());
        if (fix.altM != null) {
            loc.setAltitude(fix.altM);
        }
        if (fix.speedMps != null && fix.speedMps >= 0) {
            loc.setSpeed(fix.speedMps.floatValue());
        }
        if (fix.bearingDeg != null && fix.bearingDeg >= 0) {
            loc.setBearing(fix.bearingDeg.floatValue());
        }
        locationManager.setTestProviderLocation(provider, loc);
    }

    private boolean sleep(long ms) {
        try {
            Thread.sleep(ms);
            return running;
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return false;
        }
    }
}
