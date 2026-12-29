#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Ráfaga: la interfaz es un webview que ocupa toda la ventana y cada pestaña es otro
//! webview colocado encima, en el hueco que la interfaz le reserva.
#[cfg(windows)]
mod ads;
mod native;
mod profile;

use native::Proxy;
use profile::{Link, Profile, Settings, to_url};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    error::Error,
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};
use tao::{
    dpi::{LogicalPosition, LogicalSize},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop, EventLoopBuilder},
    window::{Fullscreen, ResizeDirection, Theme, Window, WindowBuilder},
};
use wry::{NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder};

const TICK: Duration = Duration::from_secs(30);
/// Margen para agrupar los anuncios bloqueados en un solo redibujado del contador.
#[cfg(windows)]
const BADGE_DELAY: Duration = Duration::from_millis(400);

/// Marca la página si el usuario escribió en ella, para no dormirla y perder el texto.
const DIRTY_JS: &str = "addEventListener('input',e=>{if(e.isTrusted)Object.defineProperty(window,'__rafagaDirty',{value:true,configurable:true})},true)";
/// Lo escrito dentro de un iframe no es visible desde aquí: si tiene el foco, se respeta.
const IS_DIRTY_JS: &str = "!!window.__rafagaDirty||document.activeElement?.tagName==='IFRAME'";

/// Órdenes de la interfaz y de los atajos. Las páginas web no tienen acceso a este canal.
#[derive(Deserialize, Debug, Clone)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Cmd {
    Ready,
    Insets { top: f64, left: f64, right: f64, bottom: f64 },
    New { private: bool },
    Close { id: u32 },
    CloseActive,
    Reopen,
    Select { id: u32 },
    Nth { n: usize },
    Cycle { back: bool },
    Move { id: u32, to: usize },
    Go { text: String },
    Open { url: String },
    Back,
    Forward,
    Reload,
    Bookmark,
    Unbookmark { url: String },
    Set { settings: Settings },
    Suggest { text: String },
    History { text: String },
    ToggleAds,
    ClearHistory,
    ClearData,
    FocusUrl,
    Panel { name: String },
    Fullscreen,
    Minimize,
    Maximize,
    Drag,
    Resize { edge: String },
    Quit,
}

#[derive(Debug, Clone)]
pub enum Ev {
    Cmd(Cmd),
    Title(u32, String),
    Url(u32, String),
    Load(u32, bool),
    #[cfg(windows)]
    Blocked(u32),
    #[cfg(windows)]
    Icon(u32, String),
    Popup(String, bool),
    PageFullscreen(u32, bool),
    Sleep(u32),
}

struct Tab {
    visible: bool,
    id: u32,
    /// Vacía en la página de inicio, que dibuja la propia interfaz sin gastar un webview.
    url: String,
    title: String,
    /// Icono que declara la página; vacío si aún no se sabe.
    icon: String,
    loading: bool,
    blocked: u32,
    private: bool,
    hidden_since: Instant,
    view: Option<WebView>,
}

// El orden importa: los webviews se destruyen antes que su contexto y la ventana.
struct App {
    tabs: Vec<Tab>,
    ui: WebView,
    ctx: WebContext,
    #[cfg(target_os = "linux")]
    fixed: gtk::Fixed,
    window: Window,
    proxy: Proxy,
    active: usize,
    next_id: u32,
    insets: [f64; 4],
    page_fullscreen: bool,
    closed: Vec<String>,
    profile: Profile,
    file: PathBuf,
    ui_ready: bool,
    ui_stale: bool,
    unsaved: bool,
    maximized: bool,
    quit: bool,
    next_tick: Instant,
    badge_due: Option<Instant>,
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect {
        position: LogicalPosition::new(x, y).into(),
        size: LogicalSize::new(w.max(1.0), h.max(1.0)).into(),
    }
}

