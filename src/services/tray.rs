use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use calloop::channel::Sender;
use tiny_skia::Pixmap;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::proxy::{Builder as ProxyBuilder, CacheProperties};
use zbus::{Connection, Proxy};

use crate::icons;
use crate::state::{MenuNode, MenuTree, TrayItem, Update};

const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM_DEFAULT_PATH: &str = "/StatusNotifierItem";

/// The org.kde.StatusNotifierWatcher implementation we export when no other
/// watcher (e.g. waybar) owns the name.
struct Watcher {
    items: Arc<Mutex<Vec<String>>>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    async fn register_status_notifier_item(
        &self,
        service: String,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        let sender = hdr.sender().map(|s| s.to_string()).unwrap_or_default();
        let item = normalize_item(&service, &sender);
        let added = {
            let mut items = self.items.lock().unwrap();
            if items.contains(&item) {
                false
            } else {
                items.push(item.clone());
                true
            }
        };
        if added {
            let _ = Self::status_notifier_item_registered(&emitter, &item).await;
        }
        Ok(())
    }

    async fn register_status_notifier_host(
        &self,
        _service: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        let _ = Self::status_notifier_host_registered(&emitter).await;
        Ok(())
    }

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.items.lock().unwrap().clone()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_registered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// Accept both "org.example.App" (default path) and "org.example.App/Item/Path"
/// and the libappindicator form "/StatusNotifierItem" (implicit sender service).
fn normalize_item(service: &str, sender: &str) -> String {
    let service = service.trim();
    if let Some(rest) = service.strip_prefix('/') {
        return format!("{sender}/{rest}");
    }
    if service.contains('/') {
        service.to_string()
    } else {
        format!("{service}{ITEM_DEFAULT_PATH}")
    }
}

fn split_item(item: &str) -> (&str, &str) {
    match item.find('/') {
        Some(i) => (&item[..i], &item[i..]),
        None => (item, ITEM_DEFAULT_PATH),
    }
}

/// Start the tray service thread. Returns nothing; updates flow through `tx`.
pub fn spawn(tx: Sender<Update>, icon_size: u32) {
    let _ = thread::Builder::new().name("tray".into()).spawn(move || {
        loop {
            match run_thread(tx.clone(), icon_size) {
                Ok(true) => {}
                Ok(false) => return, // UI channel closed
                Err(err) => eprintln!("happy-shell: tray: {err}"),
            }
            thread::sleep(Duration::from_secs(2));
        }
    });
}

fn run_thread(tx: Sender<Update>, icon_size: u32) -> zbus::Result<bool> {
    let conn = zbus::block_on(async {
        zbus::connection::Builder::session()
            .method_timeout(Duration::from_millis(600))
            .build()
            .await
    })?;
    let watcher_items = Arc::new(Mutex::new(Vec::<String>::new()));
    zbus::block_on(conn.object_server().at(
        WATCHER_PATH,
        Watcher {
            items: watcher_items.clone(),
        },
    ))?;

    let mut state = TrayLoop {
        is_owner: false,
        tracked: BTreeMap::new(),
        last_sent: Vec::new(),
        tick: 0,
    };
    loop {
        match zbus::block_on(state.tick(&conn, &watcher_items, &tx, icon_size)) {
            Ok(true) => {}
            Ok(false) => return Ok(false),
            Err(err) => return Err(err),
        }
        thread::sleep(Duration::from_millis(1000));
    }
}

async fn item_proxy<'a>(conn: &'a Connection, service: &str, path: &str) -> Option<Proxy<'a>> {
    ProxyBuilder::new(conn)
        .destination(service.to_string())
        .path(path.to_string())
        .interface("org.kde.StatusNotifierItem")
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .ok()
}

async fn get_string(proxy: &Proxy<'_>, name: &str) -> String {
    proxy.get_property::<String>(name).await.unwrap_or_default()
}

/// Read an object-path property (e.g. SNI "Menu"); empty when absent.
async fn get_object_path(proxy: &Proxy<'_>, name: &str) -> String {
    match proxy.get_property::<zbus::OwnedObjectPath>(name).await {
        Ok(path) => path.to_string(),
        Err(_) => String::new(),
    }
}

