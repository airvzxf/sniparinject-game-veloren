//! From the bytes of a TCP connection to the messages of the game, and back.

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use lz_fear::raw::{U32Table, compress2, decompress_raw};
use network_protocol::{
    _internal::OTFrame, Promises, ProtocolError, ProtocolEvent, Sid, UnreliableSink,
};
use std::{
    io,
    sync::{Mutex, MutexGuard, PoisonError},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The bytes that each side sends before its first frame.
pub(crate) const HANDSHAKE: usize = 20 + 33;

/// The largest message after its decompression.
const MAX_MESSAGE: usize = 64 << 20;

/// The most bytes of a message that the game puts in a frame.
const FRAME: usize = 1400;

/// The bytes to ask for in every read.
const READ: usize = 1 << 16;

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

pub(crate) const STREAMS: [Stream; 6] = [
    Stream::General,
    Stream::Ping,
    Stream::Register,
    Stream::CharacterScreen,
    Stream::InGame,
    Stream::Terrain,
];

/// What to do with a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Keep,
    /// Send this, serialized, instead of the message.
    Change(Bytes),
    Drop,
}

/// A complete message, decompressed and still serialized.
#[derive(Clone, Debug)]
pub struct Message {
    pub direction: Direction,
    pub stream: Stream,
    pub data: Bytes,
}

/// The streams that the server opened, in order.
#[derive(Default)]
pub(crate) struct Streams(Mutex<Vec<(Sid, Promises)>>);

impl Streams {
    pub(crate) fn open(&self, sid: Sid, promises: Promises) {
        self.lock().push((sid, promises));
    }

    pub(crate) fn by_id(&self, sid: Sid) -> Option<(Stream, Promises)> {
        let streams = self.lock();
        let index = streams.iter().position(|(open, _)| *open == sid)?;
        Some((*STREAMS.get(index)?, streams[index].1))
    }

    pub(crate) fn by_name(&self, stream: Stream) -> Option<(Sid, Promises)> {
        self.lock().get(stream as usize).copied()
    }

    fn lock(&self) -> MutexGuard<'_, Vec<(Sid, Promises)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) fn unpack(data: &Bytes, promises: Promises) -> Result<Bytes, String> {
    if !promises.contains(Promises::COMPRESSED) {
        return Ok(data.clone());
    }
    let mut plain = Vec::with_capacity(data.len() * 2);
    decompress_raw(data, &[], &mut plain, MAX_MESSAGE)
        .map_err(|error| format!("cannot decompress a message: {error}"))?;
    Ok(plain.into())
}

pub(crate) fn pack(data: &Bytes, promises: Promises) -> io::Result<Bytes> {
    if !promises.contains(Promises::COMPRESSED) {
        return Ok(data.clone());
    }
    let mut packed = Vec::with_capacity(data.len() / 4 + 10);
    compress2(data, 0, &mut U32Table::default(), &mut packed)?;
    Ok(packed.into())
}

/// The bytes that the code of the game reads. Its end is `UnexpectedEof`.
pub(crate) struct Source<R> {
    from: R,
    buffer: BytesMut,
}

impl<R> Source<R> {
    pub(crate) fn new(from: R) -> Self {
        Self {
            from,
            buffer: BytesMut::new(),
        }
    }
}

#[async_trait]
impl<R: AsyncRead + Unpin + Send> UnreliableSink for Source<R> {
    type CustomErr = io::Error;
    type DataFormat = BytesMut;

    async fn recv(&mut self) -> Result<BytesMut, ProtocolError<io::Error>> {
        self.buffer.reserve(READ);
        match self.from.read_buf(&mut self.buffer).await {
            Ok(0) => Err(ProtocolError::Custom(io::ErrorKind::UnexpectedEof.into())),
            Ok(_) => Ok(self.buffer.split()),
            Err(error) => Err(ProtocolError::Custom(error)),
        }
    }
}

/// Writes the frames of one direction.
pub(crate) struct Frames<W> {
    to: W,
    buffer: BytesMut,
    /// The proxy adds and removes messages, so the bridge numbers all of them
    /// again.
    next: u64,
}

impl<W: AsyncWrite + Unpin> Frames<W> {
    pub(crate) fn new(to: W) -> Self {
        Self {
            to,
            buffer: BytesMut::new(),
            next: 0,
        }
    }

    pub(crate) async fn write(&mut self, event: ProtocolEvent) -> io::Result<()> {
        match event {
            ProtocolEvent::Shutdown => self.frame(OTFrame::Shutdown),
            ProtocolEvent::OpenStream {
                sid,
                prio,
                promises,
                guaranteed_bandwidth,
            } => self.frame(OTFrame::OpenStream {
                sid,
                prio,
                promises,
                guaranteed_bandwidth,
            }),
            ProtocolEvent::CloseStream { sid } => self.frame(OTFrame::CloseStream { sid }),
            ProtocolEvent::Message { mut data, sid } => {
                let mid = self.next;
                self.next += 1;
                let length = data.len() as u64;
                self.frame(OTFrame::DataHeader { mid, sid, length });
                while !data.is_empty() {
                    let data = data.split_to(data.len().min(FRAME));
                    self.frame(OTFrame::Data { mid, data });
                }
            }
        }
        self.to.write_all(&self.buffer.split()).await
    }

    /// Write bytes that are not a frame, such as the handshake.
    pub(crate) async fn raw(&mut self, data: &[u8]) -> io::Result<()> {
        self.to.write_all(data).await
    }

    pub(crate) async fn end(&mut self) -> io::Result<()> {
        self.to.shutdown().await
    }

    fn frame(&mut self, frame: OTFrame) {
        frame.write_bytes(&mut self.buffer);
    }
}
