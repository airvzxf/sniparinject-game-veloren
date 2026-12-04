//! Every message of the game.
//!
//! The items travel as the name of their file, so these messages need the
//! assets of the game.

use crate::wire::{Direction, Message, Stream};
use bincode::{
    config::legacy,
    serde::{decode_from_slice, encode_to_vec},
};
use bytes::Bytes;
use common_net::msg::{ClientMsg, ServerMsg, ServerRegisterAnswer};
use serde::{Serialize, de::DeserializeOwned};
use std::fmt::{self, Write};

#[derive(Debug)]
pub enum GameMessage {
    Client(ClientMsg),
    Server(ServerMsg),
}

/// Reads the messages of a connection, in their order.
#[derive(Default)]
pub struct Messages {
    client: ClientStep,
    server: ServerStep,
}

/// The next message of the client in the register stream.
#[derive(Default)]
enum ClientStep {
    #[default]
    Type,
    Register,
}

/// The next message of the server in the register stream.
#[derive(Default)]
enum ServerStep {
    #[default]
    Info,
    Answer,
    Init,
}

impl Messages {
    /// # Errors
    ///
    /// When the message does not have the format of the pinned game version.
    pub fn read(&mut self, message: &Message) -> Result<GameMessage, String> {
        let data = &message.data;
        Ok(match message.direction {
            Direction::ToServer => GameMessage::Client(match message.stream {
                Stream::Ping => ClientMsg::Ping(decode(data)?),
                Stream::Register => match self.client {
                    ClientStep::Type => {
                        self.client = ClientStep::Register;
                        ClientMsg::Type(decode(data)?)
                    }
                    ClientStep::Register => ClientMsg::Register(decode(data)?),
                },
                _ => ClientMsg::General(decode(data)?),
            }),
            Direction::ToClient => GameMessage::Server(match message.stream {
                Stream::Ping => ServerMsg::Ping(decode(data)?),
                Stream::Register => match self.server {
                    ServerStep::Info => {
                        self.server = ServerStep::Answer;
                        ServerMsg::Info(decode(data)?)
                    }
                    ServerStep::Answer => {
                        let answer: ServerRegisterAnswer = decode(data)?;
                        if answer.is_ok() {
                            self.server = ServerStep::Init;
                        }
                        ServerMsg::RegisterAnswer(answer)
                    }
                    ServerStep::Init => ServerMsg::Init(decode(data)?),
                },
                _ => ServerMsg::General(decode(data)?),
            }),
        })
    }
}

impl GameMessage {
    /// The message in one line, cut after `limit` bytes.
    #[must_use]
    pub fn line(&self, limit: usize) -> String {
        let mut line = Line {
            text: String::new(),
            limit,
        };
        let written = match self {
            Self::Client(message) => write!(line, "-> {message:?}"),
            Self::Server(message) => write!(line, "<- {message:?}"),
        };
        if written.is_err() {
            line.text.push('…');
        }
        line.text
    }
}

/// Stops the writer at the limit: the map of the world has many megabytes.
struct Line {
    text: String,
    limit: usize,
}

impl Write for Line {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let room = self.limit.saturating_sub(self.text.len());
        if text.len() <= room {
            self.text.push_str(text);
            return Ok(());
        }
        self.text.push_str(&text[..text.floor_char_boundary(room)]);
        Err(fmt::Error)
    }
}

/// Read a serialized message of the game.
///
/// # Errors
///
/// When the data does not have the format of `M`.
pub fn decode<M: DeserializeOwned>(data: &[u8]) -> Result<M, String> {
    match decode_from_slice(data, legacy()) {
        Ok((message, size)) if size == data.len() => Ok(message),
        Ok((_, size)) => Err(format!("a message uses {size} of its {} bytes", data.len())),
        Err(error) => Err(format!("cannot read a message: {error}")),
    }
}

/// Serialize a message of the game, to change or inject it.
///
/// # Panics
///
/// Never: every message of the game serializes.
#[must_use]
pub fn encode<M: Serialize>(message: &M) -> Bytes {
    encode_to_vec(message, legacy())
        .expect("a message of the game serializes")
        .into()
}
