use thiserror::Error;

use crate::model::ListeningMode;

/// Bluetooth Classic L2CAP Protocol/Service Multiplexer (PSM) used by Apple Accessory Protocol (AAP).
pub const AAP_L2CAP_PSM: u16 = 0x1001;

/// Common 4-byte AAP packet header used for command/control frames.
pub const AAP_HEADER: [u8; 4] = [0x04, 0x00, 0x04, 0x00];

/// AAP opcode for Settings / Control (`0x09 0x00`).
pub const AAP_OPCODE_SETTINGS: [u8; 2] = [0x09, 0x00];

/// AAP sub-command ID for Noise Control / Listening Mode (`0x0D`).
pub const AAP_SETTING_LISTENING_MODE: u8 = 0x0D;

/// AAP opcode for Handshake ACK (`0x01 0x00` response / `0x00 0x00 0x04 0x00 ...` request).
pub const AAP_HANDSHAKE_PACKET: [u8; 16] = [
    0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// AAP packet requesting feature notifications (battery, ear detection, listening mode changes).
pub const AAP_REQUEST_NOTIFICATIONS_PACKET: [u8; 10] = [
    0x04, 0x00, 0x04, 0x00, 0x0F, 0x00, 0xFF, 0xFF, 0xFF, 0xFF,
];

/// AAP packet enabling newer AirPods features (Adaptive Audio / Conversational Awareness telemetry).
pub const AAP_SET_FEATURE_FLAGS_PACKET: [u8; 12] = [
    0x04, 0x00, 0x04, 0x00, 0x4D, 0x00, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00,
];

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AapCodecError {
    #[error("listening mode '{0:?}' cannot be encoded as an AAP command")]
    UnencodableMode(ListeningMode),
    #[error("AAP frame too short: got {0} bytes")]
    FrameTooShort(usize),
    #[error("invalid AAP frame header")]
    InvalidHeader,
    #[error("unknown AAP listening mode byte 0x{0:02X}")]
    UnknownListeningModeByte(u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AapEvent {
    HandshakeAck,
    ListeningModeChanged(ListeningMode),
    UnknownFrame { opcode: u16, payload: Vec<u8> },
}

/// Encode the AAP L2CAP command frame to set AirPods listening mode:
/// `04 00 04 00 09 00 0D [mode] 00 00 00`
///
/// Mode byte mapping:
/// - `0x01` = Off
/// - `0x02` = Active Noise Cancellation (ANC)
/// - `0x03` = Transparency
/// - `0x04` = Adaptive Audio
pub fn encode_listening_mode_frame(mode: ListeningMode) -> Result<[u8; 11], AapCodecError> {
    let mode_byte = match mode {
        ListeningMode::Off => 0x01,
        ListeningMode::Anc => 0x02,
        ListeningMode::Transparency => 0x03,
        ListeningMode::Adaptive => 0x04,
        ListeningMode::Unknown => return Err(AapCodecError::UnencodableMode(mode)),
    };

    Ok([
        AAP_HEADER[0],
        AAP_HEADER[1],
        AAP_HEADER[2],
        AAP_HEADER[3],
        AAP_OPCODE_SETTINGS[0],
        AAP_OPCODE_SETTINGS[1],
        AAP_SETTING_LISTENING_MODE,
        mode_byte,
        0x00,
        0x00,
        0x00,
    ])
}

/// Decode an incoming AAP L2CAP frame into a typed `AapEvent`.
pub fn decode_aap_frame(frame: &[u8]) -> Result<AapEvent, AapCodecError> {
    if frame.len() < 6 {
        return Err(AapCodecError::FrameTooShort(frame.len()));
    }

    // Handshake ACK frames start with `01 00 04 00` (or `00 00 04 00 01 00`)
    if frame[0..4] == [0x01, 0x00, 0x04, 0x00]
        || (frame[0..4] == [0x00, 0x00, 0x04, 0x00] && frame[4..6] == [0x01, 0x00])
    {
        return Ok(AapEvent::HandshakeAck);
    }

    if frame[0..4] != AAP_HEADER {
        return Err(AapCodecError::InvalidHeader);
    }

    let opcode = u16::from_le_bytes([frame[4], frame[5]]);
    if frame[4..6] == AAP_OPCODE_SETTINGS {
        if frame.len() < 8 {
            return Err(AapCodecError::FrameTooShort(frame.len()));
        }
        if frame[6] == AAP_SETTING_LISTENING_MODE {
            let mode = match frame[7] {
                0x01 => ListeningMode::Off,
                0x02 => ListeningMode::Anc,
                0x03 => ListeningMode::Transparency,
                0x04 => ListeningMode::Adaptive,
                other => return Err(AapCodecError::UnknownListeningModeByte(other)),
            };
            return Ok(AapEvent::ListeningModeChanged(mode));
        }
    }

    Ok(AapEvent::UnknownFrame {
        opcode,
        payload: frame[6..].to_vec(),
    })
}

/// Format raw bytes as uppercase space-separated hex (useful for diagnostic logs).
pub fn format_hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{:02X}", b))
        .collect::<Vec<_>>()
        .join(" ")
}
