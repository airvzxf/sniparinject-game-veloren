//! The two halves of the bridge around the proxy of sniparinject:
//!
//! ```text
//! game → client half → proxy → server half → server
//! ```
//!
//! Each half reads the frames of the game, or of the server, joins them into
//! messages, decompresses them and sends them to the proxy as packets. The
//! packets that come back from the proxy become frames again, compressed when
//! their stream asks for it.

use crate::{
    packet::{self, HEAD, from_event, to_event},
    wire::{self, Direction, Frames, Source, Streams},
};
use network_protocol::{
    ProtocolError, ProtocolMetricCache, ProtocolMetrics, RecvProtocol, TcpRecvProtocol,
};
use std::{io, sync::Arc};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

/// The largest packet: a message of the world map has many megabytes.
const MAX_PACKET: usize = 64 << 20;

/// Accept the game at `listen` and connect it to the proxy at `proxy`.
///
/// # Errors
///
/// When `listen` can not be used.
pub async fn client(listen: &str, proxy: &str) -> io::Result<()> {
    serve(listen, proxy, Direction::ToServer).await
}

/// Accept the proxy at `listen` and connect it to the server at `server`.
///
/// # Errors
///
/// When `listen` can not be used.
pub async fn server(listen: &str, server: &str) -> io::Result<()> {
    serve(listen, server, Direction::ToClient).await
}

/// `frames` is the direction of the frames that the half reads: from the
/// game to the server, or from the server to the game.
async fn serve(listen: &str, to: &str, frames: Direction) -> io::Result<()> {
    let listener = TcpListener::bind(listen).await?;
    let to: Arc<str> = to.into();
    loop {
        let (accepted, address) = listener.accept().await?;
        let to = Arc::clone(&to);
        tokio::spawn(async move {
            let result = async {
                let connected = TcpStream::connect(&*to).await?;
                match frames {
                    Direction::ToServer => half(accepted, connected, frames).await,
                    Direction::ToClient => half(connected, accepted, frames).await,
                }
            };
            if let Err(error) = result.await {
                eprintln!("Bridge {frames:?} {address}: {error}");
            }
        });
    }
}

/// Carry one connection between the side of the frames and the proxy.
async fn half(frames: TcpStream, proxy: TcpStream, direction: Direction) -> io::Result<()> {
    frames.set_nodelay(true)?;
    proxy.set_nodelay(true)?;
    let (frames_read, frames_write) = frames.into_split();
    let (proxy_read, proxy_write) = proxy.into_split();
    let streams = Streams::default();
    let from_host = direction == Direction::ToServer;
    tokio::try_join!(
        to_packets(frames_read, proxy_write, direction, &streams),
        to_frames(proxy_read, frames_write, from_host, &streams),
    )?;
    Ok(())
}

async fn to_packets(
    mut from: impl AsyncRead + Unpin + Send,
    mut to: impl AsyncWrite + Unpin,
    direction: Direction,
    streams: &Streams,
) -> io::Result<()> {
    // Each side waits for a part of the handshake of the other one before it
    // sends the rest, so every part goes on as soon as it arrives.
    let mut handshake = vec![0; wire::HANDSHAKE];
    let mut left = handshake.as_mut_slice();
    while !left.is_empty() {
        let read = from.read(left).await?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        to.write_all(&packet::packet(packet::HANDSHAKE, &left[..read]))
            .await?;
        left = &mut left[read..];
    }
    let metrics = ProtocolMetrics::new().map_err(|error| io::Error::other(error.to_string()))?;
    let metrics = ProtocolMetricCache::new("bridge", Arc::new(metrics));
    let mut protocol = TcpRecvProtocol::new(Source::new(from), metrics);
    loop {
        let event = match protocol.recv().await {
            Ok(event) => event,
            Err(ProtocolError::Custom(error)) if error.kind() == io::ErrorKind::UnexpectedEof => {
                break;
            }
            Err(ProtocolError::Custom(error)) => return Err(error),
            Err(error) => return Err(io::Error::other(format!("{error:?}"))),
        };
        let packet = from_event(event, direction, streams).map_err(io::Error::other)?;
        to.write_all(&packet).await?;
    }
    to.shutdown().await
}

/// `from_host` is the side of the packets: the server sent them.
async fn to_frames(
    mut from: impl AsyncRead + Unpin,
    to: impl AsyncWrite + Unpin,
    from_host: bool,
    streams: &Streams,
) -> io::Result<()> {
    let mut frames = Frames::new(to);
    loop {
        let mut head = [0; HEAD];
        match from.read_exact(&mut head).await {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
            read => read?,
        };
        let [id @ .., _, _, _, _] = head;
        let [_, _, length @ ..] = head;
        let id = u16::from_le_bytes(id);
        let length = u32::from_le_bytes(length) as usize;
        if !(HEAD..=MAX_PACKET).contains(&length) {
            return Err(io::Error::other(format!(
                "the packet 0x{id:04x} has a length of {length} bytes"
            )));
        }
        let mut body = vec![0; length - HEAD];
        from.read_exact(&mut body).await?;
        if id == packet::HANDSHAKE {
            frames.raw(&body).await?;
        } else {
            let event = to_event(from_host, id, &body, streams).map_err(io::Error::other)?;
            frames.write(event).await?;
        }
    }
    frames.end().await
}