fn log<T, E: std::fmt::Display>(what: &str, r: Result<T, E>) -> Option<T> {
    r.map_err(|e| eprintln!("{what}: {e}")).ok()
}

impl App {
    fn new(event_loop: &EventLoop<Ev>, dir: PathBuf, profile: Profile) -> Result<Self, Box<dyn Error>> {
        let proxy = event_loop.create_proxy();
        // Nunca más grande que el monitor: con escalado al 150 % muchos se quedan en 1280×720.
        let mut size: LogicalSize<f64> = LogicalSize::new(1280.0, 820.0);
        let mut origin = None;
        if let Some(monitor) = event_loop.primary_monitor() {
            let scale = monitor.scale_factor();
            let screen: LogicalSize<f64> = monitor.size().to_logical(scale);
            let corner: LogicalPosition<f64> = monitor.position().to_logical(scale);
            size = LogicalSize::new(size.width.min(screen.width * 0.92), size.height.min(screen.height * 0.86));
            origin = Some(LogicalPosition::new(
                corner.x + (screen.width - size.width) / 2.0,
                corner.y + (screen.height - size.height) / 3.0,
            ));
        }
        let builder = WindowBuilder::new()
            .with_title("Ráfaga")
            .with_inner_size(size)
            .with_min_inner_size(LogicalSize::new(480.0, 320.0))
            .with_decorations(false)
            // Se muestra cuando la interfaz ya está pintada, para que no parpadee en blanco.
            .with_visible(false);
        let builder = match origin {
            Some(origin) => builder.with_position(origin),
            None => builder,
        };
        #[cfg(windows)]
        let builder = {
            use tao::{platform::windows::*, window::Icon};
            builder
                .with_window_icon(Icon::from_resource(1, None).ok())
                .with_undecorated_shadow(true)
        };
        let window = builder.build(event_loop)?;
        let mut ctx = WebContext::new(Some(dir.join("web")));

        let ipc = proxy.clone();
        let builder = WebViewBuilder::new_with_web_context(&mut ctx)
            .with_html(include_str!("ui.html"))
            .with_bounds(rect(0.0, 0.0, size.width, size.height))
            .with_hotkeys_zoom(false)
            .with_devtools(cfg!(debug_assertions))
            .with_navigation_handler(|url| url.starts_with("about:") || url.starts_with("data:text/html"))
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_ipc_handler(move |req| {
                if let Some(cmd) = log("orden no válida", serde_json::from_str(req.body())) {
                    let _ = ipc.send_event(Ev::Cmd(cmd));
                }
            });

        #[cfg(windows)]
        let ui = {
            use wry::WebViewBuilderExtWindows;
            // wry apaga SmartScreen por defecto; un navegador necesita su aviso de phishing.
            let ui = builder
                .with_autoplay(false)
                .with_additional_browser_args("--disable-features=msWebOOUI,msPdfOOUI")
                .build_as_child(&window)?;
            native::hook_keys(&ui, proxy.clone())?;
            ui
        };
        #[cfg(target_os = "linux")]
        let (ui, fixed) = {
            use gtk::prelude::*;
            use tao::platform::unix::WindowExtUnix;
            use wry::WebViewBuilderExtUnix;
            let fixed = gtk::Fixed::new();
            window.default_vbox().ok_or("ventana sin contenedor")?.pack_start(&fixed, true, true, 0);
            fixed.show_all();
            native::hook_window(window.gtk_window(), proxy.clone());
            (builder.build_gtk(&fixed)?, fixed)
        };

        let mut app = Self {
            tabs: Vec::new(),
            ui,
            ctx,
            #[cfg(target_os = "linux")]
            fixed,
            window,
            proxy,
            active: 0,
            next_id: 0,
            insets: [0.0; 4],
            page_fullscreen: false,
            closed: Vec::new(),
            file: dir.join("profile.json"),
            profile,
            ui_ready: false,
            ui_stale: true,
            unsaved: false,
            maximized: false,
            quit: false,
            next_tick: Instant::now() + TICK,
            badge_due: None,
        };
        // Solo se carga la pestaña activa; las demás esperan dormidas a que las abran.
        if app.profile.settings.restore {
            for link in std::mem::take(&mut app.profile.session) {
                app.add_tab(link.url, link.title, false);
            }
        }
        if app.tabs.is_empty() {
            app.add_tab(String::new(), String::new(), false);
        }
        app.active = app.profile.active.min(app.tabs.len() - 1);
        app.apply_theme();
        #[cfg(windows)]
        {
            app.apply_ads();
            let cache = dir.join("ads.dat");
            std::thread::spawn(move || ads::load(&cache));
        }
        Ok(app)
    }

