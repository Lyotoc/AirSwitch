use chrono::{DateTime, Utc};

use crate::model::BleProximityReading;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PopupDecision {
    /// Should show (or refresh) the Apple-style proximity popup.
    Show { reason: PopupTriggerReason },
    /// Ignored because popup feature is disabled, RSSI too weak, lid closed, or in cooldown.
    Suppress { reason: &'static str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupTriggerReason {
    LidOpened,
    LidCounterChanged,
    ManualPreview,
}

/// Stateful debounce & cooldown gate for the Apple-style lid-open proximity popup.
///
/// Prevents popup spam from continuous BLE advertisements (which arrive every ~20–200 ms):
/// 1. Filters weak RSSI signals below `min_rssi` (neighbor's AirPods won't trigger).
/// 2. Fires on closed -> open lid transitions or when Apple's rolling `lid_open_counter` advances.
/// 3. Enforces a configurable cooldown window after each popup display.
/// 4. Requires the lid to either close or exceed the cooldown before popping up again.
#[derive(Debug, Default)]
pub struct PopupDebouncer {
    last_lid_open: bool,
    last_lid_counter: Option<u8>,
    last_shown_at: Option<DateTime<Utc>>,
    last_device_addr: Option<u64>,
}

impl PopupDebouncer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn evaluate(
        &mut self,
        reading: &BleProximityReading,
        enabled: bool,
        min_rssi: i16,
        cooldown_secs: u64,
    ) -> PopupDecision {
        if !enabled {
            return PopupDecision::Suppress {
                reason: "popup_disabled",
            };
        }

        if reading.rssi < min_rssi {
            return PopupDecision::Suppress {
                reason: "rssi_too_weak",
            };
        }

        let now = reading.observed_at;
        let lid_open = reading.case.lid_open;
        let counter = reading.case.lid_open_counter;

        if !lid_open {
            self.last_lid_open = false;
            self.last_lid_counter = Some(counter);
            return PopupDecision::Suppress {
                reason: "lid_closed",
            };
        }

        // Determine if this is a fresh open event rather than a repeated BLE frame while lid stays open
        let transitioned_open = !self.last_lid_open;
        let counter_changed = self
            .last_lid_counter
            .map(|prev| prev != counter)
            .unwrap_or(false);
        let device_changed = self
            .last_device_addr
            .map(|prev| prev != reading.ble_address)
            .unwrap_or(false);

        self.last_lid_open = true;
        self.last_lid_counter = Some(counter);
        self.last_device_addr = Some(reading.ble_address);

        if !transitioned_open && !counter_changed && !device_changed {
            return PopupDecision::Suppress {
                reason: "lid_already_open",
            };
        }

        if let Some(last_shown) = self.last_shown_at {
            let elapsed = now.signed_duration_since(last_shown).num_seconds();
            if elapsed < 0 || (elapsed as u64) < cooldown_secs {
                return PopupDecision::Suppress {
                    reason: "cooldown_active",
                };
            }
        }

        self.last_shown_at = Some(now);
        let reason = if counter_changed && !transitioned_open {
            PopupTriggerReason::LidCounterChanged
        } else {
            PopupTriggerReason::LidOpened
        };

        PopupDecision::Show { reason }
    }

    pub fn reset(&mut self) {
        self.last_lid_open = false;
        self.last_lid_counter = None;
        self.last_shown_at = None;
        self.last_device_addr = None;
    }
}