async fn read_registered_items(conn: &Connection) -> Vec<String> {
    let Ok(proxy) = Proxy::new(
        conn,
        WATCHER_NAME,
        WATCHER_PATH,
        "org.kde.StatusNotifierWatcher",
    )
    .await
    else {
        return Vec::new();
    };
    proxy
        .get_property::<Vec<String>>("RegisteredStatusNotifierItems")
        .await
        .unwrap_or_default()
}

struct TrackedItem {
    key: String,
    service: String,
    path: String,
    title: String,
    status: String,
    icon_name: String,
    theme_path: String,
    icon: Option<Arc<Pixmap>>,
    /// DBusMenu object path (empty when the item has no menu).
    menu: String,
}

impl TrackedItem {
    async fn load(
        conn: &Connection,
        key: &str,
        service: &str,
        path: &str,
        icon_size: u32,
    ) -> Option<Self> {
        let proxy = item_proxy(conn, service, path).await?;
        let title = get_string(&proxy, "Title").await;
        let status = get_string(&proxy, "Status").await;
        let mut icon_name = get_string(&proxy, "IconName").await;
        if status == "NeedsAttention" {
            let attention = get_string(&proxy, "AttentionIconName").await;
            if !attention.is_empty() {
                icon_name = attention;
            }
        }
        let theme_path = get_string(&proxy, "IconThemePath").await;
        let menu = get_object_path(&proxy, "Menu").await;
        let icon = load_icon(&proxy, &icon_name, &theme_path, icon_size).await;
        Some(Self {
            key: key.to_string(),
            service: service.to_string(),
            path: path.to_string(),
            title,
            status,
            icon_name,
            theme_path,
            icon,
            menu,
        })
    }

    /// Refresh from the bus. Returns false when the item disappeared.
    async fn refresh(&mut self, conn: &Connection, icon_size: u32, refresh_icon: bool) -> bool {
        let Some(proxy) = item_proxy(conn, &self.service, &self.path).await else {
            return false;
        };
        let Ok(title) = proxy.get_property::<String>("Title").await else {
            return false;
        };
        let status = get_string(&proxy, "Status").await;
        let icon_name = get_string(&proxy, "IconName").await;
        let icon_changed = icon_name != self.icon_name || status != self.status;
        self.title = title;
        self.status = status;
        self.icon_name = icon_name;
        if icon_changed || refresh_icon || (self.icon.is_none() && !self.icon_name.is_empty()) {
            if self.status == "NeedsAttention" {
                let attention = get_string(&proxy, "AttentionIconName").await;
                if !attention.is_empty() {
                    self.icon_name = attention;
                }
            }
            self.icon = load_icon(&proxy, &self.icon_name, &self.theme_path, icon_size).await;
            self.menu = get_object_path(&proxy, "Menu").await;
        }
        true
    }

    fn to_item(&self) -> TrayItem {
        TrayItem {
            key: self.key.clone(),
            service: self.service.clone(),
            path: self.path.clone(),
            title: self.title.clone(),
            icon_name: self.icon_name.clone(),
            icon: self.icon.clone(),
            menu: (!self.menu.is_empty()).then(|| self.menu.clone()),
        }
    }
}

struct TrayLoop {
    is_owner: bool,
    tracked: BTreeMap<String, TrackedItem>,
    last_sent: Vec<TrayItem>,
    tick: u64,
}

impl TrayLoop {
    async fn tick(
        &mut self,
        conn: &Connection,
        watcher_items: &Arc<Mutex<Vec<String>>>,
        tx: &Sender<Update>,
        icon_size: u32,
    ) -> zbus::Result<bool> {
        self.tick += 1;

        // Take over as watcher if nobody owns the name (e.g. waybar not running).
        if !self.is_owner {
            if let Ok(reply) = conn
                .request_name_with_flags(WATCHER_NAME, RequestNameFlags::DO_NOT_QUEUE)
                .await
            {
                if matches!(
                    reply,
                    RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner
                ) {
                    self.is_owner = true;
                }
            }
        }

        let raw_items: Vec<String> = if self.is_owner {
            watcher_items.lock().unwrap().clone()
        } else {
            read_registered_items(conn).await
        };

        self.tracked.retain(|key, _| raw_items.contains(key));

        for key in &raw_items {
            let (service, path) = split_item(key);
            if !self.tracked.contains_key(key) {
                if let Some(item) = TrackedItem::load(conn, key, service, path, icon_size).await {
                    self.tracked.insert(key.clone(), item);
                } else {
                    continue;
                }
            }
            let refresh_icon = self.tick % 8 == 0;
            let gone = match self.tracked.get_mut(key) {
                Some(item) => !item.refresh(conn, icon_size, refresh_icon).await,
                None => false,
            };
            if gone {
                self.tracked.remove(key);
            }
        }

        let items: Vec<TrayItem> = raw_items
            .iter()
            .filter_map(|key| self.tracked.get(key).map(TrackedItem::to_item))
            .collect();
        if items != self.last_sent {
            if tx.send(Update::Tray(items.clone())).is_err() {
                return Ok(false);
            }
            self.last_sent = items;
        }
        Ok(true)
    }
}

