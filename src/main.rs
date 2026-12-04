//! A proxy between the game and its server that prints the messages.

use common::assets::ASSETS_PATH;
use sniparinject_game_veloren::{
    chat::Chat,
    decoder::{self, Message},
    messages::Messages,
    proxy::proxy,
};
use std::{env, io, process::ExitCode};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::mpsc::UnboundedReceiver,
};

/// The longest line of a message.
const LINE: usize = 500;

#[tokio::main]
async fn main() -> ExitCode {
    let mut arguments: Vec<String> = env::args().skip(1).collect();
    let all = arguments
        .first()
        .is_some_and(|argument| argument == "--all");
    if all {
        arguments.remove(0);
    }
    let [listen, server] = arguments.as_slice() else {
        eprintln!("Usage: sniparinject-game-veloren [--all] LISTEN_ADDRESS SERVER_ADDRESS");
        eprintln!("Example: sniparinject-game-veloren 127.0.0.1:14104 127.0.0.1:14004");
        return ExitCode::from(2);
    };
    if all {
        // Without the assets, this stops here and tells where it looked.
        eprintln!("Assets of the game: {}", ASSETS_PATH.display());
    }
    match run(listen, server, all).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(listen: &str, server: &str, all: bool) -> io::Result<()> {
    let listener = TcpListener::bind(listen).await?;
    eprintln!("Connect the game to {listen}");
    loop {
        let (client, address) = listener.accept().await?;
        let server = server.to_owned();
        tokio::spawn(async move {
            eprintln!("{address} connected");
            if let Err(error) = connection(client, &server, all).await {
                eprintln!("{address}: {error}");
            }
            eprintln!("{address} disconnected");
        });
    }
}

async fn connection(client: TcpStream, server: &str, all: bool) -> io::Result<()> {
    let (tap, messages) = decoder::tap();
    let printer = tokio::spawn(async move {
        if all {
            print_all(messages).await;
        } else {
            print_chat(messages).await;
        }
    });
    let result = proxy(client, server, tap).await;
    let _ = printer.await;
    result
}

async fn print_chat(mut messages: UnboundedReceiver<Message>) {
    let mut chat = Chat::default();
    while let Some(message) = messages.recv().await {
        match chat.read(&message) {
            Ok(Some(line)) => println!("{line}"),
            Ok(None) => {}
            Err(error) => report(&message, &error),
        }
    }
}

async fn print_all(mut messages: UnboundedReceiver<Message>) {
    let mut reader = Messages::default();
    let (mut read, mut failed) = (0_u64, 0_u64);
    while let Some(message) = messages.recv().await {
        match reader.read(&message) {
            Ok(decoded) => {
                read += 1;
                println!("{}", decoded.line(LINE));
            }
            Err(error) => {
                failed += 1;
                report(&message, &error);
            }
        }
    }
    eprintln!("{read} messages read, {failed} failed");
}

fn report(message: &Message, error: &str) {
    eprintln!("{:?} {:?}: {error}", message.direction, message.stream);
}
