use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{Duration, TimeZone, Utc};
use http_body_util::BodyExt;
use serde_json::Value;
use tempfile::tempdir;
use tower::ServiceExt;

use airswitch::aap::codec::{
    decode_aap_frame, encode_listening_mode_frame, AapCodecError, AapEvent, AAP_HANDSHAKE_PACKET,
};
use airswitch::aap::transport::MockAapTransport;
use airswitch::ble::parser::{
    build_test_proximity_packet, decode_battery_nibble, parse_apple_proximity_packet,
    BleParseError, APPLE_COMPANY_ID,
};
use airswitch::bluetooth::controller::MockBluetoothController;
use airswitch::config::{firewall_hint_command, AppConfig};
use airswitch::hotkey::{HotkeyParseError, HotkeySpec};
use airswitch::http_api::build_router;
use airswitch::model::{AirPodsModel, ListeningMode};
use airswitch::popup_debounce::{PopupDebouncer, PopupDecision, PopupTriggerReason};
use airswitch::service::AppService;
use airswitch::ui::{Action, Page};

// ============================================================================
// 1. Apple BLE 0x004C / 0x07 Proximity Pairing Parser Tests
// ============================================================================

#[test]
fn ble_parses_airpods3_airpods4_and_airpods4_anc_models() {
    let now = Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap();

    // AirPods 3 (0x1320)
    let p3 = build_test_proximity_packet(
        0x1320, false, 9, 8, 7, false, true, true, true, false, false, true, 3,
    );
    let r3 = parse_apple_proximity_packet(APPLE_COMPANY_ID, &p3, -52, 0xAABBCCDDEEFF, now).unwrap();
    assert_eq!(r3.model, AirPodsModel::AirPods3);
    assert_eq!(r3.model_id_hex, "0x1320");
    assert!(!r3.model.capabilities().supports_anc);
    assert!(!r3.model.capabilities().supports_adaptive);
    assert!(!r3.is_flipped);
    assert_eq!(r3.left.level, Some(90));
    assert_eq!(r3.right.level, Some(80));
    assert_eq!(r3.case.level, Some(70));
    assert!(!r3.left.charging);
    assert!(r3.right.charging);
    assert!(r3.case.charging);
    assert!(r3.left.in_ear);
    assert!(!r3.right.in_ear);
    assert!(r3.case.lid_open);
    assert_eq!(r3.case.lid_open_counter, 3);

    // AirPods 4 standard (0x1920)
    let p4 = build_test_proximity_packet(
        0x1920, false, 10, 10, 6, false, false, false, false, false, true, true, 5,
    );
    let r4 = parse_apple_proximity_packet(APPLE_COMPANY_ID, &p4, -48, 0x112233445566, now).unwrap();
    assert_eq!(r4.model, AirPodsModel::AirPods4);
    assert!(!r4.model.capabilities().supports_anc);
    assert!(!r4.model.supports_mode(ListeningMode::Anc));
    assert_eq!(r4.left.level, Some(100));
    assert_eq!(r4.right.level, Some(100));
    assert!(r4.both_in_case);
    assert!(r4.case.lid_open);

    // AirPods 4 ANC (0x1B20)
    let p4a = build_test_proximity_packet(
        0x1B20, false, 5, 6, 4, true, false, true, true, true, false, false, 1,
    );
    let r4a =
        parse_apple_proximity_packet(APPLE_COMPANY_ID, &p4a, -55, 0x112233445577, now).unwrap();
    assert_eq!(r4a.model, AirPodsModel::AirPods4Anc);
    assert!(r4a.model.capabilities().supports_anc);
    assert!(r4a.model.capabilities().supports_transparency);
    assert!(r4a.model.capabilities().supports_adaptive);
    assert!(r4a.model.supports_mode(ListeningMode::Adaptive));
    assert!(!r4a.case.lid_open);
}

#[test]
fn ble_handles_flipped_broadcast_side_and_charging_bits() {
    let now = Utc::now();
    // Flipped = true => right pod is primary broadcaster ("curr"), left pod is "other"
    let pkt = build_test_proximity_packet(
        0x1B20, true, 3, 9, 8, true, false, true, true, false, false, true, 2,
    );
    // Verify raw wire bit 5 of byte 5 is cleared when flipped
    assert_eq!(pkt[5] & 0x20, 0);

    let parsed =
        parse_apple_proximity_packet(APPLE_COMPANY_ID, &pkt, -60, 0xABCDEF012345, now).unwrap();
    assert!(parsed.is_flipped);
    assert_eq!(parsed.left.level, Some(30));
    assert_eq!(parsed.right.level, Some(90));
    assert_eq!(parsed.case.level, Some(80));
    assert!(parsed.left.charging);
    assert!(!parsed.right.charging);
    assert!(parsed.case.charging);
    assert!(parsed.left.in_ear);
    assert!(!parsed.right.in_ear);
}