    fn add_tab(&mut self, url: String, title: String, private: bool) -> usize {
        self.next_id += 1;
        let hidden_since = Instant::now();
        self.tabs.push(Tab { id: self.next_id, url, title, icon: String::new(), loading: false, blocked: 0, private, hidden_since, visible: false, view: None });
        self.tabs.len() - 1
    }

    fn index(&self, id: u32) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    fn page_rect(&self) -> Rect {
        let size: LogicalSize<f64> = self.window.inner_size().to_logical(self.window.scale_factor());
        let [top, left, right, bottom] = if self.window.fullscreen().is_some() { [0.0; 4] } else { self.insets };
        rect(left, top, size.width - left - right, size.height - top - bottom)
    }

    fn layout(&self) {
        let size: LogicalSize<f64> = self.window.inner_size().to_logical(self.window.scale_factor());
        log("interfaz", self.ui.set_bounds(rect(0.0, 0.0, size.width, size.height)));
        if let Some(view) = &self.tabs[self.active].view {
            log("página", view.set_bounds(self.page_rect()));
        }
    }

    fn build_view(&mut self, i: usize) -> Result<WebView, Box<dyn Error>> {
        let bounds = self.page_rect();
        let Tab { id, private, ref url, .. } = self.tabs[i];
        let (title, load, popup) = (self.proxy.clone(), self.proxy.clone(), self.proxy.clone());
        let builder = WebViewBuilder::new_with_web_context(&mut self.ctx)
            .with_url(url)
            .with_bounds(bounds)
            .with_incognito(private)
            .with_devtools(true)
            .with_autoplay(false)
            .with_hotkeys_zoom(true)
            .with_back_forward_navigation_gestures(true)
            .with_initialization_script_for_main_only(DIRTY_JS, true)
            .with_document_title_changed_handler(move |t| {
                let _ = title.send_event(Ev::Title(id, t));
            })
            .with_on_page_load_handler(move |e, _| {
                let _ = load.send_event(Ev::Load(id, matches!(e, PageLoadEvent::Started)));
            })
            .with_new_window_req_handler(move |url, features| {
                // Con tamaño propio es un popup (p. ej. inicio de sesión) y necesita su `opener`.
                if features.size.is_some() {
                    return NewWindowResponse::Allow;
                }
                let _ = popup.send_event(Ev::Popup(url, private));
                NewWindowResponse::Deny
            });
        #[cfg(windows)]
        let view = {
            use wry::{WebViewBuilderExtWindows, WebViewExtWindows};
            // Un solo entorno para todas las pestañas: abrirlas cuesta menos.
            builder.with_environment(self.ui.environment()).build_as_child(&self.window)?
        };
        #[cfg(target_os = "linux")]
        let view = {
            use wry::WebViewBuilderExtUnix;
            builder.build_gtk(&self.fixed)?
        };
        native::hook_page(&view, id, self.proxy.clone())?;
        log("rastreadores", native::set_strict_tracking(&view, self.profile.settings.strict_tracking));
        native::set_theme(&view, &self.profile.settings.theme);
        Ok(view)
    }

