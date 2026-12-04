//! Connect to a server without authentication and say something in the chat.

use common::comp::Content;
use common_net::msg::{
    ClientGeneral, ClientRegister, ClientType, PingMsg, ServerInfo, ServerRegisterAnswer,
};
use network::{ConnectAddr, Network, Pid};
use std::{env, error::Error, sync::Arc, time::Duration};
use tokio::runtime::Runtime;

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let [address, name, text] = arguments.as_slice() else {
        return Err("Usage: say SERVER_ADDRESS PLAYER_NAME TEXT".into());
    };
    let runtime = Arc::new(Runtime::new()?);
    runtime.block_on(say(&runtime, address, name, text))
}

async fn say(
    runtime: &Runtime,
    address: &str,
    name: &str,
    text: &str,
) -> Result<(), Box<dyn Error>> {
    let network = Network::new(Pid::new(), runtime);
    let mut participant = network.connect(ConnectAddr::Tcp(address.parse()?)).await?;
    let general = participant.opened().await?;
    let ping = participant.opened().await?;
    let mut register = participant.opened().await?;
    let _character_screen = participant.opened().await?;
    let _in_game = participant.opened().await?;
    let _terrain = participant.opened().await?;

    register.send(ClientType::ChatOnly)?;
    let info: ServerInfo = register.recv().await?;
    println!("Connected to {}", info.name);
    ping.send(PingMsg::Ping)?;
    register.send(ClientRegister {
        token_or_username: name.to_owned(),
        locale: None,
    })?;
    register
        .recv::<ServerRegisterAnswer>()
        .await?
        .map_err(|error| format!("{error:?}"))?;

    tokio::time::sleep(Duration::from_secs(2)).await;
    general.send(ClientGeneral::ChatMsg(Content::Plain(text.to_owned())))?;
    general.send(ClientGeneral::Command(
        "world".to_owned(),
        vec![text.to_owned()],
    ))?;
    tokio::time::sleep(Duration::from_secs(3)).await;
    general.send(ClientGeneral::Terminate)?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    Ok(())
}
