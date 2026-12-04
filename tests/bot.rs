//! The bot, with the messages of a small world.

use common::{
    comp::{
        Alignment, Body, ControlAction, ControllerInputs, Health, InputKind, Ori, Pos, Vel,
        bird_medium, quadruped_small,
    },
    terrain::{Block, BlockKind, TerrainChunk, TerrainChunkMeta},
    uid::Uid,
};
use common_net::{
    msg::{ClientGeneral, CompressedData, EcsCompPacket, SerializedTerrainChunk, ServerGeneral},
    sync::{CompSyncPackage, EntityPackage},
};
use sniparinject_game_veloren::{
    bot::{Bot, Turn},
    messages::{decode, encode},
    proxy::Action,
    wire::{Direction, Message, Stream},
};
use std::{
    num::NonZeroU64,
    time::{Duration, Instant},
};
use vek::{Rgb, Vec2, Vec3};

fn uid(number: u64) -> Uid {
    Uid(NonZeroU64::new(number).unwrap())
}

fn server(bot: &mut Bot, message: &ServerGeneral) {
    let message = Message {
        direction: Direction::ToClient,
        stream: Stream::General,
        data: encode(message),
    };
    let turn = bot.play(&message, Some(&[]), Instant::now()).unwrap();
    assert_eq!(turn.action, Action::Keep);
}

fn client(bot: &mut Bot, message: &ClientGeneral, hunt: Option<&[Body]>, now: Instant) -> Turn {
    let message = Message {
        direction: Direction::ToServer,
        stream: Stream::InGame,
        data: encode(message),
    };
    bot.play(&message, hunt, now).unwrap()
}

fn tick(bot: &mut Bot, hunt: bool) -> (Option<ControllerInputs>, Vec<ClientGeneral>) {
    tick_at(bot, hunt.then_some(&[]), Instant::now())
}

fn tick_at(
    bot: &mut Bot,
    hunt: Option<&[Body]>,
    now: Instant,
) -> (Option<ControllerInputs>, Vec<ClientGeneral>) {
    let idle = ClientGeneral::ControllerInputs(Box::default());
    let turn = client(bot, &idle, hunt, now);
    let inputs = match turn.action {
        Action::Change(data) => match decode(&data).unwrap() {
            ClientGeneral::ControllerInputs(inputs) => Some(*inputs),
            other => panic!("{other:?}"),
        },
        _ => None,
    };
    let sent = turn.inject.iter().map(|sent| decode(&sent.data).unwrap());
    (inputs, sent.collect())
}

fn creature(number: u64, x: f32, alignment: Alignment) -> ServerGeneral {
    animal(
        number,
        Vec3::new(x, 0.0, 0.0),
        small(quadruped_small::Species::Fox),
        alignment,
    )
}

fn small(species: quadruped_small::Species) -> Body {
    Body::QuadrupedSmall(quadruped_small::Body {
        species,
        body_type: quadruped_small::BodyType::Male,
    })
}

fn animal(number: u64, position: Vec3<f32>, body: Body, alignment: Alignment) -> ServerGeneral {
    ServerGeneral::CreateEntity(EntityPackage {
        uid: uid(number),
        comps: vec![
            EcsCompPacket::Body(body),
            EcsCompPacket::Health(Health::new(body)),
            EcsCompPacket::Alignment(alignment),
            EcsCompPacket::Pos(Pos(position)),
        ],
    })
}

/// The creature that the bot attacks in the next moment.
fn attacks(bot: &mut Bot) -> Option<Uid> {
    attacks_one_of(bot, &[])
}

fn attacks_one_of(bot: &mut Bot, species: &[Body]) -> Option<Uid> {
    let (_, sent) = tick_at(bot, Some(species), Instant::now());
    sent.iter().find_map(|sent| match sent {
        ClientGeneral::ControlAction(ControlAction::StartInput {
            input: InputKind::Primary,
            target_entity,
            ..
        }) => *target_entity,
        _ => None,
    })
}

fn walked(bot: &mut Bot, position: Vec3<f32>, velocity: Vec3<f32>) {
    let mut moved = CompSyncPackage::<EcsCompPacket>::new();
    moved.comp_modified(uid(1), Pos(position));
    moved.comp_modified(uid(1), Vel(velocity));
    server(bot, &ServerGeneral::CompSync(moved, 0));
}

const STONE: Block = Block::new(BlockKind::Rock, Rgb::new(0, 0, 0));

/// Flat, with the ground at 0.
fn land(bot: &mut Bot) {
    let chunk = TerrainChunk::new(0, STONE, Block::empty(), TerrainChunkMeta::void());
    for (x, y) in (-2..2).flat_map(|x| (-2..2).map(move |y| (x, y))) {
        let update = ServerGeneral::TerrainChunkUpdate {
            key: Vec2::new(x, y),
            chunk: Ok(SerializedTerrainChunk::deflate(&chunk)),
        };
        server(bot, &update);
    }
}

