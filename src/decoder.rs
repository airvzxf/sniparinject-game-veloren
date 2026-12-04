//! From the bytes of a TCP connection to the messages of the game.

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use network_protocol::{
    InitProtocol, Pid, Promises, ProtocolError, ProtocolEvent, ProtocolMetricCache,
    ProtocolMetrics, RecvProtocol, Sid, TcpRecvProtocol, TcpSendProtocol, UnreliableDrain,
    UnreliableSink,
};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::{mpsc, watch};

/// The largest message after its decompression.
const MAX_MESSAGE: usize = 64 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    ToServer,
    ToClient,
}

/// The streams of the game, in the order in which the server opens them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    General,
    Ping,
    Register,
    CharacterScreen,
    InGame,
    Terrain,
}

const STREAMS: [Stream; 6] = [
    Stream::General,
    Stream::Ping,
    Stream::Register,
    Stream::CharacterScreen,
    Stream::InGame,
    Stream::Terrain,
];

/// A complete message, decompressed and still serialized.
#[derive(Debug)]
pub struct Message {
    pub direction: Direction,
    pub stream: Stream,
    pub data: Bytes,
}

type Streams = HashMap<Sid, (Stream, Promises)>;

/// Where to write the bytes of a connection, in the order they arrive.
pub struct Tap {
    pub to_server: mpsc::UnboundedSender<BytesMut>,
    pub to_client: mpsc::UnboundedSender<BytesMut>,
}

/// Start to decode a connection.
#[must_use]
pub fn tap() -> (Tap, mpsc::UnboundedReceiver<Message>) {
    let (messages, output) = mpsc::unbounded_channel();
    let (to_server, client_bytes) = mpsc::unbounded_channel();
    let (to_client, server_bytes) = mpsc::unbounded_channel();
    let (opened, streams) = watch::channel(Streams::new());

    let server_messages = messages.clone();
    tokio::spawn(async move {
        if let Err(error) = read_server(server_bytes, &opened, &server_messages).await {
            eprintln!("The messages of the server stopped: {error}");
        }
    });
    tokio::spawn(async move {
        if let Err(error) = read_client(client_bytes, streams, &messages).await {
            eprintln!("The messages of the client stopped: {error}");
        }
    });
    (
        Tap {
            to_server,
            to_client,
        },
        output,
    )
}

async fn read_server(
    bytes: mpsc::UnboundedReceiver<BytesMut>,
    opened: &watch::Sender<Streams>,
    messages: &mpsc::UnboundedSender<Message>,
) -> Result<(), String> {
    let mut protocol = handshake(bytes).await?;
    while let Some(event) = next(&mut protocol).await? {
        match event {
            ProtocolEvent::OpenStream { sid, promises, .. } => {
                let stream = *STREAMS
                    .get(opened.borrow().len())
                    .ok_or("the server opened an unknown stream")?;
                opened.send_modify(|streams| {
                    streams.insert(sid, (stream, promises));
                });
            }
            ProtocolEvent::Message { data, sid } => {
                let found = opened.borrow().get(&sid).copied();
                let found = found.ok_or("a message of a stream that is not open")?;
                let _ = messages.send(message(Direction::ToClient, found, data)?);
            }
            ProtocolEvent::CloseStream { .. } => {}
            ProtocolEvent::Shutdown => break,
        }
    }
    Ok(())
}

async fn read_client(
    bytes: mpsc::UnboundedReceiver<BytesMut>,
    mut streams: watch::Receiver<Streams>,
    messages: &mpsc::UnboundedSender<Message>,
) -> Result<(), String> {
    let mut protocol = handshake(bytes).await?;
    while let Some(event) = next(&mut protocol).await? {
        match event {
            ProtocolEvent::Message { data, sid } => {
                // The other task may not have read yet that this stream opened.
                let Ok(found) = streams
                    .wait_for(|streams| streams.contains_key(&sid))
                    .await
                    .map(|streams| streams[&sid])
                else {
                    break;
                };
                let _ = messages.send(message(Direction::ToServer, found, data)?);
            }
            ProtocolEvent::OpenStream { .. } => {
                return Err("the client opened an unknown stream".to_owned());
            }
            ProtocolEvent::CloseStream { .. } => {}
            ProtocolEvent::Shutdown => break,
        }
    }
    Ok(())
}

fn message(
    direction: Direction,
    (stream, promises): (Stream, Promises),
    data: Bytes,
) -> Result<Message, String> {
    let data = if promises.contains(Promises::COMPRESSED) {
        let mut plain = Vec::with_capacity(data.len() * 2);
        lz_fear::raw::decompress_raw(&data, &[], &mut plain, MAX_MESSAGE)
            .map_err(|error| format!("cannot decompress a message: {error}"))?;
        plain.into()
    } else {
        data
    };
    Ok(Message {
        direction,
        stream,
        data,
    })
}

/// Read the handshake with the code of the game, which checks the version.
async fn handshake(
    bytes: mpsc::UnboundedReceiver<BytesMut>,
) -> Result<TcpRecvProtocol<Source>, String> {
    let metrics = ProtocolMetrics::new().map_err(|error| error.to_string())?;
    let metrics = ProtocolMetricCache::new("tap", Arc::new(metrics));
    let mut protocol = (
        TcpSendProtocol::new(Nowhere, metrics.clone()),
        TcpRecvProtocol::new(Source(bytes), metrics),
    );
    protocol
        .initialize(false, Pid::new(), 0)
        .await
        .map_err(|error| format!("wrong handshake: {error:?}"))?;
    Ok(protocol.1)
}

/// The next event, or nothing when the connection ends.
async fn next(protocol: &mut TcpRecvProtocol<Source>) -> Result<Option<ProtocolEvent>, String> {
    match protocol.recv().await {
        Ok(event) => Ok(Some(event)),
        Err(ProtocolError::Custom(Closed)) => Ok(None),
        Err(error) => Err(format!("{error:?}")),
    }
}

#[derive(Debug)]
struct Closed;

/// The bytes that the decoder reads.
struct Source(mpsc::UnboundedReceiver<BytesMut>);

#[async_trait]
impl UnreliableSink for Source {
    type CustomErr = Closed;
    type DataFormat = BytesMut;

    async fn recv(&mut self) -> Result<BytesMut, ProtocolError<Closed>> {
        self.0.recv().await.ok_or(ProtocolError::Custom(Closed))
    }
}

/// The decoder only listens: its answers to the handshake go nowhere.
struct Nowhere;

#[async_trait]
impl UnreliableDrain for Nowhere {
    type CustomErr = Closed;
    type DataFormat = BytesMut;

    async fn send(&mut self, _: BytesMut) -> Result<(), ProtocolError<Closed>> {
        Ok(())
    }
}
