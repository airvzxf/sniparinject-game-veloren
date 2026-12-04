//! A bot that hunts the creatures near the player.
//!
//! The game usually moves the character and tells the server where it is.
//! While the bot hunts, the server moves it instead, with the inputs of the
//! bot, and the game shows the result.

use crate::{
    messages::{GameMessage, Messages, decode, encode},
    proxy::Action,
    wire::{Direction, Message, Stream},
};
use common::{
    comp::{
        Alignment, Body, ControlAction, ControlEvent, ControllerInputs, Health, InputKind,
        InventoryEvent, Pos,
    },
    uid::Uid,
    util::Dir,
};
use common_net::msg::{
    ClientGeneral, ClientMsg, EcsCompPacket, ServerGeneral, ServerInit, ServerMsg,
    ecs_packet::EcsCompPhantom,
};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    num::NonZeroU64,
    time::{Duration, Instant},
};
use vek::{Vec2, Vec3};

/// The farthest creature to hunt, in blocks.
const SIGHT: f32 = 80.0;

/// The distance between the two bodies to attack.
const REACH: f32 = 1.5;

/// Creatures with more health than this many times the player's are too strong.
const STRONG: f32 = 2.0;

/// The distance to pick up an item. The server accepts a bit more.
const PICK_UP: f32 = 4.0;

/// Without getting closer or hurting the target: jump, and then forget it.
const JUMP: Duration = Duration::from_secs(1);
const FORGET: Duration = Duration::from_secs(14);

/// In between, it goes around: to one side, straight again, and then to the
/// other side for longer. Seconds without progress, and radians to turn.
const DETOURS: [(f32, f32, f32); 2] = [(2.5, 5.0, 1.6), (7.0, 12.0, -1.6)];

/// How long the bot holds the jump: the server ignores a shorter one.
const HOLD: Duration = Duration::from_millis(200);

/// Without prey, the bot walks. Every `STEP`, if it did not walk this many
/// blocks, it jumps and turns this many radians.
const STEP: Duration = Duration::from_secs(3);
const WALKED: f32 = 5.0;
const TURN: f32 = 2.0;

/// What to do with a message, and the messages to send to the server.
#[derive(Debug)]
pub struct Turn {
    pub action: Action,
    pub inject: Vec<Message>,
}

#[derive(Default)]
struct Creature {
    position: Option<Vec3<f32>>,
    body: Option<Body>,
    health: Option<Health>,
    alignment: Option<Alignment>,
    /// An item on the ground that the bot did not try to pick up yet.
    loot: bool,
}

impl Creature {
    fn set(&mut self, component: EcsCompPacket) {
        match component {
            EcsCompPacket::Pos(Pos(position)) => self.position = Some(position),
            EcsCompPacket::Body(body) => self.body = Some(body),
            EcsCompPacket::Health(health) => self.health = Some(health),
            EcsCompPacket::Alignment(alignment) => self.alignment = Some(alignment),
            EcsCompPacket::PickupItem(_) => self.loot = true,
            _ => {}
        }
    }

    fn radius(&self) -> f32 {
        self.body.as_ref().map_or(0.5, Body::max_radius)
    }
}

/// The creature that the bot hunts.
struct Target {
    uid: Uid,
    /// The lowest distance plus health, and when it got there.
    best: f32,
    since: Instant,
    attacking: bool,
}

/// The search for something to hunt.
struct Walk {
    heading: Vec2<f32>,
    from: Vec3<f32>,
    since: Instant,
}

#[derive(Default)]
pub struct Bot {
    messages: Messages,
    player: Option<Uid>,
    creatures: HashMap<Uid, Creature>,
    hunting: bool,
    target: Option<Target>,
    walk: Option<Walk>,
    /// The creatures that it could not reach.
    forgotten: HashSet<Uid>,
    revived: Option<Instant>,
    /// When the last jump started, and if the bot still holds it.
    jumped: Option<Instant>,
    jumping: bool,
}

/// The same format as `CompSyncPackage`: the game does not export the type of
/// its updates.
#[derive(Deserialize)]
struct Updates(Vec<(NonZeroU64, Update)>);

