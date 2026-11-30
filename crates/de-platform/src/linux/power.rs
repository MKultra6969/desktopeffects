//! UPower D-Bus monitor for AC/battery transitions and desktop notifications.

use std::sync::mpsc;

use futures_util::StreamExt;
use tokio::runtime::Runtime;
use zbus::Connection;

/// Spawns an asynchronous UPower `OnBattery` watcher on the system D-Bus.
pub fn spawn_power_monitor(runtime: &Runtime, tx: mpsc::Sender<bool>) {
    runtime.spawn(async move {
        let conn = match Connection::system().await {
            Ok(c) => c,
            Err(err) => {
                tracing::warn!(?err, "Could not connect to system D-Bus for UPower monitoring");
                return;
            }
        };

        let proxy = match zbus::Proxy::new(
            &conn,
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower",
            "org.freedesktop.UPower",
        )
        .await
        {
            Ok(p) => p,
            Err(err) => {
                tracing::warn!(?err, "UPower D-Bus proxy creation failed; battery saver disabled");
                return;
            }
        };

        match proxy.get_property::<bool>("OnBattery").await {
            Ok(on_battery) => {
                tracing::info!(on_battery, "Initial UPower OnBattery state");
                let _ = tx.send(on_battery);
            }
            Err(err) => {
                tracing::debug!(?err, "Failed to read initial UPower OnBattery property");
            }
        }

        let mut stream = proxy.receive_property_changed::<bool>("OnBattery").await;
        while let Some(change) = stream.next().await {
            if let Ok(on_battery) = change.get().await {
                tracing::info!(on_battery, "UPower OnBattery state changed");
                if tx.send(on_battery).is_err() {
                    break;
                }
            }
        }
    });
}
