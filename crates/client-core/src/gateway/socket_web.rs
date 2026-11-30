//! Browser WebSocket transport (`web_sys::WebSocket`).

use super::SocketEvent;
use crate::error::{ClientError, Result};
use futures::StreamExt;
use futures::channel::mpsc;
use futures::stream::LocalBoxStream;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

pub(crate) type SocketRx = LocalBoxStream<'static, SocketEvent>;

pub(crate) struct SocketTx {
    ws: web_sys::WebSocket,
    _on_message: Closure<dyn FnMut(web_sys::MessageEvent)>,
    _on_close: Closure<dyn FnMut(web_sys::CloseEvent)>,
    _on_error: Closure<dyn FnMut(web_sys::Event)>,
    _on_open: Closure<dyn FnMut(web_sys::Event)>,
}

impl SocketTx {
    pub async fn send_text(&mut self, text: String) -> Result<()> {
        self.ws
            .send_with_str(&text)
            .map_err(|_| ClientError::Gateway("send failed".into()))
    }

    pub async fn close(self, code: u16, reason: &str) {
        let _ = self.ws.close_with_code_and_reason(code, reason);
    }
}

impl Drop for SocketTx {
    fn drop(&mut self) {
        self.ws.set_onmessage(None);
        self.ws.set_onclose(None);
        self.ws.set_onerror(None);
        self.ws.set_onopen(None);
        // CONNECTING (0) or OPEN (1): drop the connection without a close
        // handshake from our side being awaited.
        if self.ws.ready_state() <= 1 {
            let _ = self.ws.close();
        }
    }
}

enum Raw {
    Open,
    Event(SocketEvent),
}

pub(crate) async fn connect(url: &str) -> Result<(SocketTx, SocketRx)> {
    let ws = web_sys::WebSocket::new(url)
        .map_err(|_| ClientError::Gateway(format!("invalid gateway url {url}")))?;
    ws.set_binary_type(web_sys::BinaryType::Arraybuffer);
    let (tx, mut rx) = mpsc::unbounded::<Raw>();

    let on_message = {
        let tx = tx.clone();
        Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |e: web_sys::MessageEvent| {
            let data = e.data();
            let ev = if let Some(s) = data.as_string() {
                SocketEvent::Text(s)
            } else if let Ok(buf) = data.dyn_into::<js_sys::ArrayBuffer>() {
                SocketEvent::Binary(js_sys::Uint8Array::new(&buf).to_vec())
            } else {
                return;
            };
            let _ = tx.unbounded_send(Raw::Event(ev));
        })
    };
    let on_close = {
        let tx = tx.clone();
        Closure::<dyn FnMut(web_sys::CloseEvent)>::new(move |e: web_sys::CloseEvent| {
            let _ = tx.unbounded_send(Raw::Event(SocketEvent::Closed {
                code: Some(e.code()),
                reason: e.reason(),
            }));
        })
    };
    let on_error = {
        let tx = tx.clone();
        Closure::<dyn FnMut(web_sys::Event)>::new(move |_e: web_sys::Event| {
            let _ = tx.unbounded_send(Raw::Event(SocketEvent::Error("socket error".into())));
        })
    };
    let on_open = {
        let tx = tx.clone();
        Closure::<dyn FnMut(web_sys::Event)>::new(move |_e: web_sys::Event| {
            let _ = tx.unbounded_send(Raw::Open);
        })
    };
    ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
    ws.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
    let sock = SocketTx {
        ws,
        _on_message: on_message,
        _on_close: on_close,
        _on_error: on_error,
        _on_open: on_open,
    };

    // Wait for open (or the first failure).
    loop {
        match rx.next().await {
            Some(Raw::Open) => break,
            Some(Raw::Event(SocketEvent::Closed { code, reason })) => {
                return Err(ClientError::Gateway(format!(
                    "connect failed ({}): {reason}",
                    code.unwrap_or(0)
                )));
            }
            Some(Raw::Event(SocketEvent::Error(e))) => {
                return Err(ClientError::Gateway(format!("connect failed: {e}")));
            }
            Some(Raw::Event(_)) => {}
            None => return Err(ClientError::Gateway("connect aborted".into())),
        }
    }
    let stream = rx.filter_map(|r| async move {
        match r {
            Raw::Event(e) => Some(e),
            Raw::Open => None,
        }
    });
    Ok((sock, stream.boxed_local()))
}