#[derive(Deserialize)]
enum Update {
    Inserted(EcsCompPacket),
    Modified(EcsCompPacket),
    Removed(#[expect(dead_code, reason = "only its size matters")] EcsCompPhantom),
}

impl Bot {
    /// Learn from a message and, when `hunt`, play instead of the player.
    ///
    /// # Errors
    ///
    /// When the message does not have the format of the pinned game version.
    pub fn play(&mut self, message: &Message, hunt: bool, now: Instant) -> Result<Turn, String> {
        let mut turn = Turn {
            action: Action::Keep,
            inject: Vec::new(),
        };
        // The terrain is large and the bot does not use it.
        if matches!(message.stream, Stream::Terrain | Stream::Ping) {
            return Ok(turn);
        }
        match self.messages.read(message)? {
            GameMessage::Server(message) => self.learn(message)?,
            GameMessage::Client(ClientMsg::General(message)) => match message {
                ClientGeneral::PlayerPhysics { pos, .. } if !self.hunting => {
                    if let Some(player) = self.player {
                        self.creatures.entry(player).or_default().position = Some(pos.0);
                    }
                }
                // The game sends it all the time, so it is the clock of the bot.
                ClientGeneral::ControllerInputs(mut inputs) => {
                    let mut send = Vec::new();
                    if hunt != self.hunting {
                        self.hunting = hunt;
                        self.release(&mut send);
                        self.forgotten.clear();
                        send.push(ClientGeneral::RequestPlayerPhysics {
                            server_authoritative: hunt,
                        });
                    }
                    self.land(&mut send, now);
                    if hunt {
                        self.hunt(&mut inputs, &mut send, now);
                        turn.action =
                            Action::Change(encode(&ClientGeneral::ControllerInputs(inputs)));
                    }
                    turn.inject = send.iter().map(to_server).collect();
                }
                _ => {}
            },
            GameMessage::Client(_) => {}
        }
        Ok(turn)
    }

