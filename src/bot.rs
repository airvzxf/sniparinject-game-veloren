//! A bot that hunts the creatures near the player.
//!
//! The game usually moves the character and tells the server where it is.
//! While the bot hunts, the server moves it instead, with the inputs of the
//! bot, and the game shows the result.

use crate::{
    messages::{GameMessage, Messages, decode, encode},
    proxy::Action,
    terrain::{Step, Terrain, Walker, Way},
    wire::{Direction, Message, Stream},
};
use common::{
    comp::{
        Alignment, Body, ControlAction, ControlEvent, ControllerInputs, Health, InputKind,
        InventoryEvent, Pos, Vel, bird_medium, quadruped_medium, quadruped_small,
    },
    npc::{NpcBody, NpcKind},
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

/// An attack hits everyone in front, up to this distance between the bodies.
const SWING: f32 = 5.0;

/// Creatures with more health than this many times the player's are too strong.
const STRONG: f32 = 2.0;

/// When the bot dies, the creatures this close, in blocks, are too strong for it
/// together: the animals of a species defend each other.
const GROUP: f32 = 30.0;

/// The distance to pick up an item. The server accepts a bit more.
const PICK_UP: f32 = 4.0;

/// The time between two jumps.
const JUMP: Duration = Duration::from_secs(1);

/// Without getting closer or hurting the target, forget it.
const FORGET: Duration = Duration::from_secs(14);

/// How long the bot holds the jump: the server ignores a shorter one.
const HOLD: Duration = Duration::from_millis(200);

/// Without prey, the bot walks to a place this many blocks ahead. Every
/// `STROLL` it chooses the next one and, if it did not walk `WALKED` blocks, it
/// turns this many radians.
const AHEAD: f32 = 32.0;
const STROLL: Duration = Duration::from_secs(3);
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
    velocity: Vec3<f32>,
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
            EcsCompPacket::Vel(Vel(velocity)) => self.velocity = velocity,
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

    fn huntable(&self) -> bool {
        matches!(self.alignment, Some(Alignment::Wild | Alignment::Enemy))
            && !self.body.as_ref().is_some_and(domestic)
    }

    /// If it is of one of the species. Without species, all of them are.
    fn is_one_of(&self, species: &[Body]) -> bool {
        species.is_empty()
            || self
                .body
                .is_some_and(|body| species.iter().any(|one| one.is_same_species_as(&body)))
    }
}

/// The animals that the towns keep. The game marks them like the wild ones.
/// The sheep is not here: the bot hunts it for the wool.
fn domestic(body: &Body) -> bool {
    use bird_medium::Species::Chicken;
    use quadruped_medium::Species::{Cattle, Horse};
    use quadruped_small::Species::{Cat, Dog, Pig};
    match body {
        Body::QuadrupedSmall(body) => matches!(body.species, Cat | Dog | Pig),
        Body::QuadrupedMedium(body) => matches!(body.species, Cattle | Horse),
        Body::BirdMedium(body) => body.species == Chicken,
        _ => false,
    }
}

/// A body of the species with this name, the one that `/spawn` uses. It needs
/// the assets of the game.
///
/// # Errors
///
/// When there is no such species, or the bot does not hunt it.
pub fn species(name: &str) -> Result<Body, String> {
    // The name of a kind, like `quadruped_small`, gives a random species.
    if name.parse::<NpcKind>().is_ok() {
        return Err(format!("Not a species: {name}"));
    }
    let NpcBody(_, mut body) = name
        .parse()
        .map_err(|()| format!("Not a species: {name}"))?;
    let body = body();
    if domestic(&body) {
        return Err(format!("The bot does not hunt this species: {name}"));
    }
    Ok(body)
}

/// The creature that the bot hunts.
struct Target {
    uid: Uid,
    /// The lowest distance plus health, and when it got there.
    best: f32,
    since: Instant,
    attacking: bool,
    way: Way,
}

/// The search for something to hunt.
struct Walk {
    heading: Vec2<f32>,
    from: Vec3<f32>,
    since: Instant,
    way: Way,
}

