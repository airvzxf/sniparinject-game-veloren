//! The proxy of sniparinject between the game and its server, with the bridge
//! that turns the frames of the game into packets. It prints the messages,
//! changes the chat with the orders that you write and, with `--bot`, hunts.

use common::{assets::ASSETS_PATH, comp::Body};
use sniparinject::{
    Settings, Value,
    proxy::{Injector, Proxy},
    validate_settings,
};
use sniparinject_game_veloren::{
    bot::species,
    bridge,
    edit::{Order, say, show},
    hooks::{ChatLines, ChatRules, Hunt, MessageLines, Player, SharedRules, inject},
};
use std::{env, io, process::ExitCode, sync::PoisonError, thread};

const USAGE: &str = "Usage: sniparinject-game-veloren [--all] [--bot] SETTINGS
Example: sniparinject-game-veloren src/settings.yml";

/// The longest line of a message.
const LINE: usize = 500;

/// What the program does besides the chat.
#[derive(Clone, Copy, Default)]
struct Options {
    /// Print every message.
    all: bool,
    /// Follow the game, to play when the user orders it.
    bot: bool,
}

fn main() -> ExitCode {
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
    let [path] = arguments.as_slice() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if options.all || options.bot {
        // Without the assets, this stops here and tells where it looked.
        eprintln!("Assets of the game: {}", ASSETS_PATH.display());
    }
    match run(path, options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// An option of the settings, such as an address.
fn option(settings: &Settings, section: &str, name: &str) -> Result<String, String> {
    let value = settings
        .section(section)
        .and_then(|section| section.as_map().get_str(name))
        .map(Value::py_str)
        .unwrap_or_default();
    if value.is_empty() {
        return Err(format!("The settings need {section}.{name}."));
    }
    Ok(value)
}

fn run(path: &str, options: Options) -> Result<(), String> {
    let settings = Settings::load(path)?;
    validate_settings(settings.root())?;
    let game = option(&settings, "Bridge", "game")?;
    let server = option(&settings, "Bridge", "server")?;
    let proxy_address = option(&settings, "Proxy", "listen")?;
    let server_half = format!(
        "{}:{}",
        option(&settings, "Server", "ip")?,
        option(&settings, "Server", "port")?
    );

    let mut proxy = Proxy::new(settings)?;
    let rules = SharedRules::default();
    let hunt = Hunt::default();
    if options.bot {
        proxy.add_filter(Player::new(hunt.clone(), proxy.injector("bot")));
    }
    proxy.add_filter(ChatRules(rules.clone()));
    if options.all {
        proxy.add_hook(MessageLines::new(LINE, Box::new(|line| println!("{line}"))));
    } else {
        proxy.add_hook(ChatLines::new(Box::new(|line| println!("{line}"))));
    }
    let orders = Orders {
        rules,
        hunt,
        injector: proxy.injector("orders"),
        bot: options.bot,
    };
    thread::spawn(move || orders.read());

    let runtime = tokio::runtime::Runtime::new()
        .map_err(|error| format!("The bridge can not start: {error}"))?;
    runtime.spawn(async move {
        if let Err(error) = bridge::server(&server_half, &server).await {
            eprintln!("The bridge to the server stopped: {error}");
        }
    });
    runtime.spawn(async move {
        eprintln!("Connect the game to {game}");
        if let Err(error) = bridge::client(&game, &proxy_address).await {
            eprintln!("The bridge to the game stopped: {error}");
        }
    });
    proxy.run()
}

/// Obeys the orders that the user writes.
struct Orders {
    rules: SharedRules,
    hunt: Hunt,
    injector: Injector,
    bot: bool,
}

impl Orders {
    fn read(&self) {
        for line in io::stdin().lines().map_while(Result::ok) {
            match Order::parse(&line) {
                Ok(Order::Hunt(_)) if !self.bot => eprintln!("To hunt, start with --bot"),
                Ok(order) => self.obey(order),
                Err(error) => eprintln!("{error}"),
            }
        }
    }

    fn obey(&self, order: Order) {
        let message = match order {
            Order::Say(text) => say(&text),
            Order::Show(text) => show(&text),
            Order::Drop(text) => return self.rule(text, None),
            Order::Change(old, new) => return self.rule(old, Some(new)),
            Order::Hunt(names) => {
                match names.iter().map(|name| species(name)).collect() {
                    Ok(bodies) => self.hunt(Some(bodies)),
                    Err(error) => eprintln!("{error}"),
                }
                return;
            }
            Order::Rest => return self.hunt(None),
        };
        if let Err(error) = inject(&self.injector, &message) {
            eprintln!("{error}");
        }
    }

    fn hunt(&self, species: Option<Vec<Body>>) {
        *self.hunt.write().unwrap_or_else(PoisonError::into_inner) = species;
    }

    fn rule(&self, old: String, new: Option<String>) {
        let mut rules = self.rules.write().unwrap_or_else(PoisonError::into_inner);
        rules.add(old, new);
    }
}