#[test]
fn ble_handles_unavailable_battery_0x0f_and_nested_tlv() {
    let now = Utc::now();
    assert_eq!(decode_battery_nibble(0x0F), None);
    assert_eq!(decode_battery_nibble(0x0B), None);
    assert_eq!(decode_battery_nibble(0x0A), Some(100));
    assert_eq!(decode_battery_nibble(0x00), Some(0));

    // Left pod disconnected (0x0F), case unavailable (0x0F), right pod 70%
    let pkt = build_test_proximity_packet(
        0x1320, false, 0x0F, 7, 0x0F, false, false, false, false, true, false, true, 0,
    );
    // Prepend another Apple Continuity TLV (e.g. Nearby Info type 0x10, len 5)
    let mut wrapped = vec![0x10, 0x05, 0x01, 0x02, 0x03, 0x04, 0x05];
    wrapped.extend_from_slice(&pkt);

    let parsed =
        parse_apple_proximity_packet(APPLE_COMPANY_ID, &wrapped, -50, 0x010203040506, now).unwrap();
    assert_eq!(parsed.model, AirPodsModel::AirPods3);
    assert_eq!(parsed.left.level, None);
    assert_eq!(parsed.right.level, Some(70));
    assert_eq!(parsed.case.level, None);
    // Case is 0x0F and pods are not in case => lid_open should be false
    assert!(!parsed.case.lid_open);
}

#[test]
fn ble_rejects_corrupt_or_non_apple_packets() {
    let now = Utc::now();
    let valid = build_test_proximity_packet(
        0x1920, false, 8, 8, 8, false, false, false, false, false, true, true, 1,
    );

    assert_eq!(
        parse_apple_proximity_packet(0x0006, &valid, -50, 0, now),
        Err(BleParseError::NotApple(0x0006))
    );
    assert_eq!(
        parse_apple_proximity_packet(APPLE_COMPANY_ID, &[0x07, 0x19, 0x01], -50, 0, now),
        Err(BleParseError::TooShort {
            expected: 27,
            actual: 3
        })
    );
    assert_eq!(
        parse_apple_proximity_packet(APPLE_COMPANY_ID, &[0x10, 0x02, 0xAA, 0xBB], -50, 0, now),
        Err(BleParseError::UnsupportedMessageType(0x10))
    );

    let mut bad_len = valid;
    bad_len[1] = 0x40; // claims 64 bytes when only 25 exist
    assert_eq!(
        parse_apple_proximity_packet(APPLE_COMPANY_ID, &bad_len, -50, 0, now),
        Err(BleParseError::LengthMismatch {
            declared: 64,
            available: 25
        })
    );

    let mut bad_mode = valid;
    bad_mode[2] = 0x77;
    assert_eq!(
        parse_apple_proximity_packet(APPLE_COMPANY_ID, &bad_mode, -50, 0, now),
        Err(BleParseError::UnsupportedPairingMode(0x77))
    );
}

// ============================================================================
// 2. AAP Listening Mode Codec Tests
// ============================================================================

#[test]
fn aap_encodes_and_decodes_listening_modes() {
    let cases = [
        (ListeningMode::Off, 0x01u8),
        (ListeningMode::Anc, 0x02u8),
        (ListeningMode::Transparency, 0x03u8),
        (ListeningMode::Adaptive, 0x04u8),
    ];

    for (mode, expected_byte) in cases {
        let frame = encode_listening_mode_frame(mode).unwrap();
        assert_eq!(
            frame,
            [
                0x04,
                0x00,
                0x04,
                0x00,
                0x09,
                0x00,
                0x0D,
                expected_byte,
                0x00,
                0x00,
                0x00
            ]
        );
        let decoded = decode_aap_frame(&frame).unwrap();
        assert_eq!(decoded, AapEvent::ListeningModeChanged(mode));
    }

    assert_eq!(
        encode_listening_mode_frame(ListeningMode::Unknown),
        Err(AapCodecError::UnencodableMode(ListeningMode::Unknown))
    );
    assert_eq!(
        decode_aap_frame(&AAP_HANDSHAKE_PACKET),
        Ok(AapEvent::HandshakeAck)
    );
    assert_eq!(
        decode_aap_frame(&[0x04, 0x00, 0x04, 0x00, 0x09, 0x00, 0x0D, 0x99, 0x00, 0x00, 0x00]),
        Err(AapCodecError::UnknownListeningModeByte(0x99))
    );
    assert_eq!(
        decode_aap_frame(&[0xFF, 0xFF, 0xFF, 0xFF, 0x09, 0x00]),
        Err(AapCodecError::InvalidHeader)
    );
    assert_eq!(
        decode_aap_frame(&[0x04, 0x00]),
        Err(AapCodecError::FrameTooShort(2))
    );
}

// ============================================================================
// 3. Config Persistence & Popup Debounce Tests
// ============================================================================

