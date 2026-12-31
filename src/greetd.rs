//! Minimal client for the greetd IPC protocol (see greetd-ipc(7)).
//!
//! Framing: a native-endian u32 payload length followed by a UTF-8 JSON
//! payload. Every login attempt opens its own connection, so a failed
//! attempt never leaves half-authenticated state behind.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Request<'a> {
    CreateSession { username: &'a str },
    PostAuthMessageResponse { response: Option<&'a str> },
    StartSession { cmd: Vec<String>, env: Vec<String> },
    CancelSession,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Response {
    Success,
    Error {
        error_type: ErrorType,
        description: String,
    },
    AuthMessage {
        auth_message_type: AuthMessageType,
        auth_message: String,
    },
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ErrorType {
    AuthError,
    Error,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum AuthMessageType {
    Visible,
    Secret,
    Info,
    Error,
}

/// Outcome of a login attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GreetError {
    /// Wrong credentials: recoverable, the UI clears the password and retries.
    Auth,
    /// Protocol, transport or session-start failure.
    Failed(String),
}

impl std::fmt::Display for GreetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GreetError::Auth => f.write_str("authentication failed"),
            GreetError::Failed(msg) => f.write_str(msg),
        }
    }
}

const MAX_MESSAGE: usize = 1 << 20;

fn write_message(stream: &mut impl Write, msg: &Request<'_>) -> Result<(), String> {
    let payload = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
    if payload.len() > MAX_MESSAGE {
        return Err("greetd message too large".into());
    }
    stream
        .write_all(&(payload.len() as u32).to_ne_bytes())
        .map_err(|e| e.to_string())?;
    stream.write_all(&payload).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())
}

fn read_response(stream: &mut impl Read) -> Result<Response, String> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).map_err(|e| e.to_string())?;
    let n = u32::from_ne_bytes(len) as usize;
    if n == 0 || n > MAX_MESSAGE {
        return Err(format!("invalid greetd message length {n}"));
    }
    let mut buf = vec![0u8; n];
    stream.read_exact(&mut buf).map_err(|e| e.to_string())?;
    serde_json::from_slice(&buf).map_err(|e| format!("invalid greetd response: {e}"))
}

fn login_on(
    stream: &mut UnixStream,
    username: &str,
    password: &str,
    cmd: &[String],
    env: &[String],
) -> Result<(), GreetError> {
    write_message(stream, &Request::CreateSession { username }).map_err(GreetError::Failed)?;

    let mut password_sent = false;
    loop {
        match read_response(stream).map_err(GreetError::Failed)? {
            Response::AuthMessage {
                auth_message_type,
                auth_message,
            } => match auth_message_type {
                // Informative PAM messages need an (empty) acknowledgement.
                AuthMessageType::Info | AuthMessageType::Error => {
                    write_message(stream, &Request::PostAuthMessageResponse { response: None })
                        .map_err(GreetError::Failed)?;
                }
                // The UI only collects a password; answer the first prompt
                // with it. Anything else (OTP, expired-password prompts...)
                // is outside this single-field login flow.
                AuthMessageType::Secret | AuthMessageType::Visible => {
                    if password_sent {
                        let _ = write_message(stream, &Request::CancelSession);
                        let _ = auth_message;
                        return Err(GreetError::Failed(
                            "greetd requested more than one prompt".into(),
                        ));
                    }
                    write_message(
                        stream,
                        &Request::PostAuthMessageResponse {
                            response: Some(password),
                        },
                    )
                    .map_err(GreetError::Failed)?;
                    password_sent = true;
                }
            },
            Response::Success => break,
            Response::Error {
                error_type: ErrorType::AuthError,
                ..
            } => return Err(GreetError::Auth),
            Response::Error {
                error_type: ErrorType::Error,
                description,
            } => return Err(GreetError::Failed(description)),
        }
    }

    write_message(
        stream,
        &Request::StartSession {
            cmd: cmd.to_vec(),
            env: env.to_vec(),
        },
    )
    .map_err(GreetError::Failed)?;
    match read_response(stream).map_err(GreetError::Failed)? {
        Response::Success => Ok(()),
        Response::Error { description, .. } => Err(GreetError::Failed(description)),
        Response::AuthMessage { .. } => Err(GreetError::Failed(
            "unexpected auth message after authentication".into(),
        )),
    }
}

