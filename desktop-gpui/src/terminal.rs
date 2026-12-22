use crate::api::Repository;
use anyhow::Result;
use serde::Deserialize;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;
use tungstenite::client::IntoClientRequest;
use tungstenite::{Message, connect};

#[derive(Debug, Clone)]
pub enum TerminalEvent {
    Ready { shell: String, path: String },
    Output(String),
    RepoUpdated(Repository),
    Error(String),
    Closed,
}

enum TerminalCommand {
    Input(String),
    Resize { cols: u16, rows: u16 },
    Close,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ServerEvent {
    Ready {
        #[serde(default)]
        shell: String,
        #[serde(default)]
        path: String,
    },
    Repo {
        repo: Repository,
    },
    Error {
        message: String,
    },
    Exit,
}

/// Interactive WebSocket PTY session connected to MulitGit's `/api/terminal` endpoint.
pub struct TerminalSession {
    cmd_tx: Sender<TerminalCommand>,
    pub event_rx: Receiver<TerminalEvent>,
}

impl TerminalSession {
    pub fn connect(ws_url: String, origin_url: String) -> Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<TerminalCommand>();
        let (event_tx, event_rx) = mpsc::channel::<TerminalEvent>();

        thread::spawn(move || {
            let mut request = match ws_url.into_client_request() {
                Ok(req) => req,
                Err(err) => {
                    let _ = event_tx.send(TerminalEvent::Error(format!("无效的终端地址: {err}")));
                    let _ = event_tx.send(TerminalEvent::Closed);
                    return;
                }
            };
            if let Ok(origin) = origin_url.parse() {
                request.headers_mut().insert("Origin", origin);
            }

            let (mut socket, _) = match connect(request) {
                Ok(pair) => pair,
                Err(err) => {
                    let _ = event_tx.send(TerminalEvent::Error(format!("连接终端失败: {err}")));
                    let _ = event_tx.send(TerminalEvent::Closed);
                    return;
                }
            };

            // Set non-blocking read timeout so outbound commands are flushed promptly.
            if let tungstenite::stream::MaybeTlsStream::Plain(stream) = socket.get_mut() {
                let _ = stream.set_read_timeout(Some(Duration::from_millis(40)));
            }

            let _ = socket.send(Message::Text(
                serde_json::json!({ "type": "resize", "cols": 100, "rows": 28 })
                    .to_string()
                    .into(),
            ));

            loop {
                while let Ok(cmd) = cmd_rx.try_recv() {
                    match cmd {
                        TerminalCommand::Input(data) => {
                            let payload = serde_json::json!({ "type": "input", "data": data });
                            if socket.send(Message::Text(payload.to_string().into())).is_err() {
                                let _ = event_tx.send(TerminalEvent::Closed);
                                return;
                            }
                        }
                        TerminalCommand::Resize { cols, rows } => {
                            let payload =
                                serde_json::json!({ "type": "resize", "cols": cols, "rows": rows });
                            let _ = socket.send(Message::Text(payload.to_string().into()));
                        }
                        TerminalCommand::Close => {
                            let _ = socket.close(None);
                            let _ = event_tx.send(TerminalEvent::Closed);
                            return;
                        }
                    }
                }

                match socket.read() {
                    Ok(Message::Binary(bytes)) => {
                        let text = strip_ansi(&String::from_utf8_lossy(&bytes));
                        if !text.is_empty() {
                            let _ = event_tx.send(TerminalEvent::Output(text));
                        }
                    }
                    Ok(Message::Text(text)) => {
                        if let Ok(evt) = serde_json::from_str::<ServerEvent>(text.as_str()) {
                            match evt {
                                ServerEvent::Ready { shell, path } => {
                                    let _ = event_tx.send(TerminalEvent::Ready { shell, path });
                                }
                                ServerEvent::Repo { repo } => {
                                    let _ = event_tx.send(TerminalEvent::RepoUpdated(repo));
                                }
                                ServerEvent::Error { message } => {
                                    let _ = event_tx.send(TerminalEvent::Error(message));
                                }
                                ServerEvent::Exit => {
                                    let _ = event_tx.send(TerminalEvent::Closed);
                                    return;
                                }
                            }
                        }
                    }
                    Ok(Message::Ping(payload)) => {
                        let _ = socket.send(Message::Pong(payload));
                    }
                    Ok(Message::Close(_)) => {
                        let _ = event_tx.send(TerminalEvent::Closed);
                        return;
                    }
                    Ok(_) => {}
                    Err(tungstenite::Error::Io(ref io_err))
                        if io_err.kind() == std::io::ErrorKind::WouldBlock
                            || io_err.kind() == std::io::ErrorKind::TimedOut => {}
                    Err(err) => {
                        let _ = event_tx.send(TerminalEvent::Error(format!("终端连接中断: {err}")));
                        let _ = event_tx.send(TerminalEvent::Closed);
                        return;
                    }
                }
            }
        });

        Ok(Self { cmd_tx, event_rx })
    }

    pub fn send_input(&self, data: impl Into<String>) {
        let _ = self.cmd_tx.send(TerminalCommand::Input(data.into()));
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let _ = self.cmd_tx.send(TerminalCommand::Resize { cols, rows });
    }

    pub fn close(&self) {
        let _ = self.cmd_tx.send(TerminalCommand::Close);
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        self.close();
    }
}

/// Strips ANSI CSI/OSC escape sequences so PTY output renders cleanly in plain GPUI text blocks.
fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if ch != '\r' {
            out.push(ch);
        }
    }
    out
}