    /// Muestra la pestaña `i` (creando su webview si dormía) y oculta el resto.
    fn activate(&mut self, i: usize) {
        self.leave_page_fullscreen();
        self.active = i;
        for (j, tab) in self.tabs.iter_mut().enumerate() {
            if j != i && std::mem::take(&mut tab.visible) && let Some(view) = &tab.view {
                log("ocultar", view.set_visible(false));
                native::set_background(view, true);
                tab.hidden_since = Instant::now();
            }
        }
        if self.tabs[i].view.is_none() && !self.tabs[i].url.is_empty() {
            self.tabs[i].view = log("no se pudo abrir la página", self.build_view(i));
        }
        self.tabs[i].visible = true;
        self.layout();
        match &self.tabs[i].view {
            Some(view) => {
                native::set_background(view, false);
                log("mostrar", view.set_visible(true));
                log("foco", view.focus());
            }
            None => self.focus_url(),
        }
        self.changed();
    }

    fn changed(&mut self) {
        self.ui_stale = true;
        self.unsaved = true;
    }

    fn js(&self, call: &str, arg: serde_json::Value) {
        if self.ui_ready {
            log("interfaz", self.ui.evaluate_script(&format!("{call}({arg})")));
        }
    }

    fn focus_url(&self) {
        log("foco", self.ui.focus());
        self.js("focusUrl", json!(null));
    }

    fn apply_theme(&self) {
        let theme = &self.profile.settings.theme;
        self.window.set_theme(match theme.as_str() {
            "light" => Some(Theme::Light),
            "dark" => Some(Theme::Dark),
            _ => None,
        });
        for view in self.tabs.iter().filter_map(|t| t.view.as_ref()).chain([&self.ui]) {
            native::set_theme(view, theme);
        }
    }

    #[cfg(windows)]
    fn apply_ads(&self) {
        let s = &self.profile.settings;
        ads::configure(s.block_ads, &s.ads_allowed);
    }

    fn open(&mut self, url: String, private: bool) {
        let i = self.add_tab(url, String::new(), private);
        self.activate(i);
    }

    fn navigate(&mut self, url: String) {
        let tab = &mut self.tabs[self.active];
        tab.url = url;
        if let Some(view) = &tab.view {
            log("navegar", view.load_url(&tab.url));
            log("foco", view.focus());
            self.changed();
        } else {
            self.activate(self.active);
        }
    }

    fn close(&mut self, i: usize) {
        let tab = self.tabs.remove(i);
        if !tab.private && !tab.url.is_empty() {
            self.closed.push(tab.url.clone());
        }
        drop(tab);
        if self.tabs.is_empty() {
            self.add_tab(String::new(), String::new(), false);
        }
        if i == self.active {
            self.activate(i.min(self.tabs.len() - 1));
        } else {
            if i < self.active {
                self.active -= 1;
            }
            self.changed();
        }
    }

    fn leave_page_fullscreen(&mut self) {
        if std::mem::take(&mut self.page_fullscreen) {
            self.window.set_fullscreen(None);
        }
    }

