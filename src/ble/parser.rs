use chrono::{DateTime, Utc};
use thiserror::Error;

use crate::model::{AirPodsModel, BleProximityReading, CaseBattery, PodBattery};

/// Bluetooth SIG Company Identifier for Apple Inc.
pub const APPLE_COMPANY_ID: u16 = 0x004C;

/// Apple Continuity Proximity Pairing / Status message type (`0x07`).
pub const PROXIMITY_PAIRING_TYPE: u8 = 0x07;

/// Standard remaining payload length for Apple Proximity Pairing packets (`0x19` = 25 bytes).
/// Total manufacturer data length is at least `2 + 25 = 27` bytes.
pub const PROXIMITY_PAIRING_MIN_LEN: usize = 27;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum BleParseError {
    #[error("manufacturer company ID 0x{0:04X} is not Apple (0x004C)")]
    NotApple(u16),
    #[error("payload too short: expected at least {expected} bytes, got {actual}")]
    TooShort { expected: usize, actual: usize },
    #[error("unsupported Continuity message type 0x{0:02X} (expected 0x07)")]
    UnsupportedMessageType(u8),
    #[error("declared payload length {declared} exceeds available bytes {available}")]
    LengthMismatch { declared: usize, available: usize },
    #[error("unsupported pairing mode byte 0x{0:02X}")]
    UnsupportedPairingMode(u8),
}

