//! A proxy between the game and its server that prints the messages, and
//! changes the chat with the orders that you write.

use common::assets::ASSETS_PATH;
use sniparinject_game_veloren::{
    chat::Chat,
    edit::{Order, Rules, say, show},
    messages::Messages,
    proxy::{Action, Injector, proxy, tap},
    wire::Message,
};
use std::{
    env, io,
    process::ExitCode,
    sync::{Arc, Mutex, PoisonError, RwLock},
    thread,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::mpsc::UnboundedReceiver,
};

/// The longest line of a message.
const LINE: usize = 500;

/// What the orders of the user change.
#[derive(Default)]
struct Control {
    rules: RwLock<Rules>,
    games: Mutex<Vec<Injector>>,
}

impl Control {
    fn obey(&self, order: Order) {
        match order {
            Order::Say(text) => self.inject(&say(&text)),
            Order::Show(text) => self.inject(&show(&text)),
            Order::Drop(text) => self.rule(text, None),
            Order::Change(old, new) => self.rule(old, Some(new)),
        }
    }

    fn rule(&self, old: String, new: Option<String>) {
        let mut rules = self.rules.write().unwrap_or_else(PoisonError::into_inner);
        rules.add(old, new);
    }

    fn inject(&self, message: &Message) {
        let mut games = self.games.lock().unwrap_or_else(PoisonError::into_inner);
        games.retain(|game| game.send(message.clone()));
        if games.is_empty() {
            eprintln!("No game is connected");
        }
    }

    fn edit(&self, message: &Message) -> Action {
        let rules = self.rules.read().unwrap_or_else(PoisonError::into_inner);
        rules.apply(message).unwrap_or_else(|error| {
            report(message, &error);
            Action::Keep
        })
    }
}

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
    let control = Arc::new(Control::default());
    let orders = Arc::clone(&control);
    thread::spawn(move || {
        for line in io::stdin().lines().map_while(Result::ok) {
            match Order::parse(&line) {
                Ok(order) => orders.obey(order),
                Err(error) => eprintln!("{error}"),
            }
        }
    });
    loop {
        let (client, address) = listener.accept().await?;
        let server = server.to_owned();
        let control = Arc::clone(&control);
        tokio::spawn(async move {
            eprintln!("{address} connected");
            if let Err(error) = connection(client, &server, all, &control).await {
                eprintln!("{address}: {error}");
            }
            eprintln!("{address} disconnected");
        });
    }
}

async fn connection(
    client: TcpStream,
    server: &str,
    all: bool,
    control: &Control,
) -> io::Result<()> {
    let (tap, messages, injector) = tap();
    control
        .games
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(injector);
    let printer = tokio::spawn(async move {
        if all {
            print_all(messages).await;
        } else {
            print_chat(messages).await;
        }
    });
    let result = proxy(client, server, tap, |message| control.edit(message)).await;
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