    fn command(&mut self, cmd: Cmd) {
        let view = self.tabs[self.active].view.as_ref();
        match cmd {
            Cmd::Ready => {
                self.ui_ready = true;
                self.activate(self.active);
            }
            Cmd::Insets { top, left, right, bottom } => {
                self.insets = [top, left, right, bottom];
                self.layout();
            }
            Cmd::New { private } => self.open(String::new(), private),
            Cmd::Close { id } => {
                if let Some(i) = self.index(id) {
                    self.close(i);
                }
            }
            Cmd::CloseActive => self.close(self.active),
            Cmd::Reopen => {
                if let Some(url) = self.closed.pop() {
                    self.open(url, false);
                }
            }
            Cmd::Select { id } => {
                if let Some(i) = self.index(id) {
                    self.activate(i);
                }
            }
            // Como en los demás navegadores, Ctrl+9 es siempre la última.
            Cmd::Nth { n: 8 } => self.activate(self.tabs.len() - 1),
            Cmd::Nth { n } if n < self.tabs.len() => self.activate(n),
            Cmd::Nth { .. } => {}
            Cmd::Cycle { back } => {
                let n = self.tabs.len();
                self.activate((self.active + if back { n - 1 } else { 1 }) % n);
            }
            Cmd::Move { id, to } => {
                if let Some(from) = self.index(id) {
                    let current = self.tabs[self.active].id;
                    let tab = self.tabs.remove(from);
                    self.tabs.insert(to.min(self.tabs.len()), tab);
                    self.active = self.index(current).unwrap_or(0);
                    self.changed();
                }
            }
            Cmd::Go { text } => {
                if !text.trim().is_empty() {
                    self.navigate(to_url(&text, &self.profile.settings.search));
                }
            }
            Cmd::Open { url } => self.navigate(url),
            Cmd::Back => {
                view.map(|v| log("atrás", v.go_back()));
            }
            Cmd::Forward => {
                view.map(|v| log("adelante", v.go_forward()));
            }
            Cmd::Reload => {
                view.map(|v| log("recargar", v.reload()));
            }
            Cmd::Bookmark => {
                let Tab { url, title, .. } = &self.tabs[self.active];
                let marks = &mut self.profile.bookmarks;
                if let Some(i) = marks.iter().position(|b| b.url == *url) {
                    marks.remove(i);
                } else if !url.is_empty() {
                    marks.push(Link { url: url.clone(), title: title.clone() });
                }
                self.changed();
            }
            Cmd::Unbookmark { url } => {
                self.profile.bookmarks.retain(|b| b.url != url);
                self.changed();
            }
            Cmd::Set { settings } => {
                self.profile.settings = settings;
                #[cfg(windows)]
                self.apply_ads();
                self.apply_theme();
                for view in self.tabs.iter().filter_map(|t| t.view.as_ref()) {
                    log("rastreadores", native::set_strict_tracking(view, self.profile.settings.strict_tracking));
                }
                self.changed();
            }
            Cmd::Suggest { text } => self.js("suggest", json!(self.profile.suggest(&text))),
            Cmd::History { text } => {
                let text = text.to_lowercase();
                let hit = |l: &&Link| l.url.to_lowercase().contains(&text) || l.title.to_lowercase().contains(&text);
                let list: Vec<_> = self.profile.history.iter().rev().filter(hit).take(200).collect();
                self.js("showHistory", json!(list));
            }
            Cmd::ToggleAds => {
                let host = profile::host(&self.tabs[self.active].url).to_string();
                if host.is_empty() {
                    return;
                }
                let allowed = &mut self.profile.settings.ads_allowed;
                match allowed.iter().position(|h| *h == host) {
                    Some(i) => drop(allowed.remove(i)),
                    None => allowed.push(host),
                }
                #[cfg(windows)]
                self.apply_ads();
                // Sin recargar: podría perderse lo escrito. La interfaz ofrece el botón.
                self.changed();
            }
            Cmd::ClearHistory => {
                self.profile.history.clear();
                self.closed.clear();
                self.unsaved = true;
                self.js("showHistory", json!([]));
            }
            Cmd::ClearData => {
                // El webview de la interfaz comparte perfil con las pestañas normales.
                log("borrar datos", self.ui.clear_all_browsing_data());
            }
            Cmd::FocusUrl => self.focus_url(),
            Cmd::Panel { name } => {
                log("foco", self.ui.focus());
                self.js("togglePanel", json!(name));
            }
            Cmd::Fullscreen => {
                let on = self.window.fullscreen().is_none();
                self.window.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
                self.layout();
            }
            Cmd::Minimize => self.window.set_minimized(true),
            Cmd::Maximize => self.window.set_maximized(!self.window.is_maximized()),
            Cmd::Drag => {
                log("mover", self.window.drag_window());
            }
            Cmd::Resize { edge } => {
                use ResizeDirection::*;
                let edge = match edge.as_str() {
                    "n" => North,
                    "s" => South,
                    "e" => East,
                    "w" => West,
                    "ne" => NorthEast,
                    "nw" => NorthWest,
                    "se" => SouthEast,
                    _ => SouthWest,
                };
                log("redimensionar", self.window.drag_resize_window(edge));
            }
            Cmd::Quit => self.quit = true,
        }
    }

