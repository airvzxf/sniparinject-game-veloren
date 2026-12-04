//! The bot, with the messages of a small world.

use common::{
    comp::{
        Alignment, Body, ControlAction, ControllerInputs, Health, InputKind, Ori, Pos, Vel,
        quadruped_small,
    },
    uid::Uid,
};
use common_net::{
    msg::{ClientGeneral, EcsCompPacket, ServerGeneral},
    sync::{CompSyncPackage, EntityPackage},
};
use sniparinject_game_veloren::{
    bot::{Bot, Turn},
    messages::{decode, encode},
    proxy::Action,
    wire::{Direction, Message, Stream},
};
use std::{num::NonZeroU64, time::Instant};
use vek::Vec3;

fn uid(number: u64) -> Uid {
    Uid(NonZeroU64::new(number).unwrap())
}

fn server(bot: &mut Bot, message: &ServerGeneral) {
    let message = Message {
        direction: Direction::ToClient,
        stream: Stream::General,
        data: encode(message),
    };
    let turn = bot.play(&message, true, Instant::now()).unwrap();
    assert_eq!(turn.action, Action::Keep);
}

fn client(bot: &mut Bot, message: &ClientGeneral, hunt: bool) -> Turn {
    let message = Message {
        direction: Direction::ToServer,
        stream: Stream::InGame,
        data: encode(message),
    };
    bot.play(&message, hunt, Instant::now()).unwrap()
}

fn tick(bot: &mut Bot, hunt: bool) -> (Option<ControllerInputs>, Vec<ClientGeneral>) {
    let idle = ClientGeneral::ControllerInputs(Box::default());
    let turn = client(bot, &idle, hunt);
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
    let body = Body::QuadrupedSmall(quadruped_small::Body {
        species: quadruped_small::Species::Pig,
        body_type: quadruped_small::BodyType::Male,
    });
    ServerGeneral::CreateEntity(EntityPackage {
        uid: uid(number),
        comps: vec![
            EcsCompPacket::Body(body),
            EcsCompPacket::Health(Health::new(body)),
            EcsCompPacket::Alignment(alignment),
            EcsCompPacket::Pos(Pos(Vec3::new(x, 0.0, 0.0))),
        ],
    })
}

#[test]
fn walks_to_the_prey_and_attacks_it() {
    let bot = &mut Bot::default();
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
    client(bot, &physics, false);

    // The player plays.
    let (inputs, sent) = tick(bot, false);
    assert!(inputs.is_none() && sent.is_empty());

    // The server moves the character to the wild one, not to the closest.
    let (inputs, sent) = tick(bot, true);
    assert!(inputs.unwrap().move_dir.x < -0.9);
    assert!(matches!(
        sent[..],
        [ClientGeneral::RequestPlayerPhysics {
            server_authoritative: true
        }]
    ));

    // Next to it, it attacks.
    let mut moved = CompSyncPackage::<EcsCompPacket>::new();
    moved.comp_modified(uid(1), Pos(Vec3::new(-19.0, 0.0, 0.0)));
    server(bot, &ServerGeneral::CompSync(moved, 0));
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
