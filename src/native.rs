//! Lo que wry no expone: atajos globales, URL en vivo, pantalla completa, audio y rastreadores.
use crate::{Cmd, Ev};
use tao::event_loop::EventLoopProxy;
use wry::WebView;

pub type Proxy = EventLoopProxy<Ev>;

const TAB: u32 = 0x09;
const LEFT: u32 = 0x25;
const RIGHT: u32 = 0x27;
const F5: u32 = 0x74;
const F11: u32 = 0x7A;

/// `key` es un código virtual de Windows; en Linux se traduce antes.
fn shortcut(ctrl: bool, shift: bool, alt: bool, key: u32) -> Option<Cmd> {
    let letter = char::from_u32(key).unwrap_or('\0');
    Some(match (ctrl, shift, alt) {
        (false, false, false) if key == F5 => Cmd::Reload,
        (false, false, false) if key == F11 => Cmd::Fullscreen,
        (false, false, true) if key == LEFT => Cmd::Back,
        (false, false, true) if key == RIGHT => Cmd::Forward,
        (true, _, false) if key == TAB => Cmd::Cycle { back: shift },
        (true, false, false) => match letter {
            'T' => Cmd::New { private: false },
            'W' => Cmd::CloseActive,
            'L' => Cmd::FocusUrl,
            'D' => Cmd::Bookmark,
            'H' => Cmd::Panel { name: "history".into() },
            'R' => Cmd::Reload,
            '1'..='9' => Cmd::Nth { n: key as usize - '1' as usize },
            _ => return None,
        },
        (true, true, false) => match letter {
            'T' => Cmd::Reopen,
            'N' => Cmd::New { private: true },
            _ => return None,
        },
        _ => return None,
    })
}

#[cfg(windows)]
mod sys {
    use super::*;
    use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
    use windows::{
        Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT},
        core::{BOOL, Interface, w},
    };
    use wry::WebViewExtWindows;

    pub fn hook_keys(view: &WebView, proxy: Proxy) -> windows::core::Result<()> {
        let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let (mut kind, mut key) = (COREWEBVIEW2_KEY_EVENT_KIND::default(), 0);
            unsafe {
                args.KeyEventKind(&mut kind)?;
                args.VirtualKey(&mut key)?;
                if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                    && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
                {
                    return Ok(());
                }
                let down = |k| GetKeyState(k) < 0;
                let (ctrl, shift, alt) =
                    (down(VK_CONTROL.0 as i32), down(VK_SHIFT.0 as i32), down(VK_MENU.0 as i32));
                if let Some(cmd) = shortcut(ctrl, shift, alt, key) {
                    args.SetHandled(true)?;
                    let _ = proxy.send_event(Ev::Cmd(cmd));
                }
            }
            Ok(())
        }));
        unsafe { view.controller().add_AcceleratorKeyPressed(&handler, &mut 0) }
    }

    pub fn hook_page(view: &WebView, id: u32, proxy: Proxy) -> windows::core::Result<()> {
        hook_keys(view, proxy.clone())?;
        let core = view.webview();
        let (urls, icons, proxy_ads) = (proxy.clone(), proxy.clone(), proxy.clone());
        let on_url = SourceChangedEventHandler::create(Box::new(move |core, _| {
            if let Some(core) = core {
                let mut uri = windows::core::PWSTR::null();
                unsafe { core.Source(&mut uri)? };
                let _ = urls.send_event(Ev::Url(id, take_pwstr(uri)));
            }
            Ok(())
        }));
        let on_full = ContainsFullScreenElementChangedEventHandler::create(Box::new(move |core, _| {
            if let Some(core) = core {
                let mut on = BOOL(0);
                unsafe { core.ContainsFullScreenElement(&mut on)? };
                let _ = proxy.send_event(Ev::PageFullscreen(id, on.as_bool()));
            }
            Ok(())
        }));
        let on_icon = FaviconChangedEventHandler::create(Box::new(move |core, _| {
            if let Some(core) = core {
                let mut uri = windows::core::PWSTR::null();
                unsafe { core.cast::<ICoreWebView2_15>()?.FaviconUri(&mut uri)? };
                let _ = icons.send_event(Ev::Icon(id, take_pwstr(uri)));
            }
            Ok(())
        }));
        let (env, blocked) = (view.environment(), proxy_ads);
        let on_request = WebResourceRequestedEventHandler::create(Box::new(move |core, args| {
            let (Some(core), Some(args)) = (core, args) else { return Ok(()) };
            let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
            let [mut url, mut page, mut method] = [windows::core::PWSTR::null(); 3];
            unsafe {
                args.ResourceContext(&mut context)?;
                let kind = match context {
                    // Los documentos nunca se bloquean: el usuario vería una página en blanco.
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => return Ok(()),
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => "image",
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => "stylesheet",
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => "font",
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA => "media",
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING => "ping",
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST
                    | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH => "xmlhttprequest",
                    _ => "other",
                };
                let request = args.Request()?;
                request.Uri(&mut url)?;
                request.Method(&mut method)?;
                core.Source(&mut page)?;
                if crate::ads::blocks(&take_pwstr(url), &take_pwstr(page), kind, &take_pwstr(method)) {
                    args.SetResponse(&env.CreateWebResourceResponse(None, 403, w!("Blocked"), w!(""))?)?;
                    let _ = blocked.send_event(Ev::Blocked(id));
                }
            }
            Ok(())
        }));
        unsafe {
            core.cast::<ICoreWebView2_22>()?.AddWebResourceRequestedFilterWithRequestSourceKinds(
                w!("http*"),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
            )?;
            core.cast::<ICoreWebView2_15>()?.add_FaviconChanged(&on_icon, &mut 0)?;
            core.add_WebResourceRequested(&on_request, &mut 0)?;
            core.add_SourceChanged(&on_url, &mut 0)?;
            core.add_ContainsFullScreenElementChanged(&on_full, &mut 0)
        }
    }

    pub fn set_strict_tracking(view: &WebView, strict: bool) -> windows::core::Result<()> {
        let level = if strict {
            COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_STRICT
        } else {
            COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BALANCED
        };
        unsafe {
            view.webview()
                .cast::<ICoreWebView2_13>()?
                .Profile()?
                .cast::<ICoreWebView2Profile3>()?
                .SetPreferredTrackingPreventionLevel(level)
        }
    }

    pub fn is_playing(view: &WebView) -> bool {
        let mut on = BOOL(0);
        // Ante la duda se considera que suena, para no cortar nada.
        let ok = view
            .webview()
            .cast::<ICoreWebView2_8>()
            .and_then(|w| unsafe { w.IsDocumentPlayingAudio(&mut on) });
        ok.is_err() || on.as_bool()
    }

    pub fn set_background(view: &WebView, background: bool) {
        let level = if background { wry::MemoryUsageLevel::Low } else { wry::MemoryUsageLevel::Normal };
        let _ = view.set_memory_usage_level(level);
    }

    pub fn set_theme(view: &WebView, theme: &str) {
        let _ = view.set_theme(match theme {
            "light" => wry::Theme::Light,
            "dark" => wry::Theme::Dark,
            _ => wry::Theme::Auto,
        });
    }
}

