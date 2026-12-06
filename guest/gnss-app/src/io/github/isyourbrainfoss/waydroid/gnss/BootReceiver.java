package io.github.isyourbrainfoss.waydroid.gnss;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/** Backup start if the persistent process was not created at boot. */
public final class BootReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        context.startService(new Intent(context, GnssService.class));
    }
}