#[test]
fn walks_to_the_prey_and_attacks_it() {
    let bot = &mut Bot::default();
    land(bot);
    server(bot, &ServerGeneral::SetPlayerEntity(uid(1)));
    server(bot, &creature(1, 5.0, Alignment::Npc));
    server(bot, &creature(2, 6.0, Alignment::Npc));
    server(bot, &creature(3, -20.0, Alignment::Wild));
    let physics = ClientGeneral::PlayerPhysics {
        pos: Pos(Vec3::zero()),
        vel: Vel::zero(),
        ori: Ori::default(),
        force_counter: 0,
    };
    client(bot, &physics, None, Instant::now());

    // The player plays.
    let (inputs, sent) = tick(bot, false);
    assert!(inputs.is_none() && sent.is_empty());

    // The server moves the character to the wild one, not to the closest.
    let (_, sent) = tick(bot, true);
    assert!(matches!(
        sent[..],
        [ClientGeneral::RequestPlayerPhysics {
            server_authoritative: true
        }]
    ));
    let moves = (0..100).find_map(|_| {
        let inputs = tick(bot, true).0.unwrap();
        (inputs.move_dir != Vec2::zero()).then_some(inputs.move_dir)
    });
    assert!(moves.unwrap().x < -0.9);

    // Next to it, it attacks.
    walked(bot, Vec3::new(-19.0, 0.0, 0.0), Vec3::zero());
    let (inputs, sent) = tick(bot, true);
    assert!(inputs.unwrap().move_dir.magnitude() < 0.1);
    assert!(matches!(
        sent[..],
        [ClientGeneral::ControlAction(ControlAction::StartInput {
            input: InputKind::Primary,
            target_entity: Some(target),
            ..
        })] if target == uid(3)
    ));

    // It gives the control back, without the attack.
    let (inputs, sent) = tick(bot, false);
    assert!(inputs.is_none());
    assert!(matches!(
        sent[..],
        [
            ClientGeneral::ControlAction(ControlAction::CancelInput {
                input: InputKind::Primary
            }),
            ClientGeneral::RequestPlayerPhysics {
                server_authoritative: false
            }
        ]
    ));
}

/// A dead end, open to the player: the prey is behind it.
fn wall(x: i32, y: i32) -> bool {
    (x == -10 && y.abs() <= 6) || ((-10..-3).contains(&x) && y.abs() == 6)
}

#[test]
fn goes_around_a_wall() {
    let bot = &mut Bot::default();
    land(bot);
    let blocks = (-10..0)
        .flat_map(|x| (-6..7).map(move |y| (x, y)))
        .filter(|(x, y)| wall(*x, *y))
        .flat_map(|(x, y)| (0..4).map(move |z| (Vec3::new(x, y, z), STONE)))
        .collect();
    let blocks = CompressedData::compress(&blocks, 1);
    server(bot, &ServerGeneral::TerrainBlockUpdates(blocks));
    server(bot, &ServerGeneral::SetPlayerEntity(uid(1)));
    server(bot, &creature(1, 0.0, Alignment::Npc));
    server(bot, &creature(2, -20.0, Alignment::Wild));

    let start = Instant::now();
    let mut position = Vec3::new(0.5, 0.5, 0.0);
    for frame in 0..600 {
        let now = start + Duration::from_millis(33) * frame;
        let (inputs, sent) = tick_at(bot, Some(&[]), now);
        if sent.iter().any(|sent| {
            matches!(
                sent,
                ClientGeneral::ControlAction(ControlAction::StartInput {
                    input: InputKind::Primary,
                    ..
                })
            )
        }) {
            return;
        }
        let velocity = Vec3::from(inputs.unwrap().move_dir) * 6.0;
        // Like in the game, the walls only stop the way into them.
        for step in [velocity.with_y(0.0), velocity.with_x(0.0)] {
            let next = position + step * 0.033;
            let block = next.map(f32::floor).as_::<i32>();
            if !wall(block.x, block.y) {
                position = next;
            }
        }
        walked(bot, position, velocity);
    }
    panic!("stopped at {position}");
}