#[test]
fn config_round_trip_and_sanitization() {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("AirSwitch").join("config.json");

    let created = AppConfig::load_or_create(&cfg_path).unwrap();
    assert!(cfg_path.exists());
    assert_eq!(created.http_port, 17321);
    assert!(!created.launch_at_startup);
    assert_eq!(created.api_token.len(), 32);

    let mut updated = created.clone();
    updated.http_port = 18888;
    updated.hotkey_toggle = "Ctrl+Shift+A".to_string();
    updated.popup_auto_hide_secs = 9;
    updated.save(&cfg_path).unwrap();

    let reloaded = AppConfig::load_or_create(&cfg_path).unwrap();
    assert_eq!(reloaded.http_port, 18888);
    assert_eq!(reloaded.hotkey_toggle, "Ctrl+Shift+A");
    assert_eq!(reloaded.popup_auto_hide_secs, 9);
    assert_eq!(reloaded.api_token, created.api_token);

    let fw = firewall_hint_command(18888);
    assert!(fw.contains("18888"));
    assert!(fw.contains("New-NetFirewallRule"));
}

#[test]
fn popup_debouncer_enforces_rssi_transitions_and_cooldown() {
    let mut debouncer = PopupDebouncer::new();
    let t0 = Utc.with_ymd_and_hms(2026, 12, 29, 13, 0, 0).unwrap();

    let make_reading = |lid_open: bool, counter: u8, rssi: i16, offset_secs: i64| {
        let pkt = build_test_proximity_packet(
            0x1B20, false, 8, 8, 9, false, false, false, false, false, true, lid_open, counter,
        );
        parse_apple_proximity_packet(
            APPLE_COMPANY_ID,
            &pkt,
            rssi,
            0x010203040506,
            t0 + Duration::seconds(offset_secs),
        )
        .unwrap()
    };

    // Disabled -> suppress
    let r_open = make_reading(true, 1, -50, 0);
    assert_eq!(
        debouncer.evaluate(&r_open, false, -75, 20),
        PopupDecision::Suppress {
            reason: "popup_disabled"
        }
    );

    // Weak RSSI -> suppress
    let r_weak = make_reading(true, 1, -88, 1);
    assert_eq!(
        debouncer.evaluate(&r_weak, true, -75, 20),
        PopupDecision::Suppress {
            reason: "rssi_too_weak"
        }
    );

    // First valid lid-open -> Show
    assert_eq!(
        debouncer.evaluate(&make_reading(true, 1, -50, 2), true, -75, 20),
        PopupDecision::Show {
            reason: PopupTriggerReason::LidOpened
        }
    );

    // Duplicate BLE packet while lid stays open -> suppress
    assert_eq!(
        debouncer.evaluate(&make_reading(true, 1, -50, 3), true, -75, 20),
        PopupDecision::Suppress {
            reason: "lid_already_open"
        }
    );

    // Lid closes then reopens within cooldown (20s) -> suppress due to cooldown
    assert_eq!(
        debouncer.evaluate(&make_reading(false, 1, -50, 5), true, -75, 20),
        PopupDecision::Suppress {
            reason: "lid_closed"
        }
    );
    assert_eq!(
        debouncer.evaluate(&make_reading(true, 2, -50, 10), true, -75, 20),
        PopupDecision::Suppress {
            reason: "cooldown_active"
        }
    );

    // After cooldown expires (>20s since t0+2), closing & reopening shows again
    assert_eq!(
        debouncer.evaluate(&make_reading(false, 2, -50, 24), true, -75, 20),
        PopupDecision::Suppress {
            reason: "lid_closed"
        }
    );
    assert_eq!(
        debouncer.evaluate(&make_reading(true, 3, -50, 25), true, -75, 20),
        PopupDecision::Show {
            reason: PopupTriggerReason::LidOpened
        }
    );
}

#[test]
fn hotkey_parser_validates_specs() {
    let a = HotkeySpec::parse("Ctrl+Alt+A").unwrap();
    assert!(a.ctrl && a.alt && !a.shift && !a.win);
    assert_eq!(a.vk, 'A' as u32);

    let f12 = HotkeySpec::parse("Ctrl+Shift+F12").unwrap();
    assert!(f12.ctrl && f12.shift);
    assert_eq!(f12.vk, 0x7B);

    assert_eq!(HotkeySpec::parse(""), Err(HotkeyParseError::Empty));
    assert_eq!(
        HotkeySpec::parse("A"),
        Err(HotkeyParseError::MissingModifier)
    );
    assert_eq!(
        HotkeySpec::parse("Ctrl+Alt"),
        Err(HotkeyParseError::MissingKey)
    );
}

// ============================================================================
// 4. LAN HTTP API Tests (Auth, Status, Release, Connect, Mode Normal & Degraded)
// ============================================================================

async fn read_json(resp: axum::response::Response) -> (StatusCode, Value) {
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json: Value = serde_json::from_slice(&bytes).unwrap();
    (status, json)
}

