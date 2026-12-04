//! The network of the game talks through the proxy.

use common::{
    comp::{ChatType, Content},
    uid::Uid,
};
use common_net::msg::{ClientGeneral, PlayerInfo, PlayerListUpdate, ServerGeneral};
use network::{ConnectAddr, ListenAddr, Network, Pid, Promises, Stream};
use sniparinject_game_veloren::{
    chat::Chat,
    edit::{Rules, say, show},
    proxy::{Action, proxy, tap},
};
use std::{num::NonZeroU64, sync::Arc, time::Duration};
use tokio::{net::TcpListener, runtime::Runtime, time::timeout};

#[test]
fn reads_and_edits_the_chat_of_both_sides() {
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
    let (tap, mut messages, injector) = tap();
    let mut rules = Rules::default();
    rules.add("secret".to_owned(), None);
    rules.add("cat".to_owned(), Some("dog".to_owned()));
    tokio::spawn(async move {
        let (client, _) = listener.accept().await.unwrap();
        let edit = |message: &_| rules.apply(message).unwrap_or(Action::Keep);
        let _ = proxy(client, &server_address.to_string(), tap, edit).await;
    });

    let client = Network::new(Pid::new(), runtime);
    let (client_side, server_side) = tokio::join!(
        client.connect(ConnectAddr::Tcp(proxy_address)),
        server.connected(),
    );
    let (mut client_side, server_side) = (client_side.unwrap(), server_side.unwrap());

    // The first stream that the server opens is the general one.
    let promises = Promises::ORDERED | Promises::CONSISTENCY | Promises::COMPRESSED;
    let mut server_stream = server_side.open(3, promises, 500).await.unwrap();
    let mut client_stream = client_side.opened().await.unwrap();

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

    // Both sides get the messages that the proxy prints.
    assert_eq!(said(&mut server_stream).await, text);
    let update: ServerGeneral = client_stream.recv().await.unwrap();
    assert!(matches!(update, ServerGeneral::PlayerListUpdate(_)));
    assert_eq!(heard(&mut client_stream).await, "hi");

    // Dropped, changed and injected, to the server.
    for text in ["a secret", "my cat"] {
        client_stream
            .send(ClientGeneral::ChatMsg(Content::Plain(text.to_owned())))
            .unwrap();
    }
    assert_eq!(said(&mut server_stream).await, "my dog");
    assert_eq!(next_line().await, "-> my dog");
    assert!(injector.send(say("injected")));
    assert_eq!(said(&mut server_stream).await, "injected");
    assert_eq!(next_line().await, "-> injected");

    // The same, to the game.
    for text in ["a secret", "my cat"] {
        server_stream
            .send(ServerGeneral::ChatMsg(
                ChatType::World(ana).into_msg(Content::Plain(text.to_owned())),
            ))
            .unwrap();
    }
    assert_eq!(heard(&mut client_stream).await, "my dog");
    assert_eq!(next_line().await, "<- [world] Ana: my dog");
    assert!(injector.send(show("injected")));
    assert_eq!(heard(&mut client_stream).await, "injected");
    assert_eq!(next_line().await, "<- [meta]: injected");
}

async fn said(stream: &mut Stream) -> String {
    match stream.recv().await.unwrap() {
        ClientGeneral::ChatMsg(content) => content.as_plain().unwrap().to_owned(),
        other => panic!("{other:?}"),
    }
}

async fn heard(stream: &mut Stream) -> String {
    match stream.recv().await.unwrap() {
        ServerGeneral::ChatMsg(chat) => chat.content().as_plain().unwrap().to_owned(),
        other => panic!("{other:?}"),
    }
}
