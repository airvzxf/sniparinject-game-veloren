//! A proxy between the game and its server that prints the chat.

use sniparinject_game_veloren::{chat::Chat, decoder, proxy::proxy};
use std::{env, io, process::ExitCode};
use tokio::net::{TcpListener, TcpStream};

#[tokio::main]
async fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let [listen, server] = arguments.as_slice() else {
        eprintln!("Usage: sniparinject-game-veloren LISTEN_ADDRESS SERVER_ADDRESS");
        eprintln!("Example: sniparinject-game-veloren 127.0.0.1:14104 127.0.0.1:14004");
        return ExitCode::from(2);
    };
    match run(listen, server).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(listen: &str, server: &str) -> io::Result<()> {
    let listener = TcpListener::bind(listen).await?;
    eprintln!("Connect the game to {listen}");
    loop {
        let (client, address) = listener.accept().await?;
        let server = server.to_owned();
        tokio::spawn(async move {
            eprintln!("{address} connected");
            if let Err(error) = connection(client, &server).await {
                eprintln!("{address}: {error}");
            }
            eprintln!("{address} disconnected");
        });
    }
}

async fn connection(client: TcpStream, server: &str) -> io::Result<()> {
    let (tap, mut messages) = decoder::tap();
    let printer = tokio::spawn(async move {
        let mut chat = Chat::default();
        while let Some(message) = messages.recv().await {
            match chat.read(&message) {
                Ok(Some(line)) => println!("{line}"),
                Ok(None) => {}
                Err(error) => eprintln!("{:?} {:?}: {error}", message.direction, message.stream),
            }
        }
    });
    let result = proxy(client, server, tap).await;
    let _ = printer.await;
    result
}