fn setup_test_service(
    model_id: u16,
    connected: bool,
    host_l2cap_ok: bool,
) -> (tempfile::TempDir, Arc<AppService>, String) {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.json");
    let cfg = AppConfig {
        api_token: "TestSecretToken123456".to_string(),
        ..AppConfig::default()
    };
    cfg.save(&cfg_path).unwrap();

    let bt = Arc::new(MockBluetoothController::with_airpods(
        "My AirPods",
        0x112233445566,
        connected,
    ));
    let aap = Arc::new(MockAapTransport::new(host_l2cap_ok));
    let svc = AppService::new(cfg_path, cfg.clone(), bt, aap);

    let pkt = build_test_proximity_packet(
        model_id, false, 9, 8, 7, false, true, false, true, true, false, true, 1,
    );
    let reading =
        parse_apple_proximity_packet(APPLE_COMPANY_ID, &pkt, -50, 0x112233445566, Utc::now())
            .unwrap();
    svc.set_ble_reading_for_test(reading);
    (dir, svc, cfg.api_token)
}

#[tokio::test]
async fn http_api_enforces_auth_and_serves_status_release_connect() {
    let (_dir, svc, token) = setup_test_service(0x1B20, true, true);
    let app = build_router(svc);

    // 1. Missing token -> 401
    let (status, body) = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "UNAUTHORIZED");

    // 2. Wrong token -> 401
    let (status, _) = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/status?token=wrong")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 3. Valid Bearer token on GET /api/status -> 200
    let (status, body) = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/status")
                    .header("Authorization", format!("Bearer {}", token))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    assert_eq!(body["connected"], true);
    assert_eq!(body["model"], "air_pods4_anc");
    assert_eq!(body["left"]["level"], 90);
    assert_eq!(body["right"]["level"], 80);
    assert_eq!(body["case"]["level"], 70);

    // 4. Query ?token= on GET /api/release -> 200 & disconnects
    let (status, body) = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/api/release?token={}", token))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    assert_eq!(body["action"], "release");
    assert_eq!(body["connected"], false);
    assert!(body["elapsed_ms"].is_u64());

    // 5. POST /api/connect -> 200 & reconnects with audio switch
    let (status, body) = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/connect")
                    .header("Authorization", format!("Bearer {}", token))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    assert_eq!(body["connected"], true);
    assert_eq!(body["audio_switched"], true);
}

