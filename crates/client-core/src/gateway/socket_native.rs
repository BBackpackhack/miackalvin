//! Native WebSocket transport (tokio-tungstenite).

use super::SocketEvent;
use crate::error::{ClientError, Result};
use futures::stream::{SplitSink, StreamExt};
use futures::{SinkExt, Stream};
use std::pin::Pin;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub(crate) type SocketRx = Pin<Box<dyn Stream<Item = SocketEvent> + Send>>;

pub(crate) struct SocketTx {
    sink: SplitSink<Ws, Message>,
}

impl SocketTx {
    pub async fn send_text(&mut self, text: String) -> Result<()> {
        self.sink
            .send(Message::Text(text.into()))
            .await
            .map_err(|e| ClientError::Gateway(e.to_string()))
    }

    pub async fn close(mut self, code: u16, reason: &str) {
        let _ = self
            .sink
            .send(Message::Close(Some(CloseFrame {
                code: CloseCode::from(code),
                reason: reason.to_string().into(),
            })))
            .await;
        let _ = self.sink.close().await;
    }
}

pub(crate) async fn connect(url: &str) -> Result<(SocketTx, SocketRx)> {
    let (ws, _resp) = tokio_tungstenite::connect_async(url)
        .await
        .map_err(|e| ClientError::Gateway(format!("connect failed: {e}")))?;
    let (sink, stream) = ws.split();
    let rx = stream.filter_map(|m| async move {
        match m {
            Ok(Message::Text(t)) => Some(SocketEvent::Text(t.to_string())),
            Ok(Message::Binary(b)) => Some(SocketEvent::Binary(b.to_vec())),
            Ok(Message::Close(frame)) => Some(SocketEvent::Closed {
                code: frame.as_ref().map(|f| u16::from(f.code)),
                reason: frame.map(|f| f.reason.to_string()).unwrap_or_default(),
            }),
            Ok(_) => None,
            Err(e) => Some(SocketEvent::Error(e.to_string())),
        }
    });
    Ok((SocketTx { sink }, Box::pin(rx)))
}
