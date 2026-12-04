//! A proxy between the game and its server that prints the messages, and
//! changes the chat with the orders that you write.

use common::{assets::ASSETS_PATH, comp::Body};
use sniparinject_game_veloren::{
    bot::{Bot, species},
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
    time::Instant,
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
    /// What the bot hunts while it plays. Empty is everything.
    hunt: RwLock<Option<Vec<Body>>>,
}

/// What the program does besides the chat.
#[derive(Clone, Copy, Default)]
struct Options {
    /// Print every message.
    all: bool,
    /// Follow the game, to play when the user orders it.
    bot: bool,
}

impl Control {
    fn obey(&self, order: Order) {
        match order {
            Order::Say(text) => self.inject(&say(&text)),
            Order::Show(text) => self.inject(&show(&text)),
            Order::Drop(text) => self.rule(text, None),
            Order::Change(old, new) => self.rule(old, Some(new)),
            Order::Hunt(names) => match names.iter().map(|name| species(name)).collect() {
                Ok(bodies) => self.hunt(Some(bodies)),
                Err(error) => eprintln!("{error}"),
            },
            Order::Rest => self.hunt(None),
        }
    }

    fn hunt(&self, species: Option<Vec<Body>>) {
        *self.hunt.write().unwrap_or_else(PoisonError::into_inner) = species;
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
    let mut options = Options::default();
    arguments.retain(|argument| {
        match argument.as_str() {
            "--all" => options.all = true,
            "--bot" => options.bot = true,
            _ => return true,
        }
        false
    });
    let [listen, server] = arguments.as_slice() else {
        eprintln!("Usage: sniparinject-game-veloren [--all] [--bot] LISTEN_ADDRESS SERVER_ADDRESS");
        eprintln!("Example: sniparinject-game-veloren 127.0.0.1:14104 127.0.0.1:14004");
        return ExitCode::from(2);
    };
    if options.all || options.bot {
        // Without the assets, this stops here and tells where it looked.
        eprintln!("Assets of the game: {}", ASSETS_PATH.display());
    }
    match run(listen, server, options).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(listen: &str, server: &str, options: Options) -> io::Result<()> {
    let listener = TcpListener::bind(listen).await?;
    eprintln!("Connect the game to {listen}");
    let control = Arc::new(Control::default());
    let orders = Arc::clone(&control);
    thread::spawn(move || {
        for line in io::stdin().lines().map_while(Result::ok) {
            match Order::parse(&line) {
                Ok(Order::Hunt(_)) if !options.bot => eprintln!("To hunt, start with --bot"),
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
            if let Err(error) = connection(client, &server, options, &control).await {
                eprintln!("{address}: {error}");
            }
            eprintln!("{address} disconnected");
        });
    }
}

async fn connection(
    client: TcpStream,
    server: &str,
    options: Options,
    control: &Control,
) -> io::Result<()> {
    let (tap, messages, injector) = tap();
    control
        .games
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(injector.clone());
    let bot = options.bot.then(|| Mutex::new(Bot::default()));
    let printer = tokio::spawn(async move {
        if options.all {
            print_all(messages).await;
        } else {
            print_chat(messages).await;
        }
    });
    let edit = |message: &Message| {
        let Some(bot) = &bot else {
            return control.edit(message);
        };
        let mut bot = bot.lock().unwrap_or_else(PoisonError::into_inner);
        let hunt = control.hunt.read().unwrap_or_else(PoisonError::into_inner);
        match bot.play(message, hunt.as_deref(), Instant::now()) {
            Ok(turn) => {
                for message in turn.inject {
                    // The proxy ends soon when this fails.
                    let _ = injector.send(message);
                }
                match turn.action {
                    Action::Keep => control.edit(message),
                    action => action,
                }
            }
            Err(error) => {
                report(message, &error);
                Action::Keep
            }
        }
    };
    let result = proxy(client, server, tap, edit).await;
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
