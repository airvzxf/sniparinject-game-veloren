# Veloren Nemesis Edition - Game

> **For educational purposes.** This project is for learning how network
> protocols work. Use it only with your own computers, servers and accounts, or
> with the permission of their owners, and follow the rules of the game.

[![Watch the video: 4 sheep vs 1 bot][video-image]][video-link]

Read, change, drop and inject the network messages of
[Veloren Nemesis Edition][game] with [SniParInject][sniparinject]. The game
compresses its messages and sends them in frames of its own, so this program
adds a bridge that turns them into the packets of SniParInject and back.

This project is work in progress. It prints the chat, or every message, it edits
the chat, and it has a bot that hunts.

## Run it

The game connects to the bridge, the bridge sends the packets through the proxy
of SniParInject, and the other half of the bridge talks to the server. All of
them run in one program, which does not need root:

```text
game -> bridge (14104) -> SniParInject (14105) -> bridge (14106) -> server (14004)
```

SniParInject needs the library `libpcap` to build: install `libpcap-dev` on
Debian and Ubuntu, or `libpcap` on Arch.

```bash
git clone https://github.com/airvzxf/sniparinject-game-veloren.git
cd sniparinject-game-veloren || exit 123
cargo run -- src/settings.yml
```

Then connect the game to `127.0.0.1:14104`. The addresses are in
[`src/settings.yml`](src/settings.yml): `Bridge.game` is where the game
connects, `Bridge.server` is your server, and `Proxy.listen` and `Server` are
the two ports between the bridge and SniParInject. It works with TCP
connections, which the game does not encrypt; it does not read QUIC.

SniParInject prints every packet that it sees, with its title, length and data,
and every packet that a filter drops, changes or injects. This program adds the
chat:

```text
-> hello
<- [world] Ana: hello
```

`->` is what your game sends and `<-` is what the server sends. The settings
also tell SniParInject which messages to hide, like the terrain and the
positions, which arrive many times per second: change `display_message` to see
them.

To print every message as the game reads it, add `--all`. The items travel as
the name of their file, so it needs the `assets` folder of the game:

```bash
VELOREN_ASSETS=/path/to/veloren-nemesis/assets \
  cargo run -- --all src/settings.yml
```

```text
-> Register(ClientRegister { token_or_username: "Ana", locale: Some("en") })
<- RegisterAnswer(Ok(()))
```

Long messages are cut.

### Edit the chat

While the program runs, write an order in its terminal and press Enter:

| Order | What it does |
|-------|--------------|
| `say hello` | The server gets `hello` as if you wrote it in the game. With `/` it is a command. |
| `show hello` | Only your game shows `hello`, as if the server sent it. |
| `drop bad` | The chat messages that contain `bad` do not arrive, both ways. |
| `change cat => dog` | Writes `dog` instead of `cat` in the chat messages, both ways. |

The messages are printed as they are after the changes. To edit the other
messages of the game, add your own `Filter` to the `Proxy` of SniParInject, as
`hooks::ChatRules` does, and send new messages with its `Injector`, as
`hooks::inject` does.

### Let the bot hunt

Use it only in your own server. Add `--bot`, which also needs the `assets` folder
of the game, enter the world and write these orders in the terminal:

| Order | What it does |
|-------|--------------|
| `hunt` | The bot plays: it looks for wild animals and enemies, attacks them, picks up what they drop, and comes back when it dies. |
| `hunt sheep boar` | The same, but it hunts only these species. They have the names that `/spawn` uses. |
| `rest` | You play again. |

```bash
VELOREN_ASSETS=/path/to/veloren-nemesis/assets \
  cargo run --release -- --bot src/settings.yml
```

The bot reads the terrain and finds its way like the creatures of the game. It
forgets the creatures that it cannot reach, like the birds in the air, and the
groups that kill it. It does not hunt the animals of the towns, except the sheep
for their wool, and does not attack when it could hit the others or the people.
Without `--release` it is slow, and the game waits for it.

### Try it without the game

With a server that runs with `--no-auth`:

```bash
cargo run --example say -- 127.0.0.1:14104 Ana hello
```

It connects to the bridge, so the program must be running.

## When the game changes

The messages come from the source code of the game, at the commit in
`Cargo.toml`. The server needs the same messages. To follow a new version,
change every `rev` in `Cargo.toml` to its commit, and the version in
`rust-toolchain.toml` if the game changed it. Then build again.

## License

[AGPL-3.0-or-later](LICENSE). The game is GPL-3.0-or-later.

[game]: https://gitlab.com/airvzxf/veloren-nemesis
[sniparinject]: https://github.com/airvzxf/sniparinject
[video-image]: docs/images/video.jpg
[video-link]: https://youtu.be/eOVZ6kJQiH8
