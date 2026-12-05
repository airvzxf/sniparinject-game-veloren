# Veloren Nemesis Edition - Game

> **For educational purposes.** This project is for learning how network
> protocols work. Use it only with your own computers, servers and accounts, or
> with the permission of their owners, and follow the rules of the game.

[![Watch the video: 4 sheep vs 1 bot][video-image]][video-link]

Read, change, drop and inject the network messages of
[Veloren Nemesis Edition][game]. It is a companion of
[SniParInject][sniparinject]: this game compresses its messages, so it needs its
own program.

This project is work in progress. It prints the chat, or every message, it edits
the chat, and it has a bot that hunts.

## Run it

It is a proxy: the game connects to it, and it connects to the server. It does
not need root.

```bash
git clone https://github.com/airvzxf/sniparinject-game-veloren.git
cd sniparinject-game-veloren || exit 123
cargo run -- 127.0.0.1:14104 127.0.0.1:14004
```

The first address is where the proxy listens, and the second one is your
server. Then connect the game to `127.0.0.1:14104`. It works with TCP
connections, which the game does not encrypt; it does not read QUIC.

```text
-> hello
<- [world] Ana: hello
```

`->` is what your game sends and `<-` is what the server sends.

To print every message, add `--all`. The items travel as the name of their
file, so it needs the `assets` folder of the game:

```bash
VELOREN_ASSETS=/path/to/veloren-nemesis/assets \
  cargo run -- --all 127.0.0.1:14104 127.0.0.1:14004
```

```text
-> Register(ClientRegister { token_or_username: "Ana", locale: Some("en") })
<- RegisterAnswer(Ok(()))
```

Long messages are cut. When the game disconnects, it tells how many messages it
read and how many failed.

### Edit the chat

While the proxy runs, write an order in its terminal and press Enter:

| Order | What it does |
|-------|--------------|
| `say hello` | The server gets `hello` as if you wrote it in the game. With `/` it is a command. |
| `show hello` | Only your game shows `hello`, as if the server sent it. |
| `drop bad` | The chat messages that contain `bad` do not arrive, both ways. |
| `change cat => dog` | Writes `dog` instead of `cat` in the chat messages, both ways. |

The proxy prints the messages as they are after the changes. To edit the other
messages of the game, use the library: `proxy::proxy` asks your function what to
do with every message, and `proxy::Injector` sends new ones.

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
  cargo run --release -- --bot 127.0.0.1:14104 127.0.0.1:14004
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