    fn learn(&mut self, message: ServerMsg) -> Result<(), String> {
        let message = match message {
            ServerMsg::Init(init) => {
                let ServerInit::GameSync { entity_package, .. } = *init;
                self.player = Some(entity_package.uid);
                return Ok(());
            }
            ServerMsg::General(message) => message,
            _ => return Ok(()),
        };
        match message {
            ServerGeneral::SetPlayerEntity(uid) => self.player = Some(uid),
            ServerGeneral::CreateEntity(package) => {
                let creature = self.creatures.entry(package.uid).or_default();
                package
                    .comps
                    .into_iter()
                    .for_each(|component| creature.set(component));
            }
            ServerGeneral::DeleteEntity(uid) => {
                self.creatures.remove(&uid);
            }
            ServerGeneral::EntitySync(package) => {
                for uid in package.deleted_entities {
                    self.creatures.remove(&uid);
                }
            }
            ServerGeneral::CompSync(package, _) => {
                let Updates(updates) = decode(&encode(&package))?;
                for (uid, update) in updates {
                    if let Update::Inserted(component) | Update::Modified(component) = update {
                        self.creatures.entry(Uid(uid)).or_default().set(component);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The inputs of this moment, and the other messages that they need.
    fn hunt(&mut self, inputs: &mut ControllerInputs, send: &mut Vec<ClientGeneral>, now: Instant) {
        inputs.move_dir = Vec2::zero();
        let Some(player) = self.player.and_then(|uid| self.creatures.get(&uid)) else {
            return;
        };
        let (Some(position), Some(health)) = (player.position, &player.health) else {
            return;
        };
        if health.is_dead || health.has_consumed_death_protection() {
            let event = if health.is_dead {
                ControlEvent::Respawn
            } else {
                ControlEvent::GiveUp
            };
            if self.revived.is_none_or(|last| now - last > JUMP) {
                self.revived = Some(now);
                send.push(ClientGeneral::ControlEvent(event));
            }
            self.release(send);
            return;
        }
        let strong = health.maximum() * STRONG;
        let radius = player.radius();
        self.pick_up(position, send);
        if self
            .target
            .as_ref()
            .is_none_or(|target| self.prey(target.uid, position, strong).is_none())
        {
            self.release(send);
            self.target = self.nearest(position, strong).map(|uid| Target {
                uid,
                best: f32::INFINITY,
                since: now,
                attacking: false,
            });
            if let Some(target) = &self.target {
                eprintln!("Hunting {}", self.name(target.uid));
            }
        }
        let Some(uid) = self.target.as_ref().map(|target| target.uid) else {
            self.search(position, inputs, send, now);
            return;
        };
        let (Some(distance), Some(prey)) =
            (self.prey(uid, position, strong), self.creatures.get(&uid))
        else {
            return;
        };
        let left = distance + prey.health.as_ref().map_or(0.0, Health::current);
        let way = prey.position.unwrap_or(position) - position;
        let near = way.xy().magnitude() < REACH + radius + prey.radius();
        let Some(target) = &mut self.target else {
            return;
        };
        if left < target.best - 0.5 {
            target.best = left;
            target.since = now;
        }
        if now - target.since > FORGET {
            self.forgotten.insert(uid);
            self.release(send);
            return;
        }
        if let Some(look) = Dir::from_unnormalized(way) {
            inputs.look_dir = look;
        }
        if near != target.attacking {
            target.attacking = near;
            send.push(ClientGeneral::ControlAction(if near {
                start(InputKind::Primary, Some(uid))
            } else {
                cancel(InputKind::Primary)
            }));
        }
        if !near {
            let stuck = now - target.since;
            inputs.move_dir = way.xy().try_normalized().unwrap_or_default();
            if let Some(turn) = detour(stuck) {
                inputs.move_dir.rotate_z(turn);
            } else if stuck > JUMP {
                self.jump(send, now);
            }
        }
    }

    fn search(
        &mut self,
        position: Vec3<f32>,
        inputs: &mut ControllerInputs,
        send: &mut Vec<ClientGeneral>,
        now: Instant,
    ) {
        let mut stuck = false;
        let walk = self.walk.get_or_insert(Walk {
            heading: Vec2::unit_y(),
            from: position,
            since: now,
        });
        if now - walk.since > STEP {
            if walk.from.distance(position) < WALKED {
                walk.heading.rotate_z(TURN);
                stuck = true;
            }
            walk.from = position;
            walk.since = now;
        }
        inputs.move_dir = walk.heading;
        if let Some(look) = Dir::from_unnormalized(walk.heading.into()) {
            inputs.look_dir = look;
        }
        if stuck {
            self.jump(send, now);
        }
    }

    fn jump(&mut self, send: &mut Vec<ClientGeneral>, now: Instant) {
        if self.jumped.is_none_or(|last| now - last > JUMP) {
            self.jumped = Some(now);
            self.jumping = true;
            send.push(ClientGeneral::ControlAction(start(InputKind::Jump, None)));
        }
    }

    fn land(&mut self, send: &mut Vec<ClientGeneral>, now: Instant) {
        if self.jumping && self.jumped.is_none_or(|last| now - last > HOLD) {
            self.jumping = false;
            send.push(ClientGeneral::ControlAction(cancel(InputKind::Jump)));
        }
    }

    fn pick_up(&mut self, from: Vec3<f32>, send: &mut Vec<ClientGeneral>) {
        for (uid, item) in &mut self.creatures {
            let near = item.position.is_some_and(|at| at.distance(from) < PICK_UP);
            if item.loot && near {
                item.loot = false;
                send.push(ClientGeneral::ControlEvent(ControlEvent::InventoryEvent(
                    InventoryEvent::Pickup(*uid),
                )));
            }
        }
    }

    /// Stop the attack and forget the target.
    fn release(&mut self, send: &mut Vec<ClientGeneral>) {
        if self.target.take().is_some_and(|target| target.attacking) {
            send.push(ClientGeneral::ControlAction(cancel(InputKind::Primary)));
        }
    }

    fn nearest(&self, from: Vec3<f32>, strong: f32) -> Option<Uid> {
        self.creatures
            .keys()
            .filter_map(|uid| Some((*uid, self.prey(*uid, from, strong)?)))
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(uid, _)| uid)
    }

    /// The distance to a creature, if it is one to hunt.
    fn prey(&self, uid: Uid, from: Vec3<f32>, strong: f32) -> Option<f32> {
        let creature = self.creatures.get(&uid)?;
        let health = creature.health.as_ref()?;
        let distance = creature.position?.distance(from);
        let hunt = Some(uid) != self.player
            && !self.forgotten.contains(&uid)
            && matches!(creature.alignment, Some(Alignment::Wild | Alignment::Enemy))
            && !health.is_dead
            && health.maximum() <= strong
            && distance < SIGHT;
        hunt.then_some(distance)
    }

    fn name(&self, uid: Uid) -> String {
        let body = self.creatures.get(&uid).and_then(|found| found.body);
        body.map_or_else(|| uid.to_string(), |body| format!("{body:?}"))
    }
}

fn detour(stuck: Duration) -> Option<f32> {
    let stuck = stuck.as_secs_f32();
    DETOURS
        .iter()
        .find(|(from, to, _)| (*from..*to).contains(&stuck))
        .map(|(_, _, turn)| *turn)
}

fn start(input: InputKind, target_entity: Option<Uid>) -> ControlAction {
    ControlAction::StartInput {
        input,
        target_entity,
        select_pos: None,
    }
}

fn cancel(input: InputKind) -> ControlAction {
    ControlAction::CancelInput { input }
}

fn to_server(message: &ClientGeneral) -> Message {
    Message {
        direction: Direction::ToServer,
        stream: Stream::InGame,
        data: encode(message),
    }
}
