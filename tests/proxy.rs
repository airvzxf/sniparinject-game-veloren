//! The network of the game talks through the proxy.

use common::{
    comp::{ChatType, Content},
    uid::Uid,
};
use common_net::msg::{ClientGeneral, PlayerInfo, PlayerListUpdate, ServerGeneral};
use network::{ConnectAddr, ListenAddr, Network, Pid, Promises};
use sniparinject_game_veloren::{chat::Chat, decoder, proxy::proxy};
use std::{num::NonZeroU64, sync::Arc, time::Duration};
use tokio::{net::TcpListener, runtime::Runtime, time::timeout};

#[test]
fn reads_the_chat_of_both_sides() {
    let runtime = Arc::new(Runtime::new().unwrap());
    runtime.block_on(async {
        timeout(Duration::from_secs(30), conversation(&runtime))
            .await
            .expect("the conversation ends in time");
    });
}

async fn conversation(runtime: &Runtime) {
    // A free port for the server.
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_address = free.local_addr().unwrap();
    drop(free);
    let mut server = Network::new(Pid::new(), runtime);
    server
        .listen(ListenAddr::Tcp(server_address))
        .await
        .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_address = listener.local_addr().unwrap();
    let (tap, mut messages) = decoder::tap();
    tokio::spawn(async move {
        let (client, _) = listener.accept().await.unwrap();
        let _ = proxy(client, &server_address.to_string(), tap).await;
    });

    let client = Network::new(Pid::new(), runtime);
    let (client_side, server_side) = tokio::join!(
        client.connect(ConnectAddr::Tcp(proxy_address)),
        server.connected(),
    );
    let (mut client_side, server_side) = (client_side.unwrap(), server_side.unwrap());

    // The first stream that the server opens is the general one.
    let promises = Promises::ORDERED | Promises::CONSISTENCY | Promises::COMPRESSED;
    let server_stream = server_side.open(3, promises, 500).await.unwrap();
    let client_stream = client_side.opened().await.unwrap();

    let mut chat = Chat::default();
    let mut next_line = async || {
        loop {
            let message = messages.recv().await.unwrap();
            if let Some(line) = chat.read(&message).unwrap() {
                return line;
            }
        }
    };

    let text = "hello ".repeat(1000);
    client_stream
        .send(ClientGeneral::ChatMsg(Content::Plain(text.clone())))
        .unwrap();
    assert_eq!(next_line().await, format!("-> {text}"));

    let ana = Uid(NonZeroU64::new(7).unwrap());
    let player = PlayerInfo {
        is_moderator: false,
        is_online: true,
        player_alias: "Ana".to_owned(),
        character: None,
        uuid: common::uuid::Uuid::nil(),
    };
    server_stream
        .send(ServerGeneral::PlayerListUpdate(PlayerListUpdate::Add(
            ana, player,
        )))
        .unwrap();
    server_stream
        .send(ServerGeneral::ChatMsg(
            ChatType::World(ana).into_msg(Content::Plain("hi".to_owned())),
        ))
        .unwrap();
    assert_eq!(next_line().await, "<- [world] Ana: hi");
}