#[test]
fn leaves_the_birds_in_the_air() {
    let bot = &mut Bot::default();
    land(bot);
    server(bot, &ServerGeneral::SetPlayerEntity(uid(1)));
    server(bot, &creature(1, 0.0, Alignment::Npc));
    let crow = Body::BirdMedium(bird_medium::Body {
        species: bird_medium::Species::Crow,
        body_type: bird_medium::BodyType::Male,
    });
    let above = Vec3::new(0.5, 0.0, 6.0);
    server(bot, &animal(2, above, crow, Alignment::Wild));
    assert_eq!(attacks(bot), None);

    server(bot, &animal(2, above.with_z(0.0), crow, Alignment::Wild));
    assert_eq!(attacks(bot), Some(uid(2)));
}

#[test]
fn leaves_the_town_alone() {
    let bot = &mut Bot::default();
    land(bot);
    server(bot, &ServerGeneral::SetPlayerEntity(uid(1)));
    server(bot, &creature(1, 0.0, Alignment::Npc));
    let cat = small(quadruped_small::Species::Cat);
    server(bot, &animal(2, Vec3::unit_x(), cat, Alignment::Wild));
    assert_eq!(attacks(bot), None);

    // The attack would also hit the cat, and then the villager.
    server(bot, &creature(3, 1.5, Alignment::Wild));
    assert_eq!(attacks(bot), None);
    server(bot, &ServerGeneral::DeleteEntity(uid(2)));
    server(bot, &creature(4, 3.0, Alignment::Npc));
    assert_eq!(attacks(bot), None);

    // Behind the bot, the villager is safe.
    server(bot, &creature(4, -3.0, Alignment::Npc));
    assert_eq!(attacks(bot), Some(uid(3)));
}

#[test]
fn hunts_the_sheep() {
    let bot = &mut Bot::default();
    land(bot);
    server(bot, &ServerGeneral::SetPlayerEntity(uid(1)));
    server(bot, &creature(1, 0.0, Alignment::Npc));
    let sheep = small(quadruped_small::Species::Sheep);
    server(bot, &animal(2, Vec3::unit_x(), sheep, Alignment::Wild));
    assert_eq!(attacks(bot), Some(uid(2)));
}

#[test]
fn hunts_only_the_chosen_species() {
    use quadruped_small::Species::{Boar, Fox, Sheep};
    let bot = &mut Bot::default();
    land(bot);
    server(bot, &ServerGeneral::SetPlayerEntity(uid(1)));
    server(bot, &creature(1, 0.0, Alignment::Npc));
    server(bot, &creature(2, 0.5, Alignment::Wild));
    let sheep = Body::QuadrupedSmall(quadruped_small::Body {
        species: Sheep,
        body_type: quadruped_small::BodyType::Female,
    });
    server(bot, &animal(3, Vec3::unit_x(), sheep, Alignment::Wild));
    assert_eq!(attacks_one_of(bot, &[small(Boar)]), None);
    assert_eq!(
        attacks_one_of(bot, &[small(Boar), small(Sheep)]),
        Some(uid(3))
    );

    // Another order changes the prey at once.
    assert_eq!(attacks_one_of(bot, &[small(Fox)]), Some(uid(2)));
}

#[test]
fn hunts_after_the_server_deletes_the_player() {
    let bot = &mut Bot::default();
    land(bot);
    server(bot, &ServerGeneral::SetPlayerEntity(uid(1)));
    server(bot, &creature(1, 0.0, Alignment::Npc));
    server(bot, &ServerGeneral::DeleteEntity(uid(1)));
    server(bot, &creature(2, 1.0, Alignment::Wild));
    assert_eq!(attacks(bot), Some(uid(2)));
}

#[test]
fn forgets_the_group_that_kills_it() {
    let bot = &mut Bot::default();
    land(bot);
    server(bot, &ServerGeneral::SetPlayerEntity(uid(1)));
    server(bot, &creature(1, 0.0, Alignment::Npc));
    let sheep = small(quadruped_small::Species::Sheep);
    for (number, x) in [(2, 0.5), (3, 1.0), (4, 60.0)] {
        let position = Vec3::unit_x() * x;
        server(bot, &animal(number, position, sheep, Alignment::Wild));
    }
    assert_eq!(attacks(bot), Some(uid(2)));

    let body = small(quadruped_small::Species::Fox);
    let mut health = Health::new(body);
    health.is_dead = true;
    let mut died = CompSyncPackage::<EcsCompPacket>::new();
    died.comp_modified(uid(1), health);
    server(bot, &ServerGeneral::CompSync(died, 0));
    assert_eq!(attacks(bot), None);

    let mut revived = CompSyncPackage::<EcsCompPacket>::new();
    revived.comp_modified(uid(1), Health::new(body));
    server(bot, &ServerGeneral::CompSync(revived, 0));
    assert_eq!(attacks(bot), None);

    // The sheep of another group is still prey.
    walked(bot, Vec3::unit_x() * 59.0, Vec3::zero());
    assert_eq!(attacks(bot), Some(uid(4)));
}
