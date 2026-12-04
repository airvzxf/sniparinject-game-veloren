# Veloren Nemesis Edition - Game

> **For educational purposes.** This project is for learning how network
> protocols work. Use it only with your own computers, servers and accounts, or
> with the permission of their owners, and follow the rules of the game.

Read the network messages of [Veloren Nemesis Edition][game]. It is a companion
of [SniParInject][sniparinject]: this game compresses its messages, so it needs
its own program to read them.

This project is work in progress. It prints the chat, or every message.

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

To try it without the game, with a server that runs with `--no-auth`:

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
