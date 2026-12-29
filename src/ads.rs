//! Bloqueador de anuncios. Motor `adblock` (el de Brave) con las listas de EasyList.
use crate::profile::host;
use adblock::{Engine, lists::{FilterSet, ParseOptions}, request::Request};
use std::{
    env, fs, io,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    sync::RwLock,
    time::Duration,
};

const LISTS: [&str; 3] = [
    "https://easylist.to/easylist/easylist.txt",
    "https://easylist.to/easylist/easyprivacy.txt",
    "https://easylist-downloads.adblockplus.org/easylistspanish.txt",
];
const MAX_AGE: Duration = Duration::from_secs(4 * 24 * 3600);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static ENGINE: RwLock<Option<Engine>> = RwLock::new(None);
/// Sitios donde el usuario permite anuncios; `None` si el bloqueador está apagado.
static ALLOWED: RwLock<Option<Vec<String>>> = RwLock::new(None);

pub fn configure(enabled: bool, allowed: &[String]) {
    *ALLOWED.write().unwrap() = enabled.then(|| allowed.to_vec());
}

fn active_on(page: &str) -> bool {
    ALLOWED.read().unwrap().as_ref().is_some_and(|a| !a.iter().any(|h| h == host(page)))
}

fn download(url: &str) -> io::Result<String> {
    // curl viene con Windows; ruta absoluta para no ejecutar otro `curl.exe` que haya cerca.
    let root = env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    let out = Command::new(root.join(r"System32\curl.exe"))
        .args(["-fsSL", "--proto", "=https", "--max-time", "60", "--max-filesize", "20000000", url])
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() || !text.starts_with("[Adblock") {
        return Err(io::Error::other(format!("{url}: {}", String::from_utf8_lossy(&out.stderr))));
    }
    Ok(text.into_owned())
}

fn update(cache: &Path) -> io::Result<()> {
    let mut set = FilterSet::new(false);
    for url in LISTS {
        set.add_filter_list(download(url)?, ParseOptions::default());
    }
    let engine = Engine::new_with_filter_set(set);
    let tmp = cache.with_extension("tmp");
    fs::write(&tmp, engine.serialize())?;
    fs::rename(tmp, cache)?;
    *ENGINE.write().unwrap() = Some(engine);
    Ok(())
}

/// Carga las reglas ya compiladas y, si faltan o son viejas, las descarga. Va en un hilo aparte.
pub fn load(cache: &Path) {
    if let Ok(bytes) = fs::read(cache) {
        let mut engine = Engine::new_with_filter_set(FilterSet::new(false));
        if engine.deserialize(&bytes).is_ok() {
            *ENGINE.write().unwrap() = Some(engine);
        }
    }
    let age = fs::metadata(cache).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    if (ENGINE.read().unwrap().is_none() || age.is_none_or(|a| a > MAX_AGE))
        && let Err(e) = update(cache)
    {
        eprintln!("listas de anuncios: {e}");
    }
}

pub fn blocks(url: &str, page: &str, kind: &str, method: &str) -> bool {
    active_on(page)
        && ENGINE.read().unwrap().as_ref().is_some_and(|engine| {
            Request::new(url, page, kind, method)
                .is_ok_and(|r| engine.check_network_request(&r).should_block())
        })
}

/// Script que oculta los huecos de anuncios propios de `page`.
pub fn hide_script(page: &str) -> Option<String> {
    if !active_on(page) {
        return None;
    }
    let selectors = ENGINE.read().unwrap().as_ref()?.url_cosmetic_resources(page).hide_selectors;
    // Regla a regla: un selector no admitido no debe anular los demás.
    (!selectors.is_empty()).then(|| {
        format!(
            "{{const s=new CSSStyleSheet;for(const q of {})try{{s.insertRule(q+'{{display:none!important}}')}}catch{{}}document.adoptedStyleSheets.push(s)}}",
            serde_json::json!(selectors)
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocking_exceptions_and_hiding() {
        let mut set = FilterSet::new(false);
        set.add_filter_list(
            "||ads.test^$third-party\n@@||ads.test/ok.js\nnews.test##.promo".into(),
            ParseOptions::default(),
        );
        *ENGINE.write().unwrap() = Some(Engine::new_with_filter_set(set));
        let page = "https://news.test/a";
        configure(true, &[]);
        assert!(blocks("https://ads.test/x.js", page, "script", "GET"));
        assert!(!blocks("https://ads.test/ok.js", page, "script", "GET"));
        assert!(!blocks("https://cdn.test/x.js", page, "script", "GET"));
        assert!(hide_script(page).unwrap().contains(".promo"));
        configure(true, &["news.test".into()]);
        assert!(!blocks("https://ads.test/x.js", page, "script", "GET"));
        assert!(hide_script(page).is_none());
        configure(false, &[]);
        assert!(!blocks("https://ads.test/x.js", page, "script", "GET"));
    }
}
