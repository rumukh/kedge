package io.github.rumukh.sepulkit

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.util.Log

/**
 * Says when the phone goes on in another network. What was connected through the one before may be
 * dead by then, and nobody tells the app about that.
 *
 * A VPN such as Tailscale stays the same network while the one below it becomes another one. So what
 * it goes through counts, too.
 */
class Networks(private val onChange: () -> Unit) : ConnectivityManager.NetworkCallback() {
    private var last: Pair<Network, List<Int>>? = null

    fun watch(context: Context) {
        val networks = context.getSystemService(ConnectivityManager::class.java)
        try {
            networks.registerDefaultNetworkCallback(this)
        } catch (error: SecurityException) {
            // Some phones with Android 11 refuse it by mistake. Without it, everything only takes longer.
            Log.w("phone", "can't watch the network", error)
        }
    }

    /** Android calls this for each new network, but also whenever the signal is a bit weaker. */
    override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) {
        val now = network to WAYS.filter(capabilities::hasTransport)
        if (now != last) {
            last = now
            Log.i("phone", "the network is another one now")
            onChange()
        }
    }

    private companion object {
        val WAYS =
            listOf(
                NetworkCapabilities.TRANSPORT_BLUETOOTH,
                NetworkCapabilities.TRANSPORT_CELLULAR,
                NetworkCapabilities.TRANSPORT_ETHERNET,
                NetworkCapabilities.TRANSPORT_VPN,
                NetworkCapabilities.TRANSPORT_WIFI,
            )
    }
}
