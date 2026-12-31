//! Replay the same decoded BLE stream on both paths. No radio or UI is needed.
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use airswitch::aap::transport::MockAapTransport;
use airswitch::ble::parser::{build_test_proximity_packet, parse_apple_proximity_packet};
use airswitch::bluetooth::controller::MockBluetoothController;
use airswitch::config::AppConfig;
use airswitch::model::BleProximityReading;
use airswitch::service::AppService;
use airswitch::ui::update_gate::PayloadGate;

const PACKETS: usize = 100_000;
const PERIOD: usize = 200;

fn service() -> Arc<AppService> {
    AppService::new(
        "unused".into(),
        AppConfig {
            popup_enabled: false,
            ..AppConfig::default()
        },
        Arc::new(MockBluetoothController::with_airpods(
            "AirPods 4",
            0x112233445566,
            true,
        )),
        Arc::new(MockAapTransport::new(true)),
    )
}

fn old_json(svc: &AppService) -> String {
    serde_json::json!({
        "snapshot": svc.snapshot(),
        "config": svc.config(),
        "resetTimer": false,
    })
    .to_string()
}

fn reading() -> BleProximityReading {
    let packet = build_test_proximity_packet(
        0x1B20, false, 9, 8, 6, false, false, true, false, false, true, false, 1,
    );
    parse_apple_proximity_packet(
        0x4c,
        &packet,
        -48,
        1,
        "2026-01-01T01:41:00Z".parse().unwrap(),
    )
    .unwrap()
}

fn workload(mixed: bool, optimized: bool) -> (usize, u128) {
    let svc = service();
    let mut sample = reading();
    let mut gate = PayloadGate::default();
    let mut submissions = 0;
    let start = Instant::now();
    for i in 0..PACKETS {
        // Keep the raw timestamp fresh and let radio noise vary by ±1 dBm.
        sample.observed_at += chrono::Duration::milliseconds(50);
        sample.rssi = -48 + (i % 3) as i16 - 1;
        let change = mixed && i > 0 && i % PERIOD == 0;
        if change {
            match (i / PERIOD) % 5 {
                0 => {
                    sample.left.level = if sample.left.level == Some(90) {
                        None
                    } else {
                        Some(90)
                    }
                }
                1 => sample.right.charging ^= true,
                2 => sample.case.lid_open ^= true,
                3 => sample.case.charging ^= true,
                _ => {
                    sample.left.in_ear ^= true;
                    sample.left.in_case = !sample.left.in_ear;
                    sample.both_in_case = sample.left.in_case;
                }
            }
        }
        let before = svc.ui_revision();
        svc.handle_ble_reading(sample.clone());
        if optimized {
            let changed = i == 0 || change;
            assert_eq!(before != svc.ui_revision(), changed, "BLE event {i}");
            let sent = gate.deliver(
                svc.ui_revision(),
                false,
                || serde_json::to_string(&svc.popup_state()).unwrap(),
                |body| {
                    black_box(body);
                    true
                },
            );
            assert_eq!(sent, changed, "lost or redundant submission at {i}");
            submissions += usize::from(sent);
        } else {
            black_box(old_json(&svc));
            submissions += 1;
        }
    }
    let elapsed = start.elapsed().as_micros();
    assert_eq!(svc.snapshot().last_ble_seen, Some(sample.observed_at));
    (submissions, elapsed)
}

fn main() {
    let svc = service();
    svc.handle_ble_reading(reading());
    let original = old_json(&svc).len();
    let compact = serde_json::to_string(&svc.popup_state()).unwrap().len() + ", false".len();
    println!(
        "popup_bytes={original}->{compact} reduction={:.1}%",
        100.0 * (1.0 - compact as f64 / original as f64)
    );
    assert!(
        2 * compact <= original,
        "popup must remove at least 50% of bytes"
    );
    for mixed in [false, true] {
        // Alternate the two paths and report medians, so one preemption does
        // not dominate the measurement. The count/byte gates are deterministic.
        let mut baseline = [0; 5];
        let mut optimized = [0; 5];
        let expected = if mixed { PACKETS / PERIOD } else { 1 };
        for i in 0..baseline.len() {
            let (before, old) = workload(mixed, false);
            let (after, new) = workload(mixed, true);
            assert_eq!(before, PACKETS);
            assert_eq!(after, expected);
            assert!(before >= 100 * after, "UI work reduction below 100x");
            baseline[i] = old;
            optimized[i] = new;
        }
        baseline.sort_unstable();
        optimized.sort_unstable();
        let scenario = if mixed { "mixed" } else { "repeated" };
        println!("{scenario}: events={PACKETS} submissions={PACKETS}->{expected} ratio={}x median_us={}->{} observed_elapsed_ratio={:.1}x",
            PACKETS / expected, baseline[2], optimized[2], baseline[2] as f64 / optimized[2].max(1) as f64);
    }
}
