//! The packets that sniparinject reads: each message of the game and each
//! event of the connection is `id | length | body`, as `src/settings.yml`
//! describes them.
//!
//! The id takes two bytes, little endian: the high byte is the stream of the
//! message and the low byte its variant, the number that starts the
//! serialized enum. The length takes four bytes, little endian, and counts the
//! whole packet. The body is the rest of the message, decompressed. The
//! register stream does not send one enum, so its id is `0x0200` and its body
//! is the whole message.

use crate::wire::{Direction, Message, STREAMS, Stream, Streams, pack, unpack};
use network_protocol::{Promises, ProtocolEvent, Sid};

/// The bytes of the id and the length.
pub const HEAD: usize = 6;

/// A part of the bytes that each side sends before its first frame.
pub const HANDSHAKE: u16 = 0xff00;
/// `sid: u64 | prio: u8 | promises: u8 | guaranteed bandwidth: u64`.
pub const OPEN_STREAM: u16 = 0xff01;
/// `sid: u64`.
pub const CLOSE_STREAM: u16 = 0xff02;
pub const SHUTDOWN: u16 = 0xff03;

/// A packet with this id and body.
///
/// # Panics
///
/// When the packet does not fit in four gigabytes.
#[must_use]
pub fn packet(id: u16, body: &[u8]) -> Vec<u8> {
    let length = u32::try_from(HEAD + body.len()).expect("a packet fits in four gigabytes");
    let mut packet = Vec::with_capacity(HEAD + body.len());
    packet.extend(id.to_le_bytes());
    packet.extend(length.to_le_bytes());
    packet.extend(body);
    packet
}

/// The packet of a message.
///
/// # Errors
///
/// When the message does not start with the variant of an enum, or the
/// variant does not fit in one byte.
pub fn from_message(message: &Message) -> Result<Vec<u8>, String> {
    let stream = (message.stream as u16) << 8;
    if message.stream == Stream::Register {
        return Ok(packet(stream, &message.data));
    }
    let Some((variant, body)) = message.data.split_first_chunk() else {
        return Err(format!(
            "{:?}: a message without its variant",
            message.stream
        ));
    };
    let variant = u32::from_le_bytes(*variant);
    let Ok(variant) = u8::try_from(variant) else {
        return Err(format!(
            "{:?}: the variant {variant} does not fit in the id of a packet",
            message.stream
        ));
    };
    Ok(packet(stream | u16::from(variant), body))
}

/// The message of a packet, or `None` for an event of the connection.
#[must_use]
pub fn to_message(from_host: bool, id: u16, body: &[u8]) -> Option<Message> {
    let stream = *STREAMS.get(usize::from(id >> 8))?;
    let data = if stream == Stream::Register {
        body.to_vec()
    } else {
        [&u32::from(id & 0xff).to_le_bytes(), body].concat()
    };
    Some(Message {
        direction: if from_host {
            Direction::ToClient
        } else {
            Direction::ToServer
        },
        stream,
        data: data.into(),
    })
}

/// The packet of an event that the bridge read from the game or the server.
pub(crate) fn from_event(
    event: ProtocolEvent,
    direction: Direction,
    streams: &Streams,
) -> Result<Vec<u8>, String> {
    Ok(match event {
        ProtocolEvent::OpenStream {
            sid,
            prio,
            promises,
            guaranteed_bandwidth,
        } => {
            streams.open(sid, promises);
            let mut body = sid.get_u64().to_le_bytes().to_vec();
            body.extend([prio, promises.bits()]);
            body.extend(guaranteed_bandwidth.to_le_bytes());
            packet(OPEN_STREAM, &body)
        }
        ProtocolEvent::CloseStream { sid } => packet(CLOSE_STREAM, &sid.get_u64().to_le_bytes()),
        ProtocolEvent::Shutdown => packet(SHUTDOWN, &[]),
        ProtocolEvent::Message { data, sid } => {
            let Some((stream, promises)) = streams.by_id(sid) else {
                return Err(format!(
                    "{direction:?}: a message of the unknown stream {sid:?}"
                ));
            };
            from_message(&Message {
                direction,
                stream,
                data: unpack(&data, promises)?,
            })?
        }
    })
}

/// The event of a packet that the bridge sends to the game or the server.
pub(crate) fn to_event(
    from_host: bool,
    id: u16,
    body: &[u8],
    streams: &Streams,
) -> Result<ProtocolEvent, String> {
    let sid = |body: &[u8]| {
        let sid = body.first_chunk().ok_or("a stream without its id")?;
        Ok::<_, String>(Sid::new(u64::from_le_bytes(*sid)))
    };
    match id {
        OPEN_STREAM => {
            let [_, _, _, _, _, _, _, _, prio, promises, bandwidth @ ..] = body else {
                return Err(format!("an open stream of {} bytes", body.len()));
            };
            let bandwidth = bandwidth
                .try_into()
                .map_err(|_| format!("an open stream of {} bytes", body.len()))?;
            let (sid, promises) = (sid(body)?, Promises::from_bits_truncate(*promises));
            streams.open(sid, promises);
            Ok(ProtocolEvent::OpenStream {
                sid,
                prio: *prio,
                promises,
                guaranteed_bandwidth: u64::from_le_bytes(bandwidth),
            })
        }
        CLOSE_STREAM => Ok(ProtocolEvent::CloseStream { sid: sid(body)? }),
        SHUTDOWN => Ok(ProtocolEvent::Shutdown),
        _ => {
            let message = to_message(from_host, id, body)
                .ok_or_else(|| format!("the packet 0x{id:04x} is not a message"))?;
            let Some((sid, promises)) = streams.by_name(message.stream) else {
                return Err(format!("{:?} is not open yet", message.stream));
            };
            let data = pack(&message.data, promises).map_err(|error| error.to_string())?;
            Ok(ProtocolEvent::Message { data, sid })
        }
    }
}
