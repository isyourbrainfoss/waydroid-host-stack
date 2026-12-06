package io.github.isyourbrainfoss.waydroid.gnss;

import android.app.Application;
import android.content.Intent;

/** Persistent system process. Starts the injector as soon as the process exists. */
public final class GnssApp extends Application {
    @Override
    public void onCreate() {
        super.onCreate();
        startService(new Intent(this, GnssService.class));
    }
}
