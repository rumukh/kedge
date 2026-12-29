package io.github.rumukh.sepulkit

import android.app.Application
import android.net.NetworkCapabilities
import android.net.NetworkCapabilities.TRANSPORT_CELLULAR
import android.net.NetworkCapabilities.TRANSPORT_VPN
import android.net.NetworkCapabilities.TRANSPORT_WIFI
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowNetwork
import org.robolectric.shadows.ShadowNetworkCapabilities

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = Application::class)
class NetworksTest {
    private var changes = 0
    private val networks = Networks { changes++ }

    private fun tell(network: Int, vararg ways: Int) {
        val capabilities: NetworkCapabilities = ShadowNetworkCapabilities.newInstance()
        ways.forEach(shadowOf(capabilities)::addTransportType)
        networks.onCapabilitiesChanged(ShadowNetwork.newInstance(network), capabilities)
    }

    @Test
    fun `only another network counts`() {
        repeat(3) { tell(1, TRANSPORT_WIFI) }
        assertEquals(1, changes)
        tell(2, TRANSPORT_CELLULAR)
        assertEquals(2, changes)
    }

    @Test
    fun `what a VPN goes through counts`() {
        tell(1, TRANSPORT_VPN, TRANSPORT_WIFI)
        tell(1, TRANSPORT_VPN, TRANSPORT_CELLULAR)
        assertEquals(2, changes)
    }
}
