//! The messages of every stream, without the assets of the game.

use bincode::{config::legacy, serde::encode_to_vec};
use common_net::msg::{
    ClientGeneral, ClientRegister, ClientType, PingMsg, RegisterError, ServerGeneral, ServerInfo,
    ServerRegisterAnswer,
};
use serde::Serialize;
use sniparinject_game_veloren::{
    decoder::{Direction, Message, Stream},
    messages::Messages,
};

fn line(
    messages: &mut Messages,
    direction: Direction,
    stream: Stream,
    data: &impl Serialize,
) -> String {
    let data = encode_to_vec(data, legacy()).unwrap().into();
    let message = Message {
        direction,
        stream,
        data,
    };
    messages.read(&message).unwrap().line(40)
}

#[test]
fn reads_what_the_client_sends() {
    let to = Direction::ToServer;
    let messages = &mut Messages::default();
    let register = ClientRegister {
        token_or_username: "Ana".to_owned(),
        locale: None,
    };
    assert_eq!(
        line(messages, to, Stream::Register, &ClientType::Game),
        "-> Type(Game)"
    );
    // Longer than the limit.
    assert_eq!(
        line(messages, to, Stream::Register, &register),
        "-> Register(ClientRegister { token_or_us…"
    );
    assert_eq!(
        line(messages, to, Stream::Ping, &PingMsg::Ping),
        "-> Ping(Ping)"
    );
    assert_eq!(
        line(messages, to, Stream::InGame, &ClientGeneral::ExitInGame),
        "-> General(ExitInGame)"
    );
}

#[test]
fn reads_what_the_server_sends() {
    let to = Direction::ToClient;
    let messages = &mut Messages::default();
    let info = ServerInfo {
        name: "Test".to_owned(),
        git_hash: 0,
        git_timestamp: 0,
        auth_provider: None,
    };
    let rejected: ServerRegisterAnswer = Err(RegisterError::TooManyPlayers);
    let accepted: ServerRegisterAnswer = Ok(());
    assert_eq!(
        line(messages, to, Stream::Register, &info),
        "<- Info(ServerInfo { name: \"Test\", git_h…"
    );
    // The client can try again.
    assert_eq!(
        line(messages, to, Stream::Register, &rejected),
        "<- RegisterAnswer(Err(TooManyPlayers))"
    );
    assert_eq!(
        line(messages, to, Stream::Register, &accepted),
        "<- RegisterAnswer(Ok(()))"
    );
    assert_eq!(
        line(messages, to, Stream::Ping, &PingMsg::Pong),
        "<- Ping(Pong)"
    );
    let success = ServerGeneral::CharacterSuccess;
    assert_eq!(
        line(messages, to, Stream::CharacterScreen, &success),
        "<- General(CharacterSuccess)"
    );
}
