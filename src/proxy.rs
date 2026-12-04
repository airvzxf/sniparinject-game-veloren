//! The connection between the game and its server.

use crate::wire::{Direction, Frames, HANDSHAKE, Message, Source, Streams, pack, unpack};
use bytes::Bytes;
use network_protocol::{
    ProtocolError, ProtocolEvent, ProtocolMetricCache, ProtocolMetrics, RecvProtocol,
    TcpRecvProtocol,
};
use std::{io, sync::Arc};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, copy},
    net::TcpStream,
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
};

/// What to do with a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Keep,
    /// Send this, serialized, instead of the message.
    Change(Bytes),
    Drop,
}

/// Sends messages that the other side did not send.
#[derive(Clone)]
pub struct Injector {
    to_server: UnboundedSender<Message>,
    to_client: UnboundedSender<Message>,
}

impl Injector {
    /// Returns false when the connection ended.
    #[must_use]
    pub fn send(&self, message: Message) -> bool {
        let side = match message.direction {
            Direction::ToServer => &self.to_server,
            Direction::ToClient => &self.to_client,
        };
        side.send(message).is_ok()
    }
}

/// The proxy's end of the channels of a connection.
pub struct Tap {
    sent: UnboundedSender<Message>,
    to_server: UnboundedReceiver<Message>,
    to_client: UnboundedReceiver<Message>,
}

/// Returns what [`proxy`] needs, the messages that it sends, as they were
/// after the changes, and the way to inject more.
#[must_use]
pub fn tap() -> (Tap, UnboundedReceiver<Message>, Injector) {
    let (sent, messages) = unbounded_channel();
    let (inject_to_server, to_server) = unbounded_channel();
    let (inject_to_client, to_client) = unbounded_channel();
    (
        Tap {
            sent,
            to_server,
            to_client,
        },
        messages,
        Injector {
            to_server: inject_to_server,
            to_client: inject_to_client,
        },
    )
}

/// Connect the game to its server. `edit` decides about every message.
///
/// # Errors
///
/// When the server does not answer or one of the connections breaks.
pub async fn proxy(
    client: TcpStream,
    server: &str,
    tap: Tap,
    edit: impl Fn(&Message) -> Action + Sync,
) -> io::Result<()> {
    let server = TcpStream::connect(server).await?;
    client.set_nodelay(true)?;
    server.set_nodelay(true)?;
    let (client_read, client_write) = client.into_split();
    let (server_read, server_write) = server.into_split();
    let relay = Relay {
        streams: Streams::default(),
        sent: tap.sent,
        edit,
    };
    tokio::try_join!(
        relay.run(
            Direction::ToServer,
            client_read,
            server_write,
            tap.to_server
        ),
        relay.run(
            Direction::ToClient,
            server_read,
            client_write,
            tap.to_client
        ),
    )?;
    Ok(())
}

struct Relay<E> {
    streams: Streams,
    sent: UnboundedSender<Message>,
    edit: E,
}

impl<E: Fn(&Message) -> Action + Sync> Relay<E> {
    async fn run(
        &self,
        direction: Direction,
        mut from: impl AsyncRead + Unpin + Send,
        mut to: impl AsyncWrite + Unpin,
        mut injected: UnboundedReceiver<Message>,
    ) -> io::Result<()> {
        copy(&mut (&mut from).take(HANDSHAKE), &mut to).await?;
        let metrics =
            ProtocolMetrics::new().map_err(|error| io::Error::other(error.to_string()))?;
        let metrics = ProtocolMetricCache::new("proxy", Arc::new(metrics));
        let mut protocol = TcpRecvProtocol::new(Source::new(from), metrics);
        let mut frames = Frames::new(to);
        loop {
            // Both are safe to cancel: they keep what they already read.
            let event = tokio::select! {
                event = protocol.recv() => match event {
                    Ok(event) => self.event(direction, event),
                    Err(ProtocolError::Custom(error))
                        if error.kind() == io::ErrorKind::UnexpectedEof => break,
                    Err(ProtocolError::Custom(error)) => return Err(error),
                    Err(error) => return Err(io::Error::other(format!("{error:?}"))),
                },
                Some(message) = injected.recv() => self.inject(message)?,
            };
            if let Some(event) = event {
                frames.write(event).await?;
            }
        }
        frames.end().await
    }

    /// The event to send instead of this one, if any.
    fn event(&self, direction: Direction, event: ProtocolEvent) -> Option<ProtocolEvent> {
        let (data, sid) = match event {
            ProtocolEvent::OpenStream { sid, promises, .. } => {
                self.streams.open(sid, promises);
                return Some(event);
            }
            ProtocolEvent::Message { data, sid } => (data, sid),
            _ => return Some(event),
        };
        // What the proxy does not understand goes on without changes.
        let keep = |data| Some(ProtocolEvent::Message { data, sid });
        let Some((stream, promises)) = self.streams.by_id(sid) else {
            eprintln!("{direction:?}: a message of an unknown stream");
            return keep(data);
        };
        let plain = match unpack(&data, promises) {
            Ok(plain) => plain,
            Err(error) => {
                eprintln!("{direction:?} {stream:?}: {error}");
                return keep(data);
            }
        };
        let mut message = Message {
            direction,
            stream,
            data: plain,
        };
        let data = match (self.edit)(&message) {
            Action::Keep => data,
            Action::Drop => return None,
            Action::Change(changed) => match pack(&changed, promises) {
                Ok(packed) => {
                    message.data = changed;
                    packed
                }
                Err(error) => {
                    eprintln!("{direction:?} {stream:?}: cannot change a message: {error}");
                    data
                }
            },
        };
        // The game goes on even if nobody reads the messages.
        let _ = self.sent.send(message);
        keep(data)
    }

    fn inject(&self, message: Message) -> io::Result<Option<ProtocolEvent>> {
        let Some((sid, promises)) = self.streams.by_name(message.stream) else {
            eprintln!("{:?} is not open yet: nothing injected", message.stream);
            return Ok(None);
        };
        let data = pack(&message.data, promises)?;
        let _ = self.sent.send(message);
        Ok(Some(ProtocolEvent::Message { data, sid }))
    }
}