    fn event(&mut self, ev: Ev) {
        match ev {
            Ev::Cmd(cmd) => self.command(cmd),
            Ev::Popup(url, private) => self.open(url, private),
            Ev::Title(id, title) => {
                if let Some(i) = self.index(id) {
                    let tab = &mut self.tabs[i];
                    if !tab.private {
                        self.profile.retitle(&tab.url, &title);
                    }
                    tab.title = title;
                    self.changed();
                }
            }
            Ev::Url(id, url) => {
                if let Some(i) = self.index(id)
                    && url != "about:blank"
                {
                    let tab = &mut self.tabs[i];
                    if !tab.private && url.starts_with("http") {
                        self.profile.visit(&url);
                    }
                    if profile::host(&tab.url) != profile::host(&url) {
                        tab.icon.clear();
                    }
                    tab.url = url;
                    self.changed();
                }
            }
            Ev::Load(id, loading) => {
                if let Some(i) = self.index(id) {
                    let tab = &mut self.tabs[i];
                    tab.loading = loading;
                    #[cfg(windows)]
                    if loading {
                        tab.blocked = 0;
                        if let (Some(view), Some(js)) = (&tab.view, ads::hide_script(&tab.url)) {
                            log("ocultar anuncios", view.evaluate_script(&js));
                        }
                    }
                    self.ui_stale = true;
                }
            }
            #[cfg(windows)]
            Ev::Blocked(id) => {
                if let Some(i) = self.index(id) {
                    self.tabs[i].blocked += 1;
                    self.profile.blocked_total += 1;
                    self.unsaved = true;
                    if i == self.active {
                        self.badge_due.get_or_insert_with(|| Instant::now() + BADGE_DELAY);
                    }
                }
            }
            #[cfg(windows)]
            Ev::Icon(id, icon) => {
                if let Some(i) = self.index(id) {
                    self.tabs[i].icon = icon;
                    self.ui_stale = true;
                }
            }
            Ev::PageFullscreen(id, on) => {
                if on && self.tabs[self.active].id == id {
                    self.page_fullscreen = true;
                    self.window.set_fullscreen(Some(Fullscreen::Borderless(None)));
                } else if !on {
                    self.leave_page_fullscreen();
                }
                self.layout();
            }
            Ev::Sleep(id) => {
                if let Some(i) = self.index(id)
                    && i != self.active
                {
                    self.tabs[i].view = None;
                    self.tabs[i].loading = false;
                    self.ui_stale = true;
                }
            }
        }
    }

    /// Duerme (destruye el webview de) las pestañas ocultas que no suenan ni tienen texto escrito.
    fn sleep_idle(&self) {
        let minutes = self.profile.settings.sleep_minutes as u64;
        if minutes == 0 {
            return;
        }
        for (i, tab) in self.tabs.iter().enumerate() {
            // Una privada pierde su sesión al cerrarse el webview, así que no se duerme.
            if i == self.active || tab.private || tab.hidden_since.elapsed().as_secs() < minutes * 60 {
                continue;
            }
            if let Some(view) = &tab.view
                && !native::is_playing(view)
            {
                let (id, proxy) = (tab.id, self.proxy.clone());
                log("dormir", view.evaluate_script_with_callback(IS_DIRTY_JS, move |dirty| {
                    if dirty == "false" {
                        let _ = proxy.send_event(Ev::Sleep(id));
                    }
                }));
            }
        }
    }