#[derive(Default)]
pub struct Bot {
    messages: Messages,
    player: Option<Uid>,
    creatures: HashMap<Uid, Creature>,
    terrain: Terrain,
    /// How far the game sees, in chunks.
    view_distance: Option<u32>,
    /// What it hunts while it plays. Empty is everything.
    hunting: Option<Vec<Body>>,
    target: Option<Target>,
    walk: Option<Walk>,
    /// The creatures that it could not reach, and the ones that killed it.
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
    /// Learn from a message and, with `hunt`, play instead of the player. The
    /// bot hunts those species, or all of them when it is empty.
    ///
    /// # Errors
    ///
    /// When the message does not have the format of the pinned game version.
    pub fn play(
        &mut self,
        message: &Message,
        hunt: Option<&[Body]>,
        now: Instant,
    ) -> Result<Turn, String> {
        let mut turn = Turn {
            action: Action::Keep,
            inject: Vec::new(),
        };
        if message.stream == Stream::Ping {
            return Ok(turn);
        }
        match self.messages.read(message)? {
            GameMessage::Server(message) => self.learn(message)?,
            GameMessage::Client(ClientMsg::General(message)) => match message {
                ClientGeneral::PlayerPhysics { pos, .. } if self.hunting.is_none() => {
                    if let Some(player) = self.player {
                        self.creatures.entry(player).or_default().position = Some(pos.0);
                    }
                }
                ClientGeneral::Character(_, distances)
                | ClientGeneral::Spectate(distances)
                | ClientGeneral::SetViewDistance(distances) => {
                    self.view_distance = Some(distances.terrain);
                }
                ClientGeneral::TerrainChunkRequest { .. } => {
                    let player = self.player.and_then(|uid| self.creatures.get(&uid));
                    let position = player.and_then(|player| player.position);
                    if let (Some(position), Some(distance)) = (position, self.view_distance) {
                        self.terrain.forget(position, distance);
                    }
                }
                // The game sends it all the time, so it is the clock of the bot.
                ClientGeneral::ControllerInputs(mut inputs) => {
                    let mut send = Vec::new();
                    if hunt != self.hunting.as_deref() {
                        let playing = self.hunting.is_some();
                        self.hunting = hunt.map(<[Body]>::to_vec);
                        self.release(&mut send);
                        self.forgotten.clear();
                        if hunt.is_some() != playing {
                            send.push(ClientGeneral::RequestPlayerPhysics {
                                server_authoritative: hunt.is_some(),
                            });
                        }
                    }
                    self.land(&mut send, now);
                    if hunt.is_some() {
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
            ServerGeneral::DeleteEntity(uid) => self.delete(uid),
            ServerGeneral::EntitySync(package) => {
                for uid in package.deleted_entities {
                    self.delete(uid);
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
            message => self.terrain.learn(&message)?,
        }
        Ok(())
    }

    /// Like the game, keep the player: the server also deletes it when it comes
    /// back to life far away, and does not send it whole again.
    fn delete(&mut self, uid: Uid) {
        if Some(uid) != self.player {
            self.creatures.remove(&uid);
        }
    }

    /// The inputs of this moment, and the other messages that they need.
    fn hunt(&mut self, inputs: &mut ControllerInputs, send: &mut Vec<ClientGeneral>, now: Instant) {
        inputs.move_dir = Vec2::zero();
        let Some(player) = self.player.and_then(|uid| self.creatures.get(&uid)) else {
            return;
        };
        let (Some(position), Some(body), Some(health)) =
            (player.position, player.body, &player.health)
        else {
            return;
        };
        let walker = Walker {
            position,
            velocity: player.velocity,
            body,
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
                let group = self.creatures.iter().filter(|(_, creature)| {
                    creature
                        .position
                        .is_some_and(|there| there.distance(position) < GROUP)
                });
                self.forgotten.extend(group.map(|(uid, _)| *uid));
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
                way: Way::new(now),
            });
            if let Some(target) = &self.target {
                eprintln!("Hunting {}", self.name(target.uid));
            }
        }
        let Some(uid) = self.target.as_ref().map(|target| target.uid) else {
            self.search(walker, inputs, send, now);
            return;
        };
        let (Some(distance), Some(prey)) =
            (self.prey(uid, position, strong), self.creatures.get(&uid))
        else {
            return;
        };
        let left = distance + prey.health.as_ref().map_or(0.0, Health::current);
        let goal = prey.position.unwrap_or(position);
        let way = goal - position;
        let flies = self.flies(prey);
        let near = way.magnitude() < REACH + radius + prey.radius();
        let attack = near && !self.bystander(position, way, radius);
        let Some(target) = &mut self.target else {
            return;
        };
        if left < target.best - 0.5 {
            target.best = left;
            target.since = now;
        }
        if flies || now - target.since > FORGET {
            self.forgotten.insert(uid);
            self.release(send);
            return;
        }
        if let Some(look) = Dir::from_unnormalized(way) {
            inputs.look_dir = look;
        }
        if attack != target.attacking {
            target.attacking = attack;
            send.push(ClientGeneral::ControlAction(if attack {
                start(InputKind::Primary, Some(uid))
            } else {
                cancel(InputKind::Primary)
            }));
        }
        if !near {
            let step = self.terrain.step(&mut target.way, walker, goal, now);
            self.walk(step, inputs, send, now);
        }
    }

    fn search(
        &mut self,
        walker: Walker,
        inputs: &mut ControllerInputs,
        send: &mut Vec<ClientGeneral>,
        now: Instant,
    ) {
        let position = walker.position;
        let walk = self.walk.get_or_insert_with(|| Walk {
            heading: Vec2::unit_y(),
            from: position,
            since: now,
            way: Way::new(now),
        });
        if now - walk.since > STROLL {
            if walk.from.distance(position) < WALKED {
                walk.heading.rotate_z(TURN);
            }
            walk.from = position;
            walk.since = now;
        }
        if let Some(look) = Dir::from_unnormalized(walk.heading.into()) {
            inputs.look_dir = look;
        }
        let goal = walk.from + walk.heading * AHEAD;
        let step = self.terrain.step(&mut walk.way, walker, goal, now);
        self.walk(step, inputs, send, now);
    }

    fn walk(
        &mut self,
        step: Option<Step>,
        inputs: &mut ControllerInputs,
        send: &mut Vec<ClientGeneral>,
        now: Instant,
    ) {
        let Some(step) = step else {
            return;
        };
        inputs.move_dir = step.direction;
        inputs.move_z = step.up;
        if step.jump {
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
            .iter()
            .filter(|(_, creature)| !self.flies(creature))
            .filter_map(|(uid, _)| Some((*uid, self.prey(*uid, from, strong)?)))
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
            && creature.huntable()
            && creature.is_one_of(self.hunting.as_deref().unwrap_or_default())
            && !health.is_dead
            && health.maximum() <= strong
            && distance < SIGHT;
        hunt.then_some(distance)
    }

    /// If it is a bird in the air, out of reach.
    fn flies(&self, creature: &Creature) -> bool {
        let bird = creature
            .body
            .is_some_and(|body| body.fly_thrust().is_some());
        bird && creature
            .position
            .is_some_and(|position| self.terrain.in_the_air(position))
    }

    /// If an attack that way could hit someone that the bot does not hunt. The
    /// people of a town attack who hits them, and take a fine when it dies.
    fn bystander(&self, from: Vec3<f32>, way: Vec3<f32>, radius: f32) -> bool {
        self.creatures.iter().any(|(uid, creature)| {
            let mine = Some(*uid) == self.player
                || matches!(creature.alignment, Some(Alignment::Owned(owner)) if Some(owner) == self.player);
            let alive = creature.health.as_ref().is_some_and(|health| !health.is_dead);
            let hit = creature.position.is_some_and(|position| {
                let there = position - from;
                there.magnitude() < SWING + radius + creature.radius() && there.dot(way) > 0.0
            });
            !mine && alive && hit && creature.alignment.is_some() && !creature.huntable()
        })
    }

    fn name(&self, uid: Uid) -> String {
        let body = self.creatures.get(&uid).and_then(|found| found.body);
        body.map_or_else(|| uid.to_string(), |body| format!("{body:?}"))
    }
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
