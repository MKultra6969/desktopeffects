//! macOS session lifecycle (screen lock/unlock, sleep/wake, power off) and `IOKit` battery state.

/// High-level session lifecycle events delivered by macOS notification centers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacSessionEvent {
    /// The screen was locked/slept (`true`) or unlocked/woke (`false`).
    ScreenLocked(bool),
    /// Displays or system woke from sleep, so monitor topology may have changed.
    DisplayTopologyMayHaveChanged,
    /// macOS is powering off / logging out the user session.
    SessionEnding,
}

/// Maps an `IOKit` `IOPSGetProvidingPowerSourceType` string to whether the machine
/// is currently running on battery or UPS power.
///
/// Recognizes `"Battery Power"` and `"UPS Power"` (case-insensitive) as on-battery;
/// `"AC Power"` and any other / unknown value return `false`.
pub fn power_source_type_to_on_battery(source_type: &str) -> bool {
    let normalized = source_type.trim();
    normalized.eq_ignore_ascii_case("Battery Power") || normalized.eq_ignore_ascii_case("UPS Power")
}

#[cfg(target_os = "macos")]
mod native {
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::sync::{Arc, Mutex};

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{
        NSWorkspace, NSWorkspaceDidWakeNotification, NSWorkspaceScreensDidSleepNotification,
        NSWorkspaceScreensDidWakeNotification, NSWorkspaceWillPowerOffNotification,
        NSWorkspaceWillSleepNotification,
    };
    use objc2_core_foundation::{CFRetained, CFString, CFType};
    use objc2_foundation::{
        NSDistributedNotificationCenter, NSNotification, NSNotificationCenter, NSNotificationName,
        NSObjectProtocol, ns_string,
    };

    use super::{MacSessionEvent, power_source_type_to_on_battery};

    type ObserverToken = Retained<ProtocolObject<dyn NSObjectProtocol>>;

    /// Observes macOS screen lock/unlock, sleep/wake, and power-off notifications.
    ///
    /// All registered observer tokens are tracked separately per notification center
    /// and unregistered in [`Drop`].
    pub struct MacSessionObserver {
        distributed_center: Retained<NSDistributedNotificationCenter>,
        workspace_center: Retained<NSNotificationCenter>,
        distributed_tokens: Vec<ObserverToken>,
        workspace_tokens: Vec<ObserverToken>,
        events: Arc<Mutex<Vec<MacSessionEvent>>>,
    }

    impl MacSessionObserver {
        /// Registers session lifecycle observers on both the distributed and workspace
        /// notification centers.
        pub fn new() -> Self {
            let events = Arc::new(Mutex::new(Vec::new()));

            let distributed_center = NSDistributedNotificationCenter::defaultCenter();
            let workspace_center = NSWorkspace::sharedWorkspace().notificationCenter();

            let distributed_nc: &NSNotificationCenter = &distributed_center;
            let distributed_tokens = vec![
                register_notification(
                    distributed_nc,
                    ns_string!("com.apple.screenIsLocked"),
                    &events,
                    &[MacSessionEvent::ScreenLocked(true)],
                ),
                register_notification(
                    distributed_nc,
                    ns_string!("com.apple.screenIsUnlocked"),
                    &events,
                    &[MacSessionEvent::ScreenLocked(false)],
                ),
            ];

            // SAFETY: These extern statics are immutable Foundation/AppKit notification name
            // constants defined by AppKit.framework.
            let (screens_did_sleep, will_sleep, screens_did_wake, did_wake, will_power_off) = unsafe {
                (
                    NSWorkspaceScreensDidSleepNotification,
                    NSWorkspaceWillSleepNotification,
                    NSWorkspaceScreensDidWakeNotification,
                    NSWorkspaceDidWakeNotification,
                    NSWorkspaceWillPowerOffNotification,
                )
            };

            let workspace_tokens = vec![
                register_notification(
                    &workspace_center,
                    screens_did_sleep,
                    &events,
                    &[MacSessionEvent::ScreenLocked(true)],
                ),
                register_notification(
                    &workspace_center,
                    will_sleep,
                    &events,
                    &[MacSessionEvent::ScreenLocked(true)],
                ),
                register_notification(
                    &workspace_center,
                    screens_did_wake,
                    &events,
                    &[
                        MacSessionEvent::ScreenLocked(false),
                        MacSessionEvent::DisplayTopologyMayHaveChanged,
                    ],
                ),
                register_notification(
                    &workspace_center,
                    did_wake,
                    &events,
                    &[
                        MacSessionEvent::ScreenLocked(false),
                        MacSessionEvent::DisplayTopologyMayHaveChanged,
                    ],
                ),
                register_notification(
                    &workspace_center,
                    will_power_off,
                    &events,
                    &[MacSessionEvent::SessionEnding],
                ),
            ];

            Self {
                distributed_center,
                workspace_center,
                distributed_tokens,
                workspace_tokens,
                events,
            }
        }