#[cfg(target_os = "linux")]
mod sys {
    use super::*;
    use gtk::{gdk, glib, prelude::*};
    use webkit2gtk::{WebViewExt, WebsiteDataManagerExt};
    use wry::WebViewExtUnix;

    pub fn hook_window(window: &gtk::ApplicationWindow, proxy: Proxy) {
        window.connect_key_press_event(move |_, ev| {
            use gdk::keys::constants as k;
            let key = match ev.keyval() {
                x if x == k::Tab || x == k::ISO_Left_Tab => TAB,
                x if x == k::Left => LEFT,
                x if x == k::Right => RIGHT,
                x if x == k::F5 => F5,
                x if x == k::F11 => F11,
                x => x.to_unicode().map_or(0, |c| c.to_ascii_uppercase() as u32),
            };
            let m = ev.state();
            let has = |f| m.contains(f);
            match shortcut(
                has(gdk::ModifierType::CONTROL_MASK),
                has(gdk::ModifierType::SHIFT_MASK),
                has(gdk::ModifierType::MOD1_MASK),
                key,
            ) {
                Some(cmd) => {
                    let _ = proxy.send_event(Ev::Cmd(cmd));
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        });
    }

    pub fn hook_page(view: &WebView, id: u32, proxy: Proxy) -> wry::Result<()> {
        let web = view.webview();
        let urls = proxy.clone();
        web.connect_uri_notify(move |w| {
            if let Some(uri) = w.uri() {
                let _ = urls.send_event(Ev::Url(id, uri.to_string()));
            }
        });
        let leave = proxy.clone();
        web.connect_enter_fullscreen(move |_| {
            let _ = proxy.send_event(Ev::PageFullscreen(id, true));
            false
        });
        web.connect_leave_fullscreen(move |_| {
            let _ = leave.send_event(Ev::PageFullscreen(id, false));
            false
        });
        Ok(())
    }

    pub fn set_strict_tracking(view: &WebView, strict: bool) -> wry::Result<()> {
        if let Some(data) = view.webview().website_data_manager() {
            data.set_itp_enabled(strict);
        }
        Ok(())
    }

    pub fn is_playing(view: &WebView) -> bool {
        view.webview().is_playing_audio()
    }

    pub fn set_background(_: &WebView, _: bool) {}

    pub fn set_theme(_: &WebView, theme: &str) {
        if let Some(s) = gtk::Settings::default() {
            match theme {
                "system" => s.reset_property("gtk-application-prefer-dark-theme"),
                t => s.set_gtk_application_prefer_dark_theme(t == "dark"),
            }
        }
    }
}

pub use sys::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts() {
        let c = |c: char| c as u32;
        assert!(matches!(shortcut(true, false, false, c('T')), Some(Cmd::New { private: false })));
        assert!(matches!(shortcut(true, true, false, c('T')), Some(Cmd::Reopen)));
        assert!(matches!(shortcut(true, true, false, TAB), Some(Cmd::Cycle { back: true })));
        assert!(matches!(shortcut(true, false, false, c('3')), Some(Cmd::Nth { n: 2 })));
        assert!(matches!(shortcut(false, false, true, LEFT), Some(Cmd::Back)));
        // AltGr llega como Ctrl+Alt: no debe disparar atajos al escribir @ o €.
        assert!(shortcut(true, false, true, c('2')).is_none());
        assert!(shortcut(false, false, false, c('T')).is_none());
    }
}
