//! Change, drop and inject the chat.

use crate::{
    chat::Tags,
    messages::{decode, encode},
    proxy::Action,
    wire::{Direction, Message, Stream},
};
use bytes::Bytes;
use common::comp::{ChatType, Content};
use common_net::msg::{ClientGeneral, ServerGeneral};

/// An order of the user, in one line of text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Order {
    /// `say TEXT`: the server gets it as if the player wrote it.
    Say(String),
    /// `show TEXT`: the game gets it as if the server sent it.
    Show(String),
    /// `drop TEXT`: the chat messages with this text do not arrive.
    Drop(String),
    /// `change OLD => NEW`: in the chat messages of both sides.
    Change(String, String),
    /// `hunt SPECIES...`: the bot plays. Without species, it hunts all of them.
    Hunt(Vec<String>),
    /// `rest`: the player plays again.
    Rest,
}

impl Order {
    /// # Errors
    ///
    /// When the line is not an order.
    pub fn parse(line: &str) -> Result<Self, String> {
        let (name, text) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        let text = text.trim();
        let order = match name {
            "hunt" => Some(Self::Hunt(
                text.split_whitespace().map(str::to_owned).collect(),
            )),
            "rest" if text.is_empty() => Some(Self::Rest),
            _ if text.is_empty() => None,
            "say" => Some(Self::Say(text.to_owned())),
            "show" => Some(Self::Show(text.to_owned())),
            "drop" => Some(Self::Drop(text.to_owned())),
            "change" => text
                .split_once("=>")
                .map(|(old, new)| (old.trim(), new.trim()))
                .filter(|(old, _)| !old.is_empty())
                .map(|(old, new)| Self::Change(old.to_owned(), new.to_owned())),
            _ => None,
        };
        order.ok_or_else(|| {
            "Orders: say TEXT | show TEXT | drop TEXT | change OLD => NEW | hunt [SPECIES...] | rest"
                .to_owned()
        })
    }
}

/// What the player says, or the command when it starts with `/`.
#[must_use]
pub fn say(text: &str) -> Message {
    let message = match text.strip_prefix('/') {
        Some(command) => {
            let mut words = command.split_whitespace().map(str::to_owned);
            ClientGeneral::Command(words.next().unwrap_or_default(), words.collect())
        }
        None => ClientGeneral::ChatMsg(Content::Plain(text.to_owned())),
    };
    Message {
        direction: Direction::ToServer,
        stream: Stream::General,
        data: encode(&message),
    }
}

/// A line in the chat of the game that the server did not send.
#[must_use]
pub fn show(text: &str) -> Message {
    let chat = ChatType::Meta.into_msg(Content::Plain(text.to_owned()));
    Message {
        direction: Direction::ToClient,
        stream: Stream::General,
        data: encode(&ServerGeneral::ChatMsg(chat)),
    }
}

/// The changes to the chat, in the order in which they apply.
#[derive(Default)]
pub struct Rules {
    tags: Tags,
    rules: Vec<(String, Option<String>)>,
}

impl Rules {
    /// Without a new text, the messages with the old one do not arrive.
    pub fn add(&mut self, old: String, new: Option<String>) {
        self.rules.push((old, new));
    }

    /// # Errors
    ///
    /// When the message does not have the format of the pinned game version.
    pub fn apply(&self, message: &Message) -> Result<Action, String> {
        if self.rules.is_empty() || !self.tags.is_chat(message) {
            return Ok(Action::Keep);
        }
        Ok(match message.direction {
            Direction::ToServer => match decode(&message.data)? {
                ClientGeneral::ChatMsg(content) => {
                    self.action(&content, |content| encode(&ClientGeneral::ChatMsg(content)))
                }
                _ => Action::Keep,
            },
            Direction::ToClient => match decode(&message.data)? {
                ServerGeneral::ChatMsg(mut chat) => {
                    self.action(&chat.content().clone(), |content| {
                        chat.set_content(content);
                        encode(&ServerGeneral::ChatMsg(chat))
                    })
                }
                _ => Action::Keep,
            },
        })
    }

    fn action(&self, content: &Content, build: impl FnOnce(Content) -> Bytes) -> Action {
        // The game translates the other texts, so they are not here.
        let Some(original) = content.as_plain() else {
            return Action::Keep;
        };
        let mut text = original.to_owned();
        for (old, new) in &self.rules {
            match new {
                _ if !text.contains(old) => {}
                Some(new) => text = text.replace(old, new),
                None => return Action::Drop,
            }
        }
        if text == original {
            Action::Keep
        } else {
            Action::Change(build(Content::Plain(text)))
        }
    }
}