        /// Drains all queued session events without blocking.
        pub fn drain_events(&mut self) -> Vec<MacSessionEvent> {
            let mut guard = self
                .events
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *guard)
        }
    }

    impl Default for MacSessionObserver {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Drop for MacSessionObserver {
        fn drop(&mut self) {
            let distributed_nc: &NSNotificationCenter = &self.distributed_center;
            for token in self.distributed_tokens.drain(..) {
                // SAFETY: `token` was registered on `distributed_nc` and has not been removed yet.
                unsafe {
                    distributed_nc.removeObserver(token.as_ref());
                }
            }
            for token in self.workspace_tokens.drain(..) {
                // SAFETY: `token` was registered on `workspace_center` and has not been removed yet.
                unsafe {
                    self.workspace_center.removeObserver(token.as_ref());
                }
            }
        }
    }

    fn register_notification(
        center: &NSNotificationCenter,
        name: &NSNotificationName,
        events: &Arc<Mutex<Vec<MacSessionEvent>>>,
        to_push: &'static [MacSessionEvent],
    ) -> ObserverToken {
        let events = Arc::clone(events);
        let block: RcBlock<dyn Fn(NonNull<NSNotification>)> =
            RcBlock::new(move |_notification: NonNull<NSNotification>| {
                let mut guard = events
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.extend_from_slice(to_push);
            });

        // SAFETY:
        // - `name` is a valid `NSNotificationName`.
        // - `obj` is `None` (observe notifications from any sender).
        // - `queue` is `None` (deliver synchronously on the posting thread).
        // - `block` only accesses `Arc<Mutex<Vec<MacSessionEvent>>>`, which is `Send + Sync`.
        unsafe { center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block) }
    }

    /// Queries `IOKit` for whether the machine is currently running on battery / UPS power.
    ///
    /// Returns `None` if power-source information is unavailable (for example, on a desktop Mac
    /// without a battery/UPS or when `IOKit` returns null).
    pub fn query_on_battery() -> Option<bool> {
        #[link(name = "IOKit", kind = "framework")]
        unsafe extern "C" {
            fn IOPSCopyPowerSourcesInfo() -> *const c_void;
            fn IOPSGetProvidingPowerSourceType(snapshot: *const c_void) -> *const c_void;
        }

        // SAFETY: `IOPSCopyPowerSourcesInfo` takes no arguments and returns either null
        // or a +1 retained CoreFoundation object owned by the caller (Copy rule).
        let snapshot_ptr = unsafe { IOPSCopyPowerSourcesInfo() };
        let snapshot_nn = NonNull::new(snapshot_ptr.cast_mut().cast::<CFType>())?;
        // SAFETY: `snapshot_nn` is non-null with +1 retain count; `CFRetained` will release
        // it with `CFRelease` on drop.
        let snapshot = unsafe { CFRetained::from_raw(snapshot_nn) };

        // SAFETY: `snapshot` is a valid power-sources snapshot. `IOPSGetProvidingPowerSourceType`
        // follows the CoreFoundation "Get" rule, returning null or a borrowed `CFStringRef`
        // that must NOT be released by the caller.
        let source_ptr = unsafe {
            IOPSGetProvidingPowerSourceType(
                CFRetained::as_ptr(&snapshot)
                    .as_ptr()
                    .cast_const()
                    .cast::<c_void>(),
            )
        };
        if source_ptr.is_null() {
            return None;
        }

        // SAFETY: `source_ptr` is a valid non-null `CFString` borrowed for the lifetime of `snapshot`.
        let source_cf: &CFString = unsafe { &*source_ptr.cast::<CFString>() };
        Some(power_source_type_to_on_battery(&source_cf.to_string()))
    }
}

#[cfg(target_os = "macos")]
pub use native::{MacSessionObserver, query_on_battery};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_source_detects_battery_and_ups() {
        assert!(power_source_type_to_on_battery("Battery Power"));
        assert!(power_source_type_to_on_battery("UPS Power"));
    }

    #[test]
    fn power_source_treats_ac_as_not_on_battery() {
        assert!(!power_source_type_to_on_battery("AC Power"));
    }

    #[test]
    fn power_source_is_case_insensitive_and_trims_whitespace() {
        assert!(power_source_type_to_on_battery("battery power"));
        assert!(power_source_type_to_on_battery("BATTERY POWER"));
        assert!(power_source_type_to_on_battery("BaTtErY pOwEr"));
        assert!(power_source_type_to_on_battery("ups power"));
        assert!(power_source_type_to_on_battery("  Battery Power  "));
        assert!(!power_source_type_to_on_battery("ac power"));
        assert!(!power_source_type_to_on_battery("AC POWER"));
    }

    #[test]
    fn power_source_handles_unknown_and_empty() {
        assert!(!power_source_type_to_on_battery(""));
        assert!(!power_source_type_to_on_battery("   "));
        assert!(!power_source_type_to_on_battery("Unknown"));
        assert!(!power_source_type_to_on_battery("Battery"));
        assert!(!power_source_type_to_on_battery("UPS"));
    }
}
