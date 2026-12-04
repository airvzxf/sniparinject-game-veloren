//! The chat of the game.

use crate::decoder::{Direction, Message, Stream};
use bincode::{config::legacy, serde::decode_from_slice, serde::encode_to_vec};
use common::{
    comp::{ChatMsg, ChatType, Content},
    uid::Uid,
};
use common_net::msg::{ClientGeneral, PlayerListUpdate, ServerGeneral};
use serde::{Serialize, de::DeserializeOwned};
use std::collections::HashMap;

/// The bytes at the start of a message that tell its variant.
const TAG: usize = 4;

/// Follows the players, to write their names next to what they say.
pub struct Chat {
    names: HashMap<Uid, String>,
    said: Vec<u8>,
    command: Vec<u8>,
    heard: Vec<u8>,
    players: Vec<u8>,
}

impl Default for Chat {
    fn default() -> Self {
        let text = || Content::Plain(String::new());
        Self {
            names: HashMap::new(),
            said: tag(&ClientGeneral::ChatMsg(text())),
            command: tag(&ClientGeneral::Command(String::new(), Vec::new())),
            heard: tag(&ServerGeneral::ChatMsg(ChatType::Meta.into_msg(text()))),
            players: tag(&ServerGeneral::PlayerListUpdate(PlayerListUpdate::Remove(
                Uid(std::num::NonZeroU64::MIN),
            ))),
        }
    }
}

impl Chat {
    /// The line of the chat in this message, if it has one.
    ///
    /// # Errors
    ///
    /// When the message does not have the format of the pinned game version.
    pub fn read(&mut self, message: &Message) -> Result<Option<String>, String> {
        if message.stream != Stream::General {
            return Ok(None);
        }
        // Other messages can need the assets of the game: do not decode them.
        let Some(tag) = message.data.get(..TAG) else {
            return Err("a message without its variant".to_owned());
        };
        match message.direction {
            Direction::ToServer if tag == self.said || tag == self.command => {
                Ok(match decode(&message.data)? {
                    ClientGeneral::ChatMsg(content) => Some(format!("-> {}", text(&content))),
                    ClientGeneral::Command(name, arguments) => {
                        Some(format!("-> /{name} {}", arguments.join(" ")))
                    }
                    _ => None,
                })
            }
            Direction::ToClient if tag == self.heard || tag == self.players => {
                Ok(match decode(&message.data)? {
                    ServerGeneral::ChatMsg(chat) => Some(format!("<- {}", self.line(&chat))),
                    ServerGeneral::PlayerListUpdate(update) => {
                        self.update(update);
                        None
                    }
                    _ => None,
                })
            }
            _ => Ok(None),
        }
    }

    fn update(&mut self, update: PlayerListUpdate) {
        match update {
            PlayerListUpdate::Init(players) => {
                self.names = players
                    .into_iter()
                    .map(|(uid, player)| (uid, player.player_alias))
                    .collect();
            }
            PlayerListUpdate::Add(uid, player) => {
                self.names.insert(uid, player.player_alias);
            }
            PlayerListUpdate::Alias(uid, alias) => {
                self.names.insert(uid, alias);
            }
            // Keep the name of who leaves: the chat still tells it.
            _ => {}
        }
    }

    fn line(&self, chat: &ChatMsg) -> String {
        let kind = match &chat.chat_type {
            ChatType::Online(_) => "online",
            ChatType::Offline(_) => "offline",
            ChatType::CommandInfo => "info",
            ChatType::CommandError => "error",
            ChatType::Kill(..) => "kill",
            ChatType::GroupMeta(_) | ChatType::Group(..) => "group",
            ChatType::FactionMeta(_) | ChatType::Faction(..) => "faction",
            ChatType::Tell(..) | ChatType::NpcTell(..) => "tell",
            ChatType::Say(_) | ChatType::NpcSay(_) => "say",
            ChatType::Region(_) => "region",
            ChatType::World(_) => "world",
            ChatType::Npc(_) => "npc",
            ChatType::Meta => "meta",
        };
        let who = match &chat.chat_type {
            ChatType::Online(uid) | ChatType::Offline(uid) | ChatType::Kill(_, uid) => Some(*uid),
            _ => chat.uid(),
        };
        let who = who.map_or_else(String::new, |uid| match self.names.get(&uid) {
            Some(name) => format!(" {name}"),
            None => format!(" #{}", uid.0),
        });
        format!("[{kind}]{who}: {}", text(chat.content()))
    }
}

/// The game translates some texts: those show their key and arguments.
fn text(content: &Content) -> String {
    content
        .as_plain()
        .map_or_else(|| format!("{content:?}"), str::to_owned)
}

fn tag<M: Serialize>(message: &M) -> Vec<u8> {
    let mut bytes = encode_to_vec(message, legacy()).expect("a message of the game serializes");
    bytes.truncate(TAG);
    bytes
}

fn decode<M: DeserializeOwned>(data: &[u8]) -> Result<M, String> {
    match decode_from_slice(data, legacy()) {
        Ok((message, size)) if size == data.len() => Ok(message),
        Ok((_, size)) => Err(format!("a message uses {size} of its {} bytes", data.len())),
        Err(error) => Err(format!("cannot read a message: {error}")),
    }
}