#[tokio::test]
async fn http_api_mode_handles_success_and_honest_degradation_branches() {
    // Branch A: AirPods 4 ANC + Host L2CAP ready => 200 OK
    let (_d1, svc_ok, token) = setup_test_service(0x1B20, true, true);
    let app_ok = build_router(svc_ok);
    let (status, body) = read_json(
        app_ok
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/mode?token={}", token))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"mode":"adaptive"}"#))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    assert_eq!(body["mode"], "adaptive");

    // Invalid mode string => 400 BAD_REQUEST
    let (status, body) = read_json(
        app_ok
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/mode?token={}", token))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"mode":"turbo_bass"}"#))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "INVALID_MODE");

    // Branch B: AirPods 3 (no ANC hardware) => 422 MODEL_UNSUPPORTED
    let (_d2, svc_ap3, token3) = setup_test_service(0x1320, true, true);
    let app_ap3 = build_router(svc_ap3);
    let (status, body) = read_json(
        app_ap3
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/mode?token={}", token3))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"mode":"anc"}"#))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "MODEL_UNSUPPORTED");
    assert_eq!(body["supported_by_model"], false);

    // Branch C: AirPods 4 ANC, but Windows host L2CAP unavailable => 501 WINDOWS_L2CAP_UNAVAILABLE (never fakes success)
    let (_d3, svc_degraded, token_d) = setup_test_service(0x1B20, true, false);
    let app_degraded = build_router(svc_degraded);
    let (status, body) = read_json(
        app_degraded
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/mode?token={}", token_d))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"mode":"transparency"}"#))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body["ok"], false);
    assert_eq!(body["code"], "WINDOWS_L2CAP_UNAVAILABLE");
    assert_eq!(body["supported_by_model"], true);
    assert_eq!(body["can_control_on_host"], false);

    // Branch D: AirPods 4 Standard (non-ANC, 0x1920) => 422 MODEL_UNSUPPORTED
    let (_d4, svc_ap4, token4) = setup_test_service(0x1920, true, true);
    let app_ap4 = build_router(svc_ap4);
    let (status, body) = read_json(
        app_ap4
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/mode?token={}", token4))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"mode":"anc"}"#))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "MODEL_UNSUPPORTED");
    assert_eq!(body["supported_by_model"], false);
}

#[test]
fn tray_icon_renders_valid_rgba_for_all_states() {
    let _ = airswitch::ui::tray::render_tray_icon(true, Some(100));
    let _ = airswitch::ui::tray::render_tray_icon(true, Some(30));
    let _ = airswitch::ui::tray::render_tray_icon(true, Some(10));
    let _ = airswitch::ui::tray::render_tray_icon(false, None);
}

#[tokio::test]
async fn http_server_binds_loopback_and_shuts_down_cleanly() {
    use std::io::{Read, Write};

    let (_dir, svc, token) = setup_test_service(0x1B20, true, false);
    let mut handle = airswitch::http_api::start_http_server(svc.clone(), "127.0.0.1", 0)
        .await
        .expect("bind ephemeral loopback port");

    let addr = handle.bound_addr;
    let resp = tokio::task::spawn_blocking(move || {
        let mut stream = std::net::TcpStream::connect(addr).unwrap();
        let req = format!(
            "GET /api/status?token={} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            token
        );
        stream.write_all(req.as_bytes()).unwrap();
        let mut buf = String::new();
        stream.read_to_string(&mut buf).unwrap();
        buf
    })
    .await
    .unwrap();

    assert!(resp.starts_with("HTTP/1.1 200 OK"));
    assert!(resp.contains("\"air_pods4_anc\""));
    assert!(resp.contains("\"ok\":true"));

    handle.stop();
}

#[test]
fn ble_anti_crosstalk_filters_locked_model_and_distant_neighbors() {
    let (_dir, svc, _) = setup_test_service(0x1B20, false, false);
    let now = Utc::now();

    // Lock to AirPods 4 ANC only -> AirPods Pro 2 broadcast must be ignored
    let mut cfg = svc.config();
    cfg.ble_model_filter = "airpods_4_anc".to_string();
    svc.update_config(cfg).unwrap();

    let pro2_pkt = build_test_proximity_packet(
        0x1420, false, 7, 7, 0x0F, false, false, false, true, true, false, false, 1,
    );
    let pro2_reading =
        parse_apple_proximity_packet(APPLE_COMPANY_ID, &pro2_pkt, -55, 0xAA0000000001, now)
            .unwrap();
    assert_eq!(
        svc.handle_ble_reading(pro2_reading),
        PopupDecision::Suppress {
            reason: "model_filtered"
        }
    );
    // Still retains AirPods 4 ANC, never overwritten by Pro 2
    assert_eq!(svc.snapshot().model, Some(AirPodsModel::AirPods4Anc));

    // Switch back to auto -> much weaker neighbor (-72 dBm vs recent -50 dBm) should be ignored
    let mut cfg2 = svc.config();
    cfg2.ble_model_filter = "auto".to_string();
    svc.update_config(cfg2).unwrap();

    let ap4_close = parse_apple_proximity_packet(
        APPLE_COMPANY_ID,
        &build_test_proximity_packet(
            0x1B20, false, 9, 9, 8, false, false, false, false, false, true, true, 2,
        ),
        -48,
        0xAA0000000002,
        now,
    )
    .unwrap();
    svc.handle_ble_reading(ap4_close);

    let distant_pro2 = parse_apple_proximity_packet(
        APPLE_COMPANY_ID,
        &pro2_pkt,
        -68,
        0xAA0000000003,
        now + Duration::seconds(2),
    )
    .unwrap();
    assert_eq!(
        svc.handle_ble_reading(distant_pro2),
        PopupDecision::Suppress {
            reason: "weaker_nearby_device"
        }
    );
    assert_eq!(svc.snapshot().model, Some(AirPodsModel::AirPods4Anc));
}

#[test]
fn windows_pnp_pid_identifies_airpods4_anc_and_blocks_neighbor_airpods3_crosstalk() {
    use airswitch::bluetooth::windows_bt::{
        parse_bthenum_apple_pid, parse_bthenum_instance_mac, resolve_model_from_pnp_pid,
    };

    let pid =
        parse_bthenum_apple_pid("{0000110e-0000-1000-8000-00805f9b34fb}_VID&0001004c_PID&201b")
            .unwrap();
    assert_eq!(pid, 0x201B);
    assert_eq!(
        resolve_model_from_pnp_pid(pid),
        Some(AirPodsModel::AirPods4Anc)
    );
    assert_eq!(
        resolve_model_from_pnp_pid(0x2019),
        Some(AirPodsModel::AirPods4)
    );
    assert_eq!(
        resolve_model_from_pnp_pid(0x2013),
        Some(AirPodsModel::AirPods3)
    );

    let mac = parse_bthenum_instance_mac("8&12345678&0&AABBCCDDEEFF_C00000000").unwrap();
    assert_eq!(mac, 0xAABBCCDDEEFF);

    // Paired device has authoritative PnP hardware_model = AirPods 4 ANC
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.json");
    let cfg = AppConfig::default();
    cfg.save(&cfg_path).unwrap();

    let bt = Arc::new(MockBluetoothController::with_airpods(
        "My AirPods 4",
        0xAABBCCDDEEFF,
        false,
    ));
    bt.devices.lock().unwrap()[0].hardware_model = Some(AirPodsModel::AirPods4Anc);
    let aap = Arc::new(MockAapTransport::new(false));
    let svc = AppService::new(cfg_path, cfg, bt, aap);

    // Immediately identified as AirPods 4 ANC before any BLE packet arrives
    assert_eq!(svc.snapshot().model, Some(AirPodsModel::AirPods4Anc));

    // Neighbor's AirPods 3 BLE broadcast must NOT overwrite model or battery in auto mode
    let ap3_pkt = build_test_proximity_packet(
        0x1320, false, 7, 7, 8, false, false, false, true, true, false, true, 1,
    );
    let ap3_reading =
        parse_apple_proximity_packet(APPLE_COMPANY_ID, &ap3_pkt, -50, 0x111111111111, Utc::now())
            .unwrap();
    assert_eq!(
        svc.handle_ble_reading(ap3_reading),
        PopupDecision::Suppress {
            reason: "pnp_model_mismatch"
        }
    );
    assert_eq!(svc.snapshot().model, Some(AirPodsModel::AirPods4Anc));
    assert_eq!(svc.snapshot().left.level, None);

    // Real AirPods 4 ANC BLE broadcast is accepted normally
    let ap4_anc_pkt = build_test_proximity_packet(
        0x1B20, false, 9, 8, 10, false, false, true, false, false, true, true, 2,
    );
    let ap4_anc_reading = parse_apple_proximity_packet(
        APPLE_COMPANY_ID,
        &ap4_anc_pkt,
        -48,
        0x222222222222,
        Utc::now(),
    )
    .unwrap();
    assert_eq!(
        svc.handle_ble_reading(ap4_anc_reading),
        PopupDecision::Show {
            reason: PopupTriggerReason::LidOpened
        }
    );
    assert_eq!(svc.snapshot().left.level, Some(90));
    assert_eq!(svc.snapshot().right.level, Some(80));
    assert_eq!(svc.snapshot().case.level, Some(100));
}

#[test]
fn service_drops_redundant_ble_ui_events_but_keeps_real_battery_changes() {
    let (_dir, svc, _) = setup_test_service(0x1B20, false, false);
    let mut events = svc.subscribe();
    let now = Utc::now();
    let packet = build_test_proximity_packet(
        0x1B20, false, 8, 8, 8, false, false, false, false, false, false, false, 1,
    );

    let first =
        parse_apple_proximity_packet(APPLE_COMPANY_ID, &packet, -50, 0x112233445566, now).unwrap();
    svc.handle_ble_reading(first);
    let first_revision = svc.ui_revision();
    assert!(first_revision > 0);
    let _ = events.try_recv();

    let duplicate = parse_apple_proximity_packet(
        APPLE_COMPANY_ID,
        &packet,
        -50,
        0x112233445566,
        now + chrono::Duration::seconds(1),
    )
    .unwrap();
    svc.handle_ble_reading(duplicate);
    assert_eq!(svc.ui_revision(), first_revision);
    assert!(events.try_recv().is_err());

    let changed_packet = build_test_proximity_packet(
        0x1B20, false, 7, 8, 8, false, false, false, false, false, false, false, 1,
    );
    let changed = parse_apple_proximity_packet(
        APPLE_COMPANY_ID,
        &changed_packet,
        -50,
        0x112233445566,
        now + chrono::Duration::seconds(2),
    )
    .unwrap();
    svc.handle_ble_reading(changed);
    assert!(svc.ui_revision() > first_revision);
    assert!(events.try_recv().is_ok());
}

#[test]
fn gradual_rssi_changes_are_measured_from_the_last_displayed_value() {
    let svc = setup_test_service(0x1B20, true, false).1;
    let packet = build_test_proximity_packet(
        0x1B20, false, 9, 8, 7, false, true, false, true, true, false, true, 1,
    );
    for (rssi, expected) in [
        (-51, false),
        (-52, false),
        (-53, true),
        (-54, false),
        (-50, true),
        (-126, true),
        (-127, true),
        (-126, true),
        (i16::MIN, true),
        (i16::MAX, true),
    ] {
        let revision = svc.ui_revision();
        let reading = parse_apple_proximity_packet(
            APPLE_COMPANY_ID,
            &packet,
            rssi,
            0x112233445566,
            Utc::now(),
        )
        .unwrap();
        svc.handle_ble_reading(reading);
        assert_eq!(svc.ui_revision() > revision, expected, "RSSI {rssi}");
        assert_eq!(svc.snapshot().rssi, Some(rssi));
    }
}

#[test]
fn popup_is_minimal_and_does_not_disclose_dashboard_data() {
    let (_dir, svc, token) = setup_test_service(0x1B20, true, true);
    let before = serde_json::to_string(&svc.popup_state()).unwrap();
    svc.push_log("WARN", "internal-only");
    let snap = svc.snapshot();
    let full = serde_json::json!({"snapshot": snap, "config": svc.config(), "resetTimer":false});
    let popup = serde_json::to_value(svc.popup_state()).unwrap();
    for field in ["device_name", "connected", "left", "right", "case"] {
        assert_eq!(popup[field], full["snapshot"][field], "{field}");
    }
    assert!(before.len() * 2 < full.to_string().len());
    assert_eq!(before, serde_json::to_string(&svc.popup_state()).unwrap());
    assert!(!before.contains(&token));
    for key in [
        "paired_devices",
        "address",
        "recent_logs",
        "api_token",
        "internal-only",
        "http_port",
    ] {
        assert!(!before.contains(key), "{key}");
    }
    assert!(svc.release().ok);
    let after = svc.popup_state();
    assert!(after.paired && !after.connected);
}

#[test]
fn webview_actions_are_typed_and_restricted_to_the_right_window() {
    for page in [Page::Dashboard, Page::Popup] {
        let html = page.html();
        assert!(html.encode_utf16().count() * 2 < 2 * 1024 * 1024);
        assert!(!html.contains("__MOTION__") && !html.contains("__DEVICES__"));
        assert!(matches!(
            page.parse(r#"{"action":"release"}"#),
            Ok(Action::Release)
        ));
        assert!(page.parse(r#"{"action":"unknown"}"#).is_err());
        assert!(page.parse(r#"{"action":"save_config"}"#).is_err());
    }
    for command in [
        "request_state",
        "regenerate_token",
        "preview_popup",
        "test_http_api",
    ] {
        let json = serde_json::json!({"action":command}).to_string();
        assert!(Page::Dashboard.parse(&json).is_ok());
        assert!(Page::Popup.parse(&json).is_err());
    }
    assert!(Page::Dashboard.parse(r#"{"action":"hide_popup"}"#).is_err());
    assert!(Page::Dashboard
        .parse(r#"{"action":"set_mode","mode":7}"#)
        .is_err());
}

#[test]
fn invalid_or_conflicting_hotkeys_do_not_modify_disk_or_live_settings() {
    let (_dir, svc, _) = setup_test_service(0x1B20, true, false);
    let old = svc.config();
    for shortcut in ["A", "Alt+Ctrl+A"] {
        let mut next = old.clone();
        next.hotkey_release = shortcut.into();
        assert!(svc.update_config(next).is_err());
        assert_eq!(old, svc.config());
        assert_eq!(old, AppConfig::load_or_create(svc.config_path()).unwrap());
    }
}

#[test]
fn partial_preference_edits_reject_invalid_ranges_and_preserve_private_fields() {
    let base = AppConfig::default();
    let edit = |config: Value| {
        let request = serde_json::json!({"action":"save_config","config":config});
        let Action::SaveConfig { config } = Page::Dashboard.parse(&request.to_string()).unwrap()
        else {
            unreachable!()
        };
        config.apply(&base)
    };
    for bad in [
        serde_json::json!({"popup_auto_hide_secs":1}),
        serde_json::json!({"api_token":"ignored"}),
        serde_json::json!({"hotkey_release":false}),
        serde_json::json!({"http_bind_host":"127.0.0.1"}),
        serde_json::json!({"http_port":65536}),
        serde_json::json!({"theme":"invalid"}),
        serde_json::json!({"language":"fr"}),
        serde_json::json!({}),
    ] {
        assert!(edit(bad).is_err());
    }
    let edited = edit(serde_json::json!({"theme":"dark","language":"en"})).unwrap();
    assert_eq!(
        edited,
        AppConfig {
            theme: "dark".into(),
            language: "en".into(),
            ..base
        }
    );
}

#[test]
fn switches_keep_pairing_and_failures_leave_the_controls_retryable() {
    let bt = Arc::new(MockBluetoothController::with_airpods("AirPods", 1, true));
    let svc = AppService::new(
        "unused".into(),
        AppConfig::default(),
        bt.clone(),
        Arc::new(MockAapTransport::new(true)),
    );
    *bt.fail_next_action.lock().unwrap() = Some("mock error".into());
    assert!(!svc.toggle_connection().ok);
    assert!(svc.snapshot().connected);
    assert!(!svc.toggle_connection().connected);
    assert!(svc.release().ok);
    assert!(svc.toggle_connection().connected);
    let snap = svc.snapshot();
    assert_eq!(snap.paired_devices.len(), 1);
    assert!(snap.paired_devices[0].remembered);
    assert!(snap.is_default_audio_output);
}

#[test]
fn repeated_packets_reuse_probe_but_refresh_rechecks_and_switching_clears_old_batteries() {
    use airswitch::aap::transport::{AapTransport, AapTransportError};
    use airswitch::model::AapStatus;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    #[derive(Default)]
    struct Probe {
        ready: AtomicBool,
        count: AtomicUsize,
    }
    impl AapTransport for Probe {
        fn probe_channel(
            &self,
            addr: Option<u64>,
            connected: bool,
            model: Option<AirPodsModel>,
        ) -> AapStatus {
            self.count.fetch_add(1, Ordering::Relaxed);
            MockAapTransport::new(self.ready.load(Ordering::Relaxed))
                .probe_channel(addr, connected, model)
        }
        fn set_listening_mode(
            &self,
            _: Option<u64>,
            _: bool,
            _: Option<AirPodsModel>,
            _: ListeningMode,
        ) -> Result<ListeningMode, AapTransportError> {
            unreachable!()
        }
    }
    let probe = Arc::new(Probe::default());
    let bt = Arc::new(MockBluetoothController::with_airpods("AirPods 4", 1, true));
    let svc = AppService::new(
        "unused".into(),
        AppConfig::default(),
        bt.clone(),
        probe.clone(),
    );
    let packet = build_test_proximity_packet(
        0x1B20, false, 7, 8, 3, false, false, false, false, false, true, true, 1,
    );
    let sample =
        parse_apple_proximity_packet(APPLE_COMPANY_ID, &packet, -45, 1, Utc::now()).unwrap();
    for _ in 0..1000 {
        svc.handle_ble_reading(sample.clone());
    }
    assert_eq!(probe.count.load(Ordering::Relaxed), 2); // startup and BLE identification
    assert!(!svc.snapshot().aap.can_control_on_host);
    probe.ready.store(true, Ordering::Relaxed);
    svc.refresh_bluetooth_state();
    assert!(svc.snapshot().aap.can_control_on_host);
    assert_eq!(svc.popup_state().left.level, Some(70));
    {
        let mut devices = bt.devices.lock().unwrap();
        devices[0].address = 2;
        devices[0].hardware_model = Some(AirPodsModel::AirPods3);
    }
    svc.refresh_bluetooth_state();
    assert!(svc.popup_state().left.level.is_none());
    assert!(!svc.snapshot().aap.can_control_on_host);
    assert!(matches!(
        svc.handle_ble_reading(sample),
        PopupDecision::Suppress {
            reason: "pnp_model_mismatch"
        }
    ));
}

#[test]
#[cfg(windows)]
fn interrupted_config_replacement_keeps_previous_file_and_live_state() {
    use std::os::windows::fs::OpenOptionsExt;
    let (dir, svc, _) = setup_test_service(0x1B20, true, false);
    let mut cfg = svc.config();
    cfg.theme = "dark".into();
    svc.update_config(cfg.clone()).unwrap();
    assert_eq!(cfg, AppConfig::load_or_create(svc.config_path()).unwrap());
    // Allow reading and writing, but deny replacement. A write-in-place fallback
    // would incorrectly succeed here and destroy the last saved preferences.
    let guard = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(svc.config_path())
        .unwrap();
    let next = AppConfig {
        theme: "light".into(),
        ..cfg.clone()
    };
    assert!(svc.update_config(next).is_err());
    drop(guard);
    assert_eq!(cfg, svc.config());
    assert_eq!(cfg, AppConfig::load_or_create(svc.config_path()).unwrap());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn i18n_normalizes_resolves_and_localizes_api_and_models() {
    use airswitch::i18n::{normalize_language_pref, Lang};

    assert_eq!(normalize_language_pref("en"), "en");
    assert_eq!(normalize_language_pref("en-US"), "en");
    assert_eq!(normalize_language_pref("zh"), "zh-CN");
    assert_eq!(normalize_language_pref("zh_CN"), "zh-CN");
    assert_eq!(normalize_language_pref("zh-Hans"), "zh-CN");
    assert_eq!(normalize_language_pref("system"), "system");
    assert_eq!(normalize_language_pref("unknown"), "system");

    assert_eq!(Lang::resolve("en"), Lang::En);
    assert_eq!(Lang::resolve("zh-CN"), Lang::ZhCn);
    assert_eq!(
        AirPodsModel::AirPods4Anc.display_name_for(Lang::En),
        "AirPods 4 (ANC)"
    );
    assert_eq!(
        AirPodsModel::AirPods4Anc.display_name_for(Lang::ZhCn),
        "AirPods 4 (主动降噪版)"
    );
    assert_eq!(
        ListeningMode::Anc.display_name(Lang::En),
        "Noise Cancellation"
    );
    assert_eq!(ListeningMode::Anc.display_name(Lang::ZhCn), "主动降噪");

    // Verify HTTP API error messages follow the service's configured language.
    let (_dir, svc, _) = setup_test_service(0x1B20, true, true);
    let mut cfg = svc.config();
    cfg.language = "en".into();
    svc.update_config(cfg).unwrap();
    let app = build_router(svc.clone());
    let (status, body) = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body["message"]
        .as_str()
        .unwrap()
        .contains("Token verification failed"));
    assert_eq!(svc.popup_state().language, "en");

    let mut cfg_zh = svc.config();
    cfg_zh.language = "zh-CN".into();
    svc.update_config(cfg_zh).unwrap();
    let (status, body) = read_json(
        app.oneshot(
            Request::builder()
                .uri("/api/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body["message"].as_str().unwrap().contains("Token 校验失败"));
    assert_eq!(svc.popup_state().language, "zh-CN");
}