/// Authenticate `username` with `password` through greetd and request the
/// session command `cmd` (with extra environment `env`) to be started once
/// this process exits.
pub fn login(
    socket: &Path,
    username: &str,
    password: &str,
    cmd: &[String],
    env: &[String],
) -> Result<(), GreetError> {
    let mut stream = UnixStream::connect(socket).map_err(|e| {
        GreetError::Failed(format!(
            "cannot connect to greetd socket {}: {e}",
            socket.display()
        ))
    })?;
    stream.set_read_timeout(Some(Duration::from_secs(90))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(10))).ok();
    login_on(&mut stream, username, password, cmd, env)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::thread;

    fn temp_socket(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "happy-shell-greetd-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("greetd.sock")
    }

    fn niri_cmd() -> Vec<String> {
        vec!["/usr/bin/niri-session".to_string()]
    }

    fn read_json(stream: &mut UnixStream) -> serde_json::Value {
        let mut len = [0u8; 4];
        stream.read_exact(&mut len).unwrap();
        let n = u32::from_ne_bytes(len) as usize;
        let mut buf = vec![0u8; n];
        stream.read_exact(&mut buf).unwrap();
        serde_json::from_slice(&buf).unwrap()
    }

    fn write_json(stream: &mut UnixStream, value: serde_json::Value) {
        let payload = serde_json::to_vec(&value).unwrap();
        stream
            .write_all(&(payload.len() as u32).to_ne_bytes())
            .unwrap();
        stream.write_all(&payload).unwrap();
        stream.flush().unwrap();
    }

    /// Serve one connection, running `script` over it and reporting asserts.
    fn serve_once(
        socket: &Path,
        script: impl FnOnce(&mut UnixStream) + Send + 'static,
    ) -> thread::JoinHandle<()> {
        let listener = UnixListener::bind(socket).unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            script(&mut stream);
        })
    }

    #[test]
    fn password_success_requests_session_start() {
        let sock = temp_socket("ok");
        let (tx, rx) = mpsc::channel();
        let server = serve_once(&sock, move |s| {
            let create = read_json(s);
            assert_eq!(create["type"], "create_session");
            assert_eq!(create["username"], "fernando");
            write_json(
                s,
                serde_json::json!({
                    "type": "auth_message",
                    "auth_message_type": "secret",
                    "auth_message": "Password: "
                }),
            );
            let answer = read_json(s);
            assert_eq!(answer["type"], "post_auth_message_response");
            assert_eq!(answer["response"], "s3creto");
            write_json(s, serde_json::json!({"type": "success"}));
            let start = read_json(s);
            assert_eq!(start["type"], "start_session");
            assert_eq!(start["cmd"], serde_json::json!(["/usr/bin/gnome-session"]));
            assert_eq!(
                start["env"],
                serde_json::json!([
                    "XDG_SESSION_TYPE=wayland",
                    "XDG_SESSION_DESKTOP=gnome",
                    "XDG_CURRENT_DESKTOP=GNOME"
                ])
            );
            write_json(s, serde_json::json!({"type": "success"}));
            tx.send(()).unwrap();
        });
        let cmd = vec!["/usr/bin/gnome-session".to_string()];
        let env = vec![
            "XDG_SESSION_TYPE=wayland".to_string(),
            "XDG_SESSION_DESKTOP=gnome".to_string(),
            "XDG_CURRENT_DESKTOP=GNOME".to_string(),
        ];
        let got = login(&sock, "fernando", "s3creto", &cmd, &env);
        assert_eq!(got, Ok(()));
        server.join().unwrap();
        rx.recv().unwrap();
        std::fs::remove_dir_all(sock.parent().unwrap()).ok();
    }

    #[test]
    fn info_messages_are_acknowledged_and_auth_errors_are_reported() {
        let sock = temp_socket("bad");
        let server = serve_once(&sock, |s| {
            assert_eq!(read_json(s)["type"], "create_session");
            write_json(
                s,
                serde_json::json!({
                    "type": "auth_message",
                    "auth_message_type": "info",
                    "auth_message": "Last login: ..."
                }),
            );
            let ack = read_json(s);
            assert_eq!(ack["type"], "post_auth_message_response");
            assert!(ack["response"].is_null());
            write_json(
                s,
                serde_json::json!({
                    "type": "auth_message",
                    "auth_message_type": "secret",
                    "auth_message": "Password: "
                }),
            );
            let answer = read_json(s);
            assert_eq!(answer["response"], "mala");
            write_json(
                s,
                serde_json::json!({
                    "type": "error",
                    "error_type": "auth_error",
                    "description": "Authentication failure"
                }),
            );
        });
        assert_eq!(
            login(&sock, "fernando", "mala", &niri_cmd(), &[]),
            Err(GreetError::Auth)
        );
        server.join().unwrap();
        std::fs::remove_dir_all(sock.parent().unwrap()).ok();
    }

    #[test]
    fn general_errors_and_missing_sockets_fail_with_a_reason() {
        let sock = temp_socket("err");
        let server = serve_once(&sock, |s| {
            assert_eq!(read_json(s)["type"], "create_session");
            write_json(
                s,
                serde_json::json!({
                    "type": "error",
                    "error_type": "error",
                    "description": "user does not exist"
                }),
            );
        });
        assert_eq!(
            login(&sock, "nadie", "x", &niri_cmd(), &[]),
            Err(GreetError::Failed("user does not exist".into()))
        );
        server.join().unwrap();
        std::fs::remove_dir_all(sock.parent().unwrap()).ok();

        let missing = std::env::temp_dir().join("happy-shell-greetd-no-such-socket");
        assert!(matches!(
            login(&missing, "fernando", "x", &niri_cmd(), &[]),
            Err(GreetError::Failed(_))
        ));
    }

    #[test]
    fn second_prompt_cancels_instead_of_resending_the_password() {
        let sock = temp_socket("two");
        let server = serve_once(&sock, |s| {
            read_json(s);
            write_json(
                s,
                serde_json::json!({
                    "type": "auth_message",
                    "auth_message_type": "visible",
                    "auth_message": "Verification code: "
                }),
            );
            assert_eq!(read_json(s)["response"], "pw");
            write_json(
                s,
                serde_json::json!({
                    "type": "auth_message",
                    "auth_message_type": "secret",
                    "auth_message": "Password: "
                }),
            );
            let cancel = read_json(s);
            assert_eq!(cancel["type"], "cancel_session");
        });
        assert!(matches!(
            login(&sock, "fernando", "pw", &niri_cmd(), &[]),
            Err(GreetError::Failed(_))
        ));
        server.join().unwrap();
        std::fs::remove_dir_all(sock.parent().unwrap()).ok();
    }
}