/// Call Activate / SecondaryActivate / ContextMenu on a tray item.
pub fn call(service: String, path: String, method: &'static str) {
    let _ = thread::Builder::new()
        .name("tray-call".into())
        .spawn(move || {
            let result = zbus::block_on(async {
                let conn = zbus::connection::Builder::session()
                    .method_timeout(Duration::from_millis(600))
                    .build()
                    .await?;
                let Some(proxy) = item_proxy(&conn, &service, &path).await else {
                    return Ok(());
                };
                proxy.call_method(method, &(0i32, 0i32)).await?;
                Ok::<(), zbus::Error>(())
            });
            if let Err(err) = result {
                eprintln!("happy-shell: tray {method} failed: {err}");
            }
        });
}

// ---------------------------------------------------------------------------
// Icons
// ---------------------------------------------------------------------------

async fn load_icon(
    proxy: &Proxy<'_>,
    icon_name: &str,
    theme_path: &str,
    icon_size: u32,
) -> Option<Arc<Pixmap>> {
    // Prefer the icon theme by name (PNG, or SVG via rsvg-convert).
    if !icon_name.is_empty() {
        if let Some(px) = icons::lookup_theme_icon(icon_name, theme_path, icon_size) {
            return Some(Arc::new(px));
        }
    }
    // Fall back to the item's own ARGB pixmaps.
    let pixmaps: Vec<(i32, i32, Vec<u8>)> = proxy.get_property("IconPixmap").await.ok()?;
    let (w, h, data) = pixmaps
        .into_iter()
        .filter(|(w, h, d)| *w > 0 && *h > 0 && d.len() >= (*w as usize) * (*h as usize) * 4)
        .max_by_key(|(w, h, _)| (*w as i64) * (*h as i64))?;
    let px = icons::pixmap_from_argb(w as u32, h as u32, &data)?;
    Some(Arc::new(icons::scale_pixmap(&px, icon_size)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::{pixmap_from_argb, scale_pixmap};

    #[test]
    fn normalizes_and_splits_items() {
        assert_eq!(
            normalize_item(":1.31/org/ayatana/NotificationItem/nm_applet", ":1.31"),
            ":1.31/org/ayatana/NotificationItem/nm_applet"
        );
        assert_eq!(
            normalize_item("org.example.App", ":1.9"),
            "org.example.App/StatusNotifierItem"
        );
        assert_eq!(
            normalize_item("/StatusNotifierItem", ":1.9"),
            ":1.9/StatusNotifierItem"
        );
        assert_eq!(
            split_item(":1.31/org/ayatana/NotificationItem/nm_applet"),
            (":1.31", "/org/ayatana/NotificationItem/nm_applet")
        );
        assert_eq!(
            split_item("org.example.App/StatusNotifierItem"),
            ("org.example.App", "/StatusNotifierItem")
        );
    }

    #[test]
    fn scales_pixmaps_to_target_size() {
        let src = Pixmap::new(22, 22).unwrap();
        let out = scale_pixmap(&src, 16);
        assert_eq!((out.width(), out.height()), (16, 16));
        let same = scale_pixmap(&out, 16);
        assert_eq!((same.width(), same.height()), (16, 16));
    }

    #[test]
    fn converts_argb_pixmap() {
        let data = [0x80u8, 0x40, 0x20, 0x10];
        let px = pixmap_from_argb(1, 1, &data).unwrap();
        assert_eq!(&px.data()[..4], &[0x40, 0x20, 0x10, 0x80]);
    }
}

// ---------------------------------------------------------------------------
// DBusMenu (com.canonical.dbusmenu) support for tray items
// ---------------------------------------------------------------------------

async fn menu_proxy<'a>(conn: &'a Connection, service: &str, path: &str) -> Option<Proxy<'a>> {
    ProxyBuilder::new(conn)
        .destination(service.to_string())
        .path(path.to_string())
        .interface("com.canonical.dbusmenu")
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .ok()
}

