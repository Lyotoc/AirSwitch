use anyhow::Result;
use tokio::sync::mpsc;

use crate::model::BleProximityReading;

/// Active handle to a running BLE advertisement watcher.
/// Dropping the handle stops watching cleanly.
pub struct BleWatcherHandle {
    #[cfg(windows)]
    watcher: windows::Devices::Bluetooth::Advertisement::BluetoothLEAdvertisementWatcher,
    #[cfg(not(windows))]
    _dummy: (),
}

impl BleWatcherHandle {
    pub fn stop(&self) {
        #[cfg(windows)]
        {
            let _ = self.watcher.Stop();
        }
    }
}

impl Drop for BleWatcherHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Start watching BLE advertisements for Apple Manufacturer Data (`0x004C`)
/// Proximity Pairing (`0x07`) packets using WinRT `BluetoothLEAdvertisementWatcher`.
#[cfg(windows)]
pub fn start_ble_watcher(
    tx: mpsc::UnboundedSender<BleProximityReading>,
) -> Result<BleWatcherHandle> {
    use chrono::Utc;
    use windows::Devices::Bluetooth::Advertisement::{
        BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
        BluetoothLEManufacturerData, BluetoothLEScanningMode,
    };
    use windows::Foundation::TypedEventHandler;
    use windows::Storage::Streams::DataReader;

    use crate::ble::parser::{parse_apple_proximity_packet, APPLE_COMPANY_ID};

    let watcher = BluetoothLEAdvertisementWatcher::new()?;
    watcher.SetScanningMode(BluetoothLEScanningMode::Active)?;

    // Filter specifically for Apple Company ID (0x004C) to minimize CPU wakeups.
    let filter = watcher.AdvertisementFilter()?;
    let adv = filter.Advertisement()?;
    let mfg = BluetoothLEManufacturerData::new()?;
    mfg.SetCompanyId(APPLE_COMPANY_ID)?;
    adv.ManufacturerData()?.Append(&mfg)?;

    let handler = TypedEventHandler::<
        BluetoothLEAdvertisementWatcher,
        BluetoothLEAdvertisementReceivedEventArgs,
    >::new(move |_sender, args| {
        if let Some(args) = args.as_ref() {
            let rssi = args.RawSignalStrengthInDBm().unwrap_or(-127);
            let ble_address = args.BluetoothAddress().unwrap_or(0);
            if let Ok(advertisement) = args.Advertisement() {
                if let Ok(mfg_list) = advertisement.ManufacturerData() {
                    let count = mfg_list.Size().unwrap_or(0);
                    for idx in 0..count {
                        if let Ok(item) = mfg_list.GetAt(idx) {
                            let company_id = item.CompanyId().unwrap_or(0);
                            if company_id != APPLE_COMPANY_ID {
                                continue;
                            }
                            if let Ok(buffer) = item.Data() {
                                if let Ok(reader) = DataReader::FromBuffer(&buffer) {
                                    let len = buffer.Length().unwrap_or(0) as usize;
                                    if len > 0 && len <= 256 {
                                        let mut bytes = vec![0u8; len];
                                        if reader.ReadBytes(&mut bytes).is_ok() {
                                            if let Ok(reading) = parse_apple_proximity_packet(
                                                company_id,
                                                &bytes,
                                                rssi,
                                                ble_address,
                                                Utc::now(),
                                            ) {
                                                let _ = tx.send(reading);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    });

    watcher.Received(&handler)?;
    watcher.Start()?;

    Ok(BleWatcherHandle { watcher })
}

#[cfg(not(windows))]
pub fn start_ble_watcher(
    _tx: mpsc::UnboundedSender<BleProximityReading>,
) -> Result<BleWatcherHandle> {
    Ok(BleWatcherHandle { _dummy: () })
}
