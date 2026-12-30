use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use calloop::channel::Sender;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::object_server::SignalEmitter;

use crate::state::{NotifView, Update};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// How many notifications are kept in memory.
const MAX_KEPT: usize = 16;
/// Default timeout when the client sends -1.
const DEFAULT_TIMEOUT_MS: i32 = 5000;

struct Notif {
    id: u32,
    app_name: String,
    summary: String,
    body: String,
    expire_at: Option<Instant>,
}

#[derive(Default)]
struct Inner {
    next_id: u32,
    list: Vec<Notif>,
}

impl Inner {
    fn views(&self) -> Vec<NotifView> {
        self.list
            .iter()
            .map(|n| NotifView {
                id: n.id,
                app_name: n.app_name.clone(),
                summary: n.summary.clone(),
                body: n.body.clone(),
            })
            .collect()
    }

    fn publish(&self, tx: &Sender<Update>) {
        let _ = tx.send(Update::Notifications(self.views()));
    }
}

struct Server {
    inner: Arc<Mutex<Inner>>,
    tx: Sender<Update>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        _app_icon: String,
        summary: String,
        body: String,
        _actions: Vec<String>,
        _hints: HashMap<String, zbus::OwnedVariant>,
        expire_timeout: i32,
    ) -> u32 {
        let mut inner = self.inner.lock().unwrap();
        let id = if replaces_id != 0 && inner.list.iter().any(|n| n.id == replaces_id) {
            replaces_id
        } else {
            inner.next_id = inner.next_id.wrapping_add(1).max(1);
            inner.next_id
        };
        let timeout_ms = if expire_timeout < 0 {
            DEFAULT_TIMEOUT_MS
        } else {
            expire_timeout
        };
        let expire_at = if timeout_ms == 0 {
            None
        } else {
            Some(Instant::now() + Duration::from_millis(timeout_ms as u64))
        };
        let notif = Notif {
            id,
            app_name,
            summary,
            body,
            expire_at,
        };
        if let Some(slot) = inner.list.iter_mut().find(|n| n.id == id) {
            *slot = notif;
        } else {
            inner.list.push(notif);
        }
        if inner.list.len() > MAX_KEPT {
            let overflow = inner.list.len() - MAX_KEPT;
            inner.list.drain(0..overflow);
        }
        inner.publish(&self.tx);
        id
    }

    async fn close_notification(
        &self,
        id: u32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) {
        let removed = {
            let mut inner = self.inner.lock().unwrap();
            let removed = if let Some(pos) = inner.list.iter().position(|n| n.id == id) {
                inner.list.remove(pos);
                true
            } else {
                false
            };
            if removed {
                inner.publish(&self.tx);
            }
            removed
        };
        if removed {
            let _ = Self::notification_closed(&emitter, id, 3).await;
        }
    }

    fn get_capabilities(&self) -> Vec<String> {
        vec![
            "body".to_string(),
            "body-markup".to_string(),
            "icon-static".to_string(),
        ]
    }

    fn get_server_information(&self) -> (String, String, String, String) {
        (
            "happy-shell".to_string(),
            "happy-shell".to_string(),
            env!("CARGO_PKG_VERSION").to_string(),
            "1.2".to_string(),
        )
    }

    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

/// Start the org.freedesktop.Notifications server. If another daemon (mako,
/// dunst...) owns the name, it keeps retrying quietly in the background.
pub fn spawn(tx: Sender<Update>) {
    let _ = thread::Builder::new()
        .name("notifications".into())
        .spawn(move || {
            loop {
                match run(tx.clone()) {
                    Ok(false) => return,
                    Ok(true) => {}
                    Err(err) => eprintln!("happy-shell: notifications: {err}"),
                }
                thread::sleep(Duration::from_secs(3));
            }
        });
}

fn run(tx: Sender<Update>) -> zbus::Result<bool> {
    let conn = zbus::block_on(async {
        zbus::connection::Builder::session()
            .method_timeout(Duration::from_millis(1500))
            .build()
            .await
    })?;
    let inner = Arc::new(Mutex::new(Inner::default()));
    zbus::block_on(conn.object_server().at(
        PATH,
        Server {
            inner: inner.clone(),
            tx: tx.clone(),
        },
    ))?;
    let iface_ref = zbus::block_on(conn.object_server().interface::<_, Server>(PATH))?;

    let mut owned = false;
    let mut warned = false;
    loop {
        if !owned {
            if let Ok(reply) =
                zbus::block_on(conn.request_name_with_flags(NAME, RequestNameFlags::DO_NOT_QUEUE))
            {
                if matches!(
                    reply,
                    RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner
                ) {
                    owned = true;
                }
            }
            if !owned && !warned {
                eprintln!(
                    "happy-shell: another notification daemon owns {NAME}; will take over if it stops"
                );
                warned = true;
            }
        }

        if owned {
            // Expire timed-out notifications and announce them.
            let expired: Vec<u32> = {
                let inner = inner.lock().unwrap();
                inner
                    .list
                    .iter()
                    .filter(|n| n.expire_at.is_some_and(|t| t <= Instant::now()))
                    .map(|n| n.id)
                    .collect()
            };
            if !expired.is_empty() {
                {
                    let mut inner = inner.lock().unwrap();
                    inner.list.retain(|n| !expired.contains(&n.id));
                    if tx.send(Update::Notifications(inner.views())).is_err() {
                        return Ok(false);
                    }
                }
                let emitter = iface_ref.signal_emitter();
                for id in expired {
                    let _ = zbus::block_on(emitter.emit(
                        "org.freedesktop.Notifications",
                        "NotificationClosed",
                        &(id, 1u32),
                    ));
                }
            }
        }
        thread::sleep(Duration::from_millis(200));
    }
}

/// Ask the notification daemon (ours or another one) to close a notification.
pub fn close(id: u32) {
    let _ = thread::Builder::new()
        .name("notify-close".into())
        .spawn(move || {
            let _ = zbus::block_on(async {
                let conn = zbus::connection::Builder::session()
                    .method_timeout(Duration::from_millis(800))
                    .build()
                    .await?;
                conn.call_method(Some(NAME), PATH, Some(NAME), "CloseNotification", &(id,))
                    .await?;
                Ok::<(), zbus::Error>(())
            });
        });
}