    fn save(&mut self) {
        if !self.unsaved {
            return;
        }
        let keep = |t: &&Tab| !t.private && !t.url.is_empty();
        self.profile.active = self.tabs[..self.active].iter().filter(keep).count();
        self.profile.session = self
            .tabs
            .iter()
            .filter(keep)
            .map(|t| Link { url: t.url.clone(), title: t.title.clone() })
            .collect();
        self.unsaved = log("no se pudo guardar el perfil", self.profile.save(&self.file)).is_none();
    }

    fn refresh_ui(&mut self) {
        if !self.ui_ready || !std::mem::take(&mut self.ui_stale) {
            return;
        }
        #[derive(Serialize)]
        struct TabView<'a> {
            id: u32,
            url: &'a str,
            title: &'a str,
            icon: &'a str,
            loading: bool,
            blocked: u32,
            private: bool,
            asleep: bool,
        }
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .map(|t| TabView {
                id: t.id,
                url: &t.url,
                title: &t.title,
                icon: &t.icon,
                loading: t.loading,
                blocked: t.blocked,
                private: t.private,
                asleep: t.view.is_none() && !t.url.is_empty(),
            })
            .collect();
        let Tab { view, url, private, .. } = &self.tabs[self.active];
        let view = view.as_ref();
        let recent = if url.is_empty() && !private { self.profile.recent() } else { Vec::new() };
        let state = json!({
            "tabs": tabs,
            "ads": cfg!(windows),
            "blocked_total": self.profile.blocked_total,
            "recent": recent,
            "maximized": self.maximized,
            "active": self.tabs[self.active].id,
            "back": view.is_some_and(|v| v.can_go_back().unwrap_or(false)),
            "forward": view.is_some_and(|v| v.can_go_forward().unwrap_or(false)),
            "bookmarks": self.profile.bookmarks,
            "settings": self.profile.settings,
        });
        self.js("update", state);
        if !self.window.is_visible() {
            self.window.set_visible(true);
            // El foco dado con la ventana oculta se pierde: se repite sobre la página o la barra.
            match &self.tabs[self.active].view {
                Some(view) => {
                    log("mostrar", view.set_visible(true));
                    log("foco", view.focus());
                }
                None => self.focus_url(),
            }
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let dir = profile::data_dir();
    fs::create_dir_all(&dir)?;
    // Dos procesos con el mismo perfil se pisarían los datos.
    let lock = fs::File::create(dir.join("lock"))?;
    if lock.try_lock().is_err() {
        eprintln!("Ráfaga ya está abierto con este perfil");
        return Ok(());
    }
    let profile = Profile::load(&dir.join("profile.json"))?;
    let event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    let mut app = Some(App::new(&event_loop, dir, profile)?);

    event_loop.run(move |event, _, flow| {
        let _ = &lock;
        let Some(a) = app.as_mut() else { return };
        match event {
            Event::UserEvent(ev) => a.event(ev),
            Event::WindowEvent { event: WindowEvent::Resized(size), .. } if size.width > 0 => {
                a.layout();
                let maximized = a.window.is_maximized();
                a.ui_stale |= std::mem::replace(&mut a.maximized, maximized) != maximized;
            }
            // Al volver desde otra aplicación, el teclado regresa a la página.
            Event::WindowEvent { event: WindowEvent::Focused(true), .. } => {
                let view = a.tabs[a.active].view.as_ref().unwrap_or(&a.ui);
                log("foco", view.focus());
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => a.quit = true,
            Event::MainEventsCleared => {
                if a.quit {
                    a.save();
                    app = None;
                    *flow = ControlFlow::Exit;
                    return;
                }
                let now = Instant::now();
                if now >= a.next_tick {
                    a.sleep_idle();
                    a.save();
                    a.next_tick = now + TICK;
                }
                a.ui_stale |= a.badge_due.take_if(|t| now >= *t).is_some();
                a.refresh_ui();
                *flow = ControlFlow::WaitUntil(a.badge_due.map_or(a.next_tick, |t| t.min(a.next_tick)));
            }
            _ => {}
        }
    })
}
