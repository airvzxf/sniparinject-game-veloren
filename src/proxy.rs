//! The connection between the game and its server.

use crate::decoder::Tap;
use bytes::BytesMut;
use std::io;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc::UnboundedSender,
};

/// Connect the game to its server, with a copy of every byte to the decoder.
///
/// # Errors
///
/// When the server does not answer or one of the connections breaks.
pub async fn proxy(client: TcpStream, server: &str, tap: Tap) -> io::Result<()> {
    let server = TcpStream::connect(server).await?;
    client.set_nodelay(true)?;
    server.set_nodelay(true)?;
    let (client_read, client_write) = client.into_split();
    let (server_read, server_write) = server.into_split();
    tokio::try_join!(
        forward(client_read, server_write, tap.to_server),
        forward(server_read, client_write, tap.to_client),
    )?;
    Ok(())
}

async fn forward(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    tap: UnboundedSender<BytesMut>,
) -> io::Result<()> {
    let mut buffer = BytesMut::with_capacity(1 << 16);
    while from.read_buf(&mut buffer).await? > 0 {
        let chunk = buffer.split();
        // The game goes on even if the decoder stopped.
        let _ = tap.send(chunk.clone());
        to.write_all(&chunk).await?;
        buffer.reserve(1 << 16);
    }
    to.shutdown().await
}
