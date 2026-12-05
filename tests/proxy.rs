//! The network of the game talks through the bridge and the proxy of
//! sniparinject.

use common::{
    comp::{ChatType, Content},
    uid::Uid,
};
use common_net::msg::{ClientGeneral, PlayerInfo, PlayerListUpdate, ServerGeneral};
use network::{ConnectAddr, ListenAddr, Network, Pid, Promises, Stream};
use sniparinject::{Settings, proxy::Proxy};
use sniparinject_game_veloren::{
    bridge,
    edit::{say, show},
    hooks::{ChatLines, ChatRules, SharedRules, inject},
};
use std::{fs, net::SocketAddr, num::NonZeroU64, sync::Arc, thread, time::Duration};
use tokio::{
    net::TcpListener,
    runtime::Runtime,
    sync::mpsc::{UnboundedReceiver, unbounded_channel},
    time::{sleep, timeout},
};

#[test]
fn reads_and_edits_the_chat_of_both_sides() {
    let runtime = Arc::new(Runtime::new().unwrap());
    runtime.block_on(async {
        timeout(Duration::from_secs(60), conversation(&runtime))
            .await
            .expect("the conversation ends in time");
    });
}

async fn free_address() -> SocketAddr {
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    free.local_addr().unwrap()
}

/// The settings of the repository, with free ports.
fn settings(game: SocketAddr, proxy: SocketAddr, half: SocketAddr, server: SocketAddr) -> Settings {
    let text = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/settings.yml"))
        .unwrap()
        .replace("game: 127.0.0.1:14104", &format!("game: {game}"))
        .replace("server: 127.0.0.1:14004", &format!("server: {server}"))
        .replace("listen: 127.0.0.1:14105", &format!("listen: {proxy}"))
        .replace("port: 14106", &format!("port: {}", half.port()));
    let path = format!(
        "{}/settings-{}.yml",
        env!("CARGO_TARGET_TMPDIR"),
        game.port()
    );
    fs::write(&path, text).unwrap();
    Settings::load(&path).unwrap()
}

async fn conversation(runtime: &Runtime) {
    let [game, proxy_address, half, server_address] = [
        free_address().await,
        free_address().await,
        free_address().await,
        free_address().await,
    ];
    let mut server = Network::new(Pid::new(), runtime);
    server
        .listen(ListenAddr::Tcp(server_address))
        .await
        .unwrap();

    let mut proxy = Proxy::new(settings(game, proxy_address, half, server_address)).unwrap();
    let rules = SharedRules::default();
    {
        let mut rules = rules.write().unwrap();
        rules.add("secret".to_owned(), None);
        rules.add("cat".to_owned(), Some("dog".to_owned()));
    }
    proxy.add_filter(ChatRules(rules));
    let (lines, mut chat) = unbounded_channel();
    proxy.add_hook(ChatLines::new(Box::new(move |line| {
        let _ = lines.send(line);
    })));
    let injector = proxy.injector("test");
    thread::spawn(move || proxy.run());
    tokio::spawn(
        async move { bridge::server(&half.to_string(), &server_address.to_string()).await },
    );
    tokio::spawn(
        async move { bridge::client(&game.to_string(), &proxy_address.to_string()).await },
    );
    // The proxy and the bridge listen in a moment.
    sleep(Duration::from_millis(500)).await;

    let client = Network::new(Pid::new(), runtime);
    let (client_side, server_side) =
        tokio::join!(client.connect(ConnectAddr::Tcp(game)), server.connected());
    let (mut client_side, server_side) = (client_side.unwrap(), server_side.unwrap());

    // The first stream that the server opens is the general one.
    let promises = Promises::ORDERED | Promises::CONSISTENCY | Promises::COMPRESSED;
    let mut server_stream = server_side.open(3, promises, 500).await.unwrap();
    let mut client_stream = client_side.opened().await.unwrap();

    // Bigger than a frame, to be split and joined again.
    let text = "hello ".repeat(1000);
    client_stream
        .send(ClientGeneral::ChatMsg(Content::Plain(text.clone())))
        .unwrap();
    assert_eq!(next_line(&mut chat).await, format!("-> {text}"));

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
    assert_eq!(next_line(&mut chat).await, "<- [world] Ana: hi");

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
    assert_eq!(next_line(&mut chat).await, "-> my dog");
    inject(&injector, &say("injected")).unwrap();
    assert_eq!(said(&mut server_stream).await, "injected");
    assert_eq!(next_line(&mut chat).await, "-> injected");

    // The same, to the game.
    for text in ["a secret", "my cat"] {
        server_stream
            .send(ServerGeneral::ChatMsg(
                ChatType::World(ana).into_msg(Content::Plain(text.to_owned())),
            ))
            .unwrap();
    }
    assert_eq!(heard(&mut client_stream).await, "my dog");
    assert_eq!(next_line(&mut chat).await, "<- [world] Ana: my dog");
    inject(&injector, &show("injected")).unwrap();
    assert_eq!(heard(&mut client_stream).await, "injected");
    assert_eq!(next_line(&mut chat).await, "<- [meta]: injected");
}

async fn next_line(chat: &mut UnboundedReceiver<String>) -> String {
    chat.recv().await.unwrap()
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