fn unwrap_variant<'a>(v: &'a zbus::zvariant::Variant<'a>) -> &'a zbus::zvariant::Variant<'a> {
    match v {
        zbus::zvariant::Variant::Variant(inner) => inner.as_ref(),
        other => other,
    }
}

/// Strip DBusMenu mnemonic underscores: "_File" -> "File", "__" -> "_".
fn unescape_mnemonic(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' {
            match chars.peek().copied() {
                Some('_') => {
                    chars.next();
                    out.push('_');
                }
                Some(_) => {
                    // The next character is the mnemonic key; keep it without "_".
                    if let Some(next) = chars.next() {
                        out.push(next);
                    }
                }
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn parse_layout(v: &zbus::Variant<'_>) -> Option<MenuNode> {
    // Elements of the "av" children array are wrapped in variants.
    match unwrap_variant(v) {
        zbus::Variant::Structure(st) => parse_layout_st(st),
        _ => None,
    }
}

fn parse_layout_st(st: &zbus::Structure<'_>) -> Option<MenuNode> {
    use zbus::Variant;
    let fields = st.fields();
    if fields.len() < 3 {
        return None;
    }
    let (Variant::I32(id), Variant::Dict(props), Variant::Array(children)) =
        (&fields[0], &fields[1], &fields[2])
    else {
        return None;
    };

    let mut label = String::new();
    let mut enabled = true;
    let mut visible = true;
    let mut separator = false;
    let mut toggle: Option<bool> = None;
    let mut icon: Option<Arc<Pixmap>> = None;
    let mut is_toggle = false;

    for (k, raw) in props.iter() {
        let Variant::Str(key) = k else { continue };
        let key = key.as_str();
        let val = unwrap_variant(raw);
        match key {
            "label" => {
                if let Variant::Str(s) = val {
                    label = unescape_mnemonic(s.as_str());
                }
            }
            "enabled" => {
                if let Variant::Bool(b) = val {
                    enabled = *b;
                }
            }
            "visible" => {
                if let Variant::Bool(b) = val {
                    visible = *b;
                }
            }
            "type" => {
                if let Variant::Str(s) = val {
                    separator = s.as_str() == "separator";
                }
            }
            "toggle-type" => {
                if let Variant::Str(s) = val {
                    is_toggle = !s.as_str().is_empty();
                }
            }
            "toggle-state" => {
                if let Variant::I32(t) = val {
                    toggle = Some(*t != 0);
                }
            }
            "icon-data" => {
                if let Variant::Array(arr) = val {
                    let bytes: Vec<u8> = arr
                        .inner()
                        .iter()
                        .filter_map(|e| match e {
                            Variant::U8(b) => Some(*b),
                            _ => None,
                        })
                        .collect();
                    if let Ok(px) = Pixmap::decode_png(&bytes) {
                        icon = Some(Arc::new(icons::scale_pixmap(&px, 16)));
                    }
                }
            }
            _ => {}
        }
    }
    if !visible {
        return None;
    }
    if is_toggle && toggle.is_none() {
        toggle = Some(false);
    }
    let kids: Vec<MenuNode> = children.inner().iter().filter_map(parse_layout).collect();
    let has_children = kids.iter().any(|k| !k.separator) && !separator;
    Some(MenuNode {
        id: *id,
        label,
        enabled,
        separator,
        has_children,
        toggle,
        icon,
        children: kids,
    })
}

async fn fetch_menu(service: &str, path: &str) -> zbus::Result<MenuTree> {
    let conn = zbus::connection::Builder::session()
        .method_timeout(Duration::from_millis(800))
        .build()
        .await?;
    let Some(proxy) = menu_proxy(&conn, service, path).await else {
        return Err(zbus::Error::Failure("cannot create menu proxy".into()));
    };
    // Let the app populate dynamic items before asking for the layout.
    let _ = proxy.call_method("AboutToShow", &(0i32,)).await;
    let reply = proxy
        .call_method("GetLayout", &(0i32, -1i32, Vec::<String>::new()))
        .await?;
    // The whole body is (revision, layout_structure); deserialize it dynamically.
    let body: zbus::OwnedStructure = reply.body().deserialize()?;
    let fields = body.0.fields();
    let Some(zbus::Variant::Structure(layout)) = fields.get(1) else {
        return Err(zbus::Error::Failure("unexpected GetLayout reply".into()));
    };
    let root = parse_layout_st(layout)
        .map(|n| n.children)
        .unwrap_or_default();
    Ok(MenuTree {
        service: service.to_string(),
        path: path.to_string(),
        root,
    })
}

/// Fetch a tray item's DBusMenu in the background and send it to the UI thread.
pub fn spawn_fetch_menu(service: String, path: String, tx: Sender<Update>) {
    let _ = thread::Builder::new()
        .name("tray-menu".into())
        .spawn(move || match zbus::block_on(fetch_menu(&service, &path)) {
            Ok(tree) => {
                let _ = tx.send(Update::TrayMenu(Box::new(tree)));
            }
            Err(err) => eprintln!("happy-shell: tray menu: {err}"),
        });
}

/// Send the DBusMenu "clicked" event for an item.
pub fn menu_event(service: String, path: String, item_id: i32) {
    let _ = thread::Builder::new()
        .name("tray-menu-event".into())
        .spawn(move || {
            let result = zbus::block_on(async {
                let conn = zbus::connection::Builder::session()
                    .method_timeout(Duration::from_millis(800))
                    .build()
                    .await?;
                let Some(proxy) = menu_proxy(&conn, &service, &path).await else {
                    return Ok(());
                };
                let timestamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as u32)
                    .unwrap_or(0);
                proxy
                    .call_method(
                        "Event",
                        &(item_id, "clicked", zbus::Variant::I32(0), timestamp),
                    )
                    .await?;
                Ok::<(), zbus::Error>(())
            });
            if let Err(err) = result {
                eprintln!("happy-shell: tray menu event failed: {err}");
            }
        });
}

#[cfg(test)]
mod menu_tests {
    use super::*;

    #[test]
    fn mnemonics_are_unescaped() {
        assert_eq!(unescape_mnemonic("_Archivo"), "Archivo");
        assert_eq!(unescape_mnemonic("A__b_c"), "A_bc");
        assert_eq!(unescape_mnemonic("Red cableada"), "Red cableada");
        assert_eq!(unescape_mnemonic("trailing_"), "trailing");
    }
}

#[cfg(test)]
mod live_menu_tests {
    use super::*;

    #[test]
    #[ignore]
    fn fetches_first_tray_menu_from_session_bus() {
        let tree = zbus::block_on(async {
            let conn = zbus::connection::Builder::session()
                .method_timeout(Duration::from_millis(800))
                .build()
                .await
                .unwrap();
            let watcher: Proxy = ProxyBuilder::new(&conn)
                .destination("org.kde.StatusNotifierWatcher")
                .path("/StatusNotifierWatcher")
                .interface("org.kde.StatusNotifierWatcher")
                .cache_properties(CacheProperties::No)
                .build()
                .await
                .unwrap();
            let items: Vec<String> = watcher
                .get_property("RegisteredStatusNotifierItems")
                .await
                .unwrap();
            eprintln!("items: {items:?}");
            let mut found = None;
            for item in items {
                let (svc, path) = split_item(&item);
                let Some(ip) = item_proxy(&conn, svc, path).await else {
                    continue;
                };
                let menu = get_object_path(&ip, "Menu").await;
                if menu.is_empty() {
                    continue;
                }
                found = Some(fetch_menu(svc, &menu).await.unwrap());
                break;
            }
            found.expect("no tray item with a menu")
        });
        eprintln!(
            "service={} path={} root items={}",
            tree.service,
            tree.path,
            tree.root.len()
        );
        for n in &tree.root {
            eprintln!(
                "  id={} label={:?} enabled={} sep={} kids={} toggle={:?} icon={}",
                n.id,
                n.label,
                n.enabled,
                n.separator,
                n.children.len(),
                n.toggle,
                n.icon.is_some()
            );
        }
        assert!(!tree.root.is_empty());
    }
}
