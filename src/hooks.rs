//! What the program adds to the proxy of sniparinject: filters that change,
//! drop and inject messages, and hooks that print them.

use crate::{
    bot::Bot,
    chat::Chat,
    edit::Rules,
    messages::Messages,
    packet::{HEAD, from_message, to_message},
    wire::{Action, Direction, Message},
};
use common::comp::Body;
use sniparinject::{
    Event, Filter, Packet, Verdict,
    inject::Side,
    proxy::{Hook, Injector, Payload, Seen},
};
use std::{
    sync::{Arc, PoisonError, RwLock},
    time::Instant,
};

/// The rules of the chat, which the orders of the user change.
pub type SharedRules = Arc<RwLock<Rules>>;
/// What the bot hunts while it plays. Empty is everything; `None` is rest.
pub type Hunt = Arc<RwLock<Option<Vec<Body>>>>;

/// Send a message with the injector of a proxy.
///
/// # Errors
///
/// When the message has no packet, or the proxy has stopped.
pub fn inject(injector: &Injector, message: &Message) -> Result<(), String> {
    let side = match message.direction {
        Direction::ToServer => Side::Node,
        Direction::ToClient => Side::Host,
    };
    injector.send(side, Payload::Raw(from_message(message)?))
}

/// The message of a packet that the proxy parsed.
fn message(packet: &Packet, data: &[u8]) -> Option<Message> {
    to_message(packet.from_host, packet.id, data.get(HEAD..)?)
}

fn verdict(action: Action, message: &Message) -> Verdict {
    match action {
        Action::Keep => Verdict::Forward,
        Action::Drop => Verdict::Drop,
        Action::Change(data) => {
            let changed = Message {
                data,
                ..message.clone()
            };
            from_message(&changed).map_or_else(
                |error| {
                    report(message, &error);
                    Verdict::Forward
                },
                Verdict::Replace,
            )
        }
    }
}

fn report(message: &Message, error: &str) {
    eprintln!("{:?} {:?}: {error}", message.direction, message.stream);
}

/// Changes and drops the messages of the chat with the rules.
pub struct ChatRules(pub SharedRules);

impl Filter for ChatRules {
    fn filter(&mut self, packet: &Packet, data: &[u8], _seen: &Seen) -> Verdict {
        let Some(message) = message(packet, data) else {
            return Verdict::Forward;
        };
        let rules = self.0.read().unwrap_or_else(PoisonError::into_inner);
        match rules.apply(&message) {
            Ok(action) => verdict(action, &message),
            Err(error) => {
                report(&message, &error);
                Verdict::Forward
            }
        }
    }
}

/// Follows the game of the newest connection and plays when the user orders
/// it.
pub struct Player {
    bot: Bot,
    connection: u64,
    hunt: Hunt,
    injector: Injector,
}

impl Player {
    #[must_use]
    pub fn new(hunt: Hunt, injector: Injector) -> Self {
        Self {
            bot: Bot::default(),
            connection: 0,
            hunt,
            injector,
        }
    }
}

impl Filter for Player {
    fn filter(&mut self, packet: &Packet, data: &[u8], seen: &Seen) -> Verdict {
        let Some(message) = message(packet, data) else {
            return Verdict::Forward;
        };
        if seen.connection != self.connection {
            self.connection = seen.connection;
            self.bot = Bot::default();
        }
        let hunt = self.hunt.read().unwrap_or_else(PoisonError::into_inner);
        match self.bot.play(&message, hunt.as_deref(), Instant::now()) {
            Ok(turn) => {
                for message in &turn.inject {
                    if let Err(error) = inject(&self.injector, message) {
                        report(message, &error);
                    }
                }
                verdict(turn.action, &message)
            }
            Err(error) => {
                report(&message, &error);
                Verdict::Forward
            }
        }
    }
}

/// What a printer does with each line.
pub type Lines = Box<dyn FnMut(String) + Send>;

/// Prints the lines of the chat that reach the game or the server.
pub struct ChatLines {
    chat: Chat,
    connection: u64,
    lines: Lines,
}

impl ChatLines {
    #[must_use]
    pub fn new(lines: Lines) -> Self {
        Self {
            chat: Chat::default(),
            connection: 0,
            lines,
        }
    }
}

impl Hook for ChatLines {
    fn on_event(&mut self, event: &Event, seen: &Seen) {
        let Some((message, new)) = sent(event, seen, &mut self.connection) else {
            return;
        };
        if new {
            self.chat = Chat::default();
        }
        match self.chat.read(&message) {
            Ok(Some(line)) => (self.lines)(line),
            Ok(None) => {}
            Err(error) => report(&message, &error),
        }
    }
}

/// Prints every message that reaches the game or the server.
pub struct MessageLines {
    messages: Messages,
    connection: u64,
    /// The longest line.
    limit: usize,
    lines: Lines,
}

impl MessageLines {
    #[must_use]
    pub fn new(limit: usize, lines: Lines) -> Self {
        Self {
            messages: Messages::default(),
            connection: 0,
            limit,
            lines,
        }
    }
}

impl Hook for MessageLines {
    fn on_event(&mut self, event: &Event, seen: &Seen) {
        let Some((message, new)) = sent(event, seen, &mut self.connection) else {
            return;
        };
        if new {
            self.messages = Messages::default();
        }
        match self.messages.read(&message) {
            Ok(decoded) => (self.lines)(decoded.line(self.limit)),
            Err(error) => report(&message, &error),
        }
    }
}

/// The message of an event that the proxy sent on, of the newest connection,
/// and whether that connection is new.
fn sent(event: &Event, seen: &Seen, connection: &mut u64) -> Option<(Message, bool)> {
    let Event::Packet(packet) = event else {
        return None;
    };
    if seen.dropped || seen.connection < *connection {
        return None;
    }
    let message = to_message(packet.from_host, packet.id, &packet.data)?;
    let new = seen.connection != *connection;
    *connection = seen.connection;
    Some((message, new))
}