/// Parse an Apple Manufacturer Specific Data (`0x004C`) Proximity Pairing (`0x07`) packet.
///
/// # Canonical Byte & Bit Layout (Apple Continuity `0x07`, 27 bytes)
///
/// | Offset | Field | Encoding / Notes |
/// |--------|-------|------------------|
/// | `0` | Message Type | Must be `0x07` (Proximity Pairing / Status) |
/// | `1` | Remaining Length | Typically `0x19` (25 bytes; total `>= 27` bytes) |
/// | `2` | Pairing Mode | `0x01` = Paired status broadcast, `0x00` = Pairing mode |
/// | `3..=4` | Model ID | **Big-endian** wire order `[hi, lo]`: AirPods 3 = `[0x13, 0x20]` (`0x1320`), AirPods 4 = `[0x19, 0x20]` (`0x1920`), AirPods 4 ANC = `[0x1B, 0x20]` (`0x1B20`). (Little-endian `u16` equivalent is `0x2013` / `0x2019` / `0x201B`.) |
/// | `5` | Status / UTP flags | Bit 5 (`0x20`): `1` = Left pod is broadcasting (`curr` = Left, `is_flipped = false`); `0` = Right pod is broadcasting (`curr` = Right, `is_flipped = true`). Bit 1 (`0x02`) = `curr` in ear; Bit 3 (`0x08`) = `other` in ear; Bit 2 (`0x04`) = both in case; Bit 4 (`0x10`) = one in case; Bit 6 (`0x40`) = `curr` in case. |
/// | `6` | Pod Battery Nibbles | Low nibble (`& 0x0F`) = `curr` pod battery (`0..=10` -> `0..=100%`, `0x0F` = unavailable). High nibble (`>> 4`) = `other` pod battery (`0..=10` -> `0..=100%`, `0x0F` = unavailable). Mapped to Left/Right using `is_flipped`. |
/// | `7` | Case Battery & Charging | Low nibble (`& 0x0F`) = case battery (`0..=10` -> `0..=100%`, `0x0F` = unavailable). High nibble flags: `0x10` = `curr` charging, `0x20` = `other` charging, `0x40` = case charging. Mapped to Left/Right using `is_flipped`. |
/// | `8` | Lid State & Counter | Bits `0..=2` (`& 0x07`) = rolling lid open/close counter (`0..=7`). Bit 3 (`0x08`): `0` = lid open, `1` = lid closed. Lid is treated as open only when `(data[8] & 0x08) == 0` and the case is actively reporting (either case battery is present or at least one pod is in case). |
/// | `9` | Device Color | Color identifier byte (e.g. `0x00` White). |
/// | `10..27` | Encrypted Payload | Apple encrypted status & telemetry bytes. |
pub fn parse_apple_proximity_packet(
    company_id: u16,
    data: &[u8],
    rssi: i16,
    ble_address: u64,
    observed_at: DateTime<Utc>,
) -> Result<BleProximityReading, BleParseError> {
    if company_id != APPLE_COMPANY_ID {
        return Err(BleParseError::NotApple(company_id));
    }
    if data.len() < 2 {
        return Err(BleParseError::TooShort {
            expected: PROXIMITY_PAIRING_MIN_LEN,
            actual: data.len(),
        });
    }

    // Apple advertisements can sometimes pack multiple Continuity TLVs inside one 0x004C payload.
    // Scan for the 0x07 Proximity Pairing TLV cleanly.
    let slice = find_proximity_tlv(data)?;

    if slice.len() < PROXIMITY_PAIRING_MIN_LEN {
        return Err(BleParseError::TooShort {
            expected: PROXIMITY_PAIRING_MIN_LEN,
            actual: slice.len(),
        });
    }

    let declared_len = slice[1] as usize;
    let available = slice.len().saturating_sub(2);
    if declared_len < 25 || declared_len > available {
        return Err(BleParseError::LengthMismatch {
            declared: declared_len,
            available,
        });
    }

    let pairing_mode = slice[2];
    if pairing_mode != 0x01 && pairing_mode != 0x00 {
        return Err(BleParseError::UnsupportedPairingMode(pairing_mode));
    }

    // Big-endian wire representation (e.g. [0x13, 0x20] -> 0x1320 for AirPods 3)
    let model_id = u16::from_be_bytes([slice[3], slice[4]]);
    let model = AirPodsModel::from_model_id(model_id);

    let utp = slice[5];
    // Bit 5 (0x20): 1 => Left pod is the primary broadcaster ("curr"), 0 => Right pod is ("flipped").
    let is_left_broadcasting = (utp & 0x20) != 0;
    let is_flipped = !is_left_broadcasting;

    let curr_in_ear = (utp & 0x02) != 0;
    let other_in_ear = (utp & 0x08) != 0;
    let both_in_case = (utp & 0x04) != 0;
    let one_in_case = (utp & 0x10) != 0;
    let curr_in_case = both_in_case || (utp & 0x40) != 0;
    let other_in_case = both_in_case || (one_in_case && !curr_in_case);

    // Byte 6: pod batteries (low nibble = curr, high nibble = other)
    let curr_batt = decode_battery_nibble(slice[6] & 0x0F);
    let other_batt = decode_battery_nibble((slice[6] >> 4) & 0x0F);

    // Byte 7: case battery (low nibble) + charging flags (high nibble)
    let case_batt = decode_battery_nibble(slice[7] & 0x0F);
    let curr_charging = (slice[7] & 0x10) != 0;
    let other_charging = (slice[7] & 0x20) != 0;
    let case_charging = (slice[7] & 0x40) != 0;

    let (left, right) = if !is_flipped {
        (
            PodBattery {
                level: curr_batt,
                charging: curr_charging,
                in_ear: curr_in_ear,
                in_case: curr_in_case,
            },
            PodBattery {
                level: other_batt,
                charging: other_charging,
                in_ear: other_in_ear,
                in_case: other_in_case,
            },
        )
    } else {
        (
            PodBattery {
                level: other_batt,
                charging: other_charging,
                in_ear: other_in_ear,
                in_case: other_in_case,
            },
            PodBattery {
                level: curr_batt,
                charging: curr_charging,
                in_ear: curr_in_ear,
                in_case: curr_in_case,
            },
        )
    };

    // Byte 8: Lid status byte. Bit 3 (0x08) == 0 means lid open; bits 0..=2 are the rolling counter.
    let lid_byte = slice[8];
    let lid_open_counter = lid_byte & 0x07;
    let lid_bit_open = (lid_byte & 0x08) == 0;
    // When both pods are out of the case and case battery is unavailable (0x0F),
    // the case is not actively reporting an open lid.
    let lid_open = lid_bit_open && (case_batt.is_some() || both_in_case || one_in_case);

    let color_byte = slice[9];

    Ok(BleProximityReading {
        model,
        model_id_hex: format!("0x{:04X}", model_id),
        left,
        right,
        case: CaseBattery {
            level: case_batt,
            charging: case_charging,
            lid_open,
            lid_open_counter,
        },
        is_flipped,
        both_in_case,
        rssi,
        ble_address,
        color_byte,
        observed_at,
    })
}

