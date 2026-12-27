//! The player's side of the 2D world connection: a WebSocket on its own thread, used by the
//! desktop client, the crowd tool and the tests.
//!
//! After a network error or a server restart it reconnects by itself every second. After
//! [`ServerMsg::Closed`] it stops: the server ended the session on purpose.

use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::Duration;

use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Error, Message, WebSocket};

use crate::packet::{Picture, Update};
use crate::world_msg::{ClientMsg, ServerMsg};

/// How long the thread waits for incoming data before it looks for inputs to send.
const POLL: Duration = Duration::from_millis(10);

/// Pause before connecting again.
const RECONNECT: Duration = Duration::from_secs(1);

/// An open (or reconnecting) world connection. Dropping it leaves the world.
pub struct WorldConn {
    tx: Sender<ClientMsg>,
    rx: Receiver<ServerMsg>,
    online: Arc<AtomicBool>,
}

/// Why a connection ended.
enum End {
    /// The owner dropped [`WorldConn`], or the server closed the session.
    Finished,
    /// Network trouble: try again.
    Lost,
}

impl WorldConn {
    /// Starts connecting in the background.
    ///
    /// **Inputs:** `game` – game server base URL (`http://host:port`); `realm`; `token` – session
    /// token; `character_id`; `wake` – called after every received message (e.g. to repaint).
    /// **Output:** the connection.
    pub fn open(
        game: &str,
        realm: &str,
        token: &str,
        character_id: i64,
        wake: impl Fn() + Send + 'static,
    ) -> WorldConn {
        let url = format!(
            "{}/realms/{realm}/world",
            game.replacen("http", "ws", 1).trim_end_matches('/')
        );
        let join = ClientMsg::Join {
            token: token.to_string(),
            character_id,
        };
        let (tx, inputs) = channel();
        let (out, rx) = channel();
        let online = Arc::new(AtomicBool::new(false));
        let flag = online.clone();
        std::thread::spawn(move || {
            loop {
                let end = session(&url, &join, &inputs, &out, &flag, &wake);
                flag.store(false, Ordering::Relaxed);
                wake();
                if matches!(end, End::Finished) {
                    return;
                }
                std::thread::sleep(RECONNECT);
                // Inputs made while offline are old news; an owner that is gone ends the thread.
                loop {
                    match inputs.try_recv() {
                        Ok(_) => {}
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => return,
                    }
                }
            }
        });
        WorldConn { tx, rx, online }
    }

    /// Sends an input. **Inputs:** `msg`. **Output:** none (ignored while disconnected).
    pub fn send(&self, msg: ClientMsg) {
        let _ = self.tx.send(msg);
    }

    /// The next message if one has arrived. **Inputs:** `self`. **Output:** the message.
    pub fn try_recv(&self) -> Option<ServerMsg> {
        self.rx.try_recv().ok()
    }

    /// Waits for the next message. **Inputs:** `timeout`. **Output:** the message, or `None`.
    pub fn recv(&self, timeout: Duration) -> Option<ServerMsg> {
        self.rx.recv_timeout(timeout).ok()
    }

    /// Whether the connection is up. **Inputs:** `self`. **Output:** `false` while reconnecting.
    pub fn online(&self) -> bool {
        self.online.load(Ordering::Relaxed)
    }
}

/// Makes reads return after [`POLL`], so one thread can both read and write.
///
/// **Inputs:** `ws`. **Output:** none.
fn set_poll(ws: &WebSocket<MaybeTlsStream<TcpStream>>) {
    if let MaybeTlsStream::Plain(tcp) = ws.get_ref() {
        let _ = tcp.set_read_timeout(Some(POLL));
        let _ = tcp.set_nodelay(true);
    }
}

/// Encodes a message. **Inputs:** `msg`. **Output:** a text frame.
fn frame(msg: &ClientMsg) -> Message {
    Message::text(serde_json::to_string(msg).expect("client messages are valid JSON"))
}

/// Runs one connection until it ends.
///
/// **Inputs:** `url`; `join` – first message; `inputs` – from the owner; `out` – to the owner;
/// `online` – set while connected; `wake` – called after each message.
/// **Output:** why it ended.
fn session(
    url: &str,
    join: &ClientMsg,
    inputs: &Receiver<ClientMsg>,
    out: &Sender<ServerMsg>,
    online: &AtomicBool,
    wake: &impl Fn(),
) -> End {
    let Ok((mut ws, _)) = tungstenite::connect(url) else {
        return End::Lost;
    };
    set_poll(&ws);
    if ws.send(frame(join)).is_err() {
        return End::Lost;
    }
    online.store(true, Ordering::Relaxed);
    let mut picture = Picture::default();
    loop {
        loop {
            match inputs.try_recv() {
                Ok(msg) => {
                    if ws.send(frame(&msg)).is_err() {
                        return End::Lost;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // The closing frame needs a flush, but not the server's answer.
                    let _ = ws.close(None);
                    let _ = ws.flush();
                    return End::Finished;
                }
            }
        }
        match ws.read() {
            Ok(Message::Text(text)) => {
                // A message this version doesn't know is skipped, not fatal.
                if let Ok(msg) = serde_json::from_str::<ServerMsg>(&text) {
                    let closed = matches!(msg, ServerMsg::Closed { .. });
                    let gone = out.send(msg).is_err();
                    wake();
                    if closed || gone {
                        return End::Finished;
                    }
                }
            }
            Ok(Message::Binary(packet)) => {
                let Some(update) = Update::decode(&packet) else {
                    continue;
                };
                let news = picture.apply(&update);
                // Also when it is old: the server may have missed the last confirmation.
                let confirm = ClientMsg::Confirm { tick: picture.tick };
                if ws.send(frame(&confirm)).is_err() {
                    return End::Lost;
                }
                if news {
                    if out.send(ServerMsg::Players(update)).is_err() {
                        return End::Finished;
                    }
                    wake();
                }
            }
            Ok(_) => {}
            Err(Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return End::Lost,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    /// After the server drops the connection the client joins again by itself; after `Closed` it
    /// stays away.
    #[test]
    fn reconnects_until_the_server_says_closed() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let game = format!("http://{}", listener.local_addr().unwrap());
        let conn = WorldConn::open(&game, "silverpine", "secret", 7, || {});
        let join = |ws: &mut WebSocket<TcpStream>| -> ClientMsg {
            serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap()
        };
        let expected = ClientMsg::Join {
            token: "secret".into(),
            character_id: 7,
        };

        let mut first = tungstenite::accept(listener.accept().unwrap().0).unwrap();
        assert_eq!(join(&mut first), expected);
        drop(first);

        let mut second = tungstenite::accept(listener.accept().unwrap().0).unwrap();
        assert_eq!(join(&mut second), expected, "joined again");
        let closed = ServerMsg::Closed {
            reason: "bye".into(),
        };
        let text = serde_json::to_string(&closed).unwrap();
        second.send(Message::text(text)).unwrap();
        let got = conn.recv(Duration::from_secs(5));
        assert!(matches!(got, Some(ServerMsg::Closed { .. })), "{got:?}");

        listener.set_nonblocking(true).unwrap();
        std::thread::sleep(RECONNECT + Duration::from_millis(300));
        assert!(listener.accept().is_err(), "no third attempt");
        assert!(!conn.online());
    }
}