fn find_proximity_tlv(data: &[u8]) -> Result<&[u8], BleParseError> {
    if data[0] == PROXIMITY_PAIRING_TYPE {
        return Ok(data);
    }

    // Walk nested Continuity TLV records `[type, len, payload...]`
    let mut offset = 0usize;
    while offset + 2 <= data.len() {
        let msg_type = data[offset];
        let len = data[offset + 1] as usize;
        if msg_type == PROXIMITY_PAIRING_TYPE {
            return Ok(&data[offset..]);
        }
        let next = offset.saturating_add(2).saturating_add(len);
        if next <= offset || next > data.len() {
            break;
        }
        offset = next;
    }

    Err(BleParseError::UnsupportedMessageType(data[0]))
}

/// Convert a 4-bit Apple battery nibble to percentage (`0..=100`).
/// - `0..=10` maps to `0..=100` (10% steps; `10` = 100%).
/// - `0x0F` means unavailable / disconnected / unknown -> `None`.
/// - Any reserved nibble (`11..=14`) is treated conservatively as `None`.
pub fn decode_battery_nibble(nibble: u8) -> Option<u8> {
    match nibble & 0x0F {
        0..=10 => Some((nibble & 0x0F) * 10),
        _ => None,
    }
}

/// Helper to build a valid 27-byte Apple Proximity Pairing packet (useful for testing & UI preview).
#[allow(clippy::too_many_arguments)]
pub fn build_test_proximity_packet(
    model_id: u16,
    is_flipped: bool,
    left_batt_nibble: u8,
    right_batt_nibble: u8,
    case_batt_nibble: u8,
    left_charging: bool,
    right_charging: bool,
    case_charging: bool,
    left_in_ear: bool,
    right_in_ear: bool,
    both_in_case: bool,
    lid_open: bool,
    lid_counter: u8,
) -> [u8; 27] {
    let mut pkt = [0u8; 27];
    pkt[0] = PROXIMITY_PAIRING_TYPE;
    pkt[1] = 0x19;
    pkt[2] = 0x01;
    let model_bytes = model_id.to_be_bytes();
    pkt[3] = model_bytes[0];
    pkt[4] = model_bytes[1];

    let (curr_in_ear, other_in_ear, curr_batt, other_batt, curr_chg, other_chg) = if !is_flipped {
        (
            left_in_ear,
            right_in_ear,
            left_batt_nibble & 0x0F,
            right_batt_nibble & 0x0F,
            left_charging,
            right_charging,
        )
    } else {
        (
            right_in_ear,
            left_in_ear,
            right_batt_nibble & 0x0F,
            left_batt_nibble & 0x0F,
            right_charging,
            left_charging,
        )
    };

    let mut utp = 0u8;
    if !is_flipped {
        utp |= 0x20;
    }
    if curr_in_ear {
        utp |= 0x02;
    }
    if other_in_ear {
        utp |= 0x08;
    }
    if both_in_case {
        utp |= 0x04 | 0x40;
    }
    pkt[5] = utp;

    pkt[6] = (other_batt << 4) | curr_batt;

    let mut byte7 = case_batt_nibble & 0x0F;
    if curr_chg {
        byte7 |= 0x10;
    }
    if other_chg {
        byte7 |= 0x20;
    }
    if case_charging {
        byte7 |= 0x40;
    }
    pkt[7] = byte7;

    let mut lid_byte = lid_counter & 0x07;
    if !lid_open {
        lid_byte |= 0x08;
    }
    pkt[8] = lid_byte;
    pkt[9] = 0x00;

    pkt
}
