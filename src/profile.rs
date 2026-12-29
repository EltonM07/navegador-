//! Datos del usuario: ajustes, favoritos, historial y sesión, en un único JSON.
use serde::{Deserialize, Serialize};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

const MAX_HISTORY: usize = 5000;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    pub theme: String,
    /// Vacío: el color propio del tema.
    pub accent: String,
    pub layout: String,
    pub collapsed: bool,
    pub density: String,
    pub radius: u8,
    pub font: String,
    pub background: String,
    pub css: String,
    pub search: String,
    pub sleep_minutes: u32,
    pub strict_tracking: bool,
    pub restore: bool,
    pub block_ads: bool,
    pub ads_allowed: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            accent: String::new(),
            layout: "left".into(),
            collapsed: false,
            density: "normal".into(),
            radius: 10,
            font: String::new(),
            background: String::new(),
            css: String::new(),
            search: "https://duckduckgo.com/?q=%s".into(),
            sleep_minutes: 10,
            // En Windows no admite excepciones por sitio; de eso ya se encarga el bloqueador.
            strict_tracking: !cfg!(windows),
            restore: true,
            block_ads: true,
            ads_allowed: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Link {
    pub url: String,
    pub title: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Profile {
    pub settings: Settings,
    pub bookmarks: Vec<Link>,
    /// Del más antiguo al más reciente.
    pub history: Vec<Link>,
    pub session: Vec<Link>,
    pub active: usize,
    pub blocked_total: u64,
}

pub fn data_dir() -> PathBuf {
    let var = |k| env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(dir) = var("RAFAGA_DATA") {
        return dir;
    }
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|h| h.join(".local/share")))
    };
    base.unwrap_or_else(env::temp_dir).join("rafaga")
}

impl Profile {
    pub fn load(file: &Path) -> io::Result<Self> {
        let text = match fs::read(file) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        match serde_json::from_slice::<Self>(&text) {
            Ok(mut p) => {
                // Era el valor de fábrica de la 0.1: ahora cada tema trae su color.
                if p.settings.accent == "#ff6b3d" {
                    p.settings.accent.clear();
                }
                Ok(p)
            }
            Err(e) => {
                // Se aparta el archivo dañado para no sobrescribir los datos del usuario.
                eprintln!("perfil dañado ({e}); copia en profile.json.bad");
                fs::rename(file, file.with_extension("json.bad"))?;
                Ok(Self::default())
            }
        }
    }

    pub fn save(&self, file: &Path) -> io::Result<()> {
        let tmp = file.with_extension("json.tmp");
        let mut out = fs::File::create(&tmp)?;
        io::Write::write_all(&mut out, &serde_json::to_vec(self)?)?;
        out.sync_all()?;
        fs::rename(tmp, file)
    }

    pub fn visit(&mut self, url: &str) {
        let title = match self.history.iter().position(|l| l.url == url) {
            Some(i) => self.history.remove(i).title,
            None => String::new(),
        };
        self.history.push(Link { url: url.into(), title });
        if self.history.len() > MAX_HISTORY {
            self.history.remove(0);
        }
    }

    pub fn retitle(&mut self, url: &str, title: &str) {
        if let Some(l) = self.history.iter_mut().rev().find(|l| l.url == url) {
            l.title = title.into();
        }
    }

    /// Últimas páginas visitadas, una por sitio y sin los favoritos.
    pub fn recent(&self) -> Vec<&Link> {
        let mut found: Vec<&Link> = Vec::new();
        for l in self.history.iter().rev() {
            if found.len() == 6 {
                break;
            }
            if !self.bookmarks.iter().chain(found.iter().copied()).any(|f| host(&f.url) == host(&l.url)) {
                found.push(l);
            }
        }
        found
    }

    pub fn suggest(&self, text: &str) -> Vec<&Link> {
        let words: Vec<_> = text.split_whitespace().map(str::to_lowercase).collect();
        let mut found: Vec<&Link> = Vec::new();
        for l in self.bookmarks.iter().chain(self.history.iter().rev()) {
            let hay = format!("{} {}", l.url, l.title).to_lowercase();
            if words.iter().all(|w| hay.contains(w)) && !found.iter().any(|f| f.url == l.url) {
                found.push(l);
                if found.len() == 8 {
                    break;
                }
            }
        }
        found
    }
}

/// Host de una URL ya normalizada por el motor web.
pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or("", |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    if host.starts_with('[') { host } else { host.split(':').next().unwrap_or("") }
}

/// Convierte lo escrito en la barra en una URL, o en una búsqueda si no lo parece.
pub fn to_url(text: &str, search: &str) -> String {
    let text = text.trim();
    let lower = text.to_lowercase();
    if !text.contains(char::is_whitespace) {
        // Lista cerrada: `javascript:` y `data:` acaban como búsqueda, nunca se ejecutan.
        if ["http://", "https://", "file://"].iter().any(|s| lower.starts_with(s)) {
            return text.into();
        }
        let host = lower.split(['/', '?', '#']).next().unwrap_or("");
        let (name, port) = host.split_once(':').unwrap_or((host, "0"));
        let valid = port.parse::<u16>().is_ok()
            && name.chars().all(|c| c.is_alphanumeric() || c == '.' || c == '-');
        let ip = name.parse::<std::net::Ipv4Addr>().is_ok();
        if valid && (name == "localhost" || ip) {
            return format!("http://{text}");
        }
        let tld = name.rsplit('.').next().unwrap_or("");
        if valid && name.contains('.') && !name.starts_with('.') && tld.len() > 1
            && !tld.chars().any(|c| c.is_ascii_digit())
        {
            return format!("https://{text}");
        }
    }
    let mut query = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            query.push(b as char);
        } else {
            query.push_str(&format!("%{b:02X}"));
        }
    }
    search.replace("%s", &query)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omnibox() {
        let go = |t| to_url(t, "https://s/?q=%s");
        assert_eq!(go("example.com/a?b"), "https://example.com/a?b");
        assert_eq!(go(" HTTPS://x.y "), "HTTPS://x.y");
        assert_eq!(go("localhost:3000/a"), "http://localhost:3000/a");
        assert_eq!(go("192.168.1.1"), "http://192.168.1.1");
        assert_eq!(go("javascript:alert(1)"), "https://s/?q=javascript%3Aalert%281%29");
        assert_eq!(go("qué es rust"), "https://s/?q=qu%C3%A9%20es%20rust");
        assert_eq!(go("3.14"), "https://s/?q=3.14");
        assert_eq!(go("rust"), "https://s/?q=rust");
        assert_eq!(go("a@b.com"), "https://s/?q=a%40b.com");
    }

    #[test]
    fn hosts() {
        assert_eq!(host("https://u:p@a.com:80/x@b.com"), "a.com");
        assert_eq!(host("http://b.com?q=1"), "b.com");
        assert_eq!(host("about:blank"), "");
    }

    #[test]
    fn history_and_suggestions() {
        let mut p = Profile::default();
        p.visit("https://a.com");
        p.retitle("https://a.com", "Alfa");
        p.visit("https://b.com");
        p.visit("https://a.com");
        assert_eq!(p.history.len(), 2);
        assert_eq!(p.history[1].title, "Alfa");
        assert_eq!(p.suggest("ALFA a.com").len(), 1);
        assert!(p.suggest("nada").is_empty());
        p.visit("https://a.com/otra");
        assert_eq!(p.recent().iter().map(|l| &*l.url).collect::<Vec<_>>(), ["https://a.com/otra", "https://b.com"]);
        p.bookmarks.push(Link { url: "https://b.com/x".into(), title: String::new() });
        assert_eq!(p.recent().len(), 1);
    }

    #[test]
    fn damaged_profile_is_kept() {
        let dir = env::temp_dir().join(format!("rafaga-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("profile.json");
        let mut p = Profile::default();
        p.visit("https://a.com");
        p.save(&file).unwrap();
        assert_eq!(Profile::load(&file).unwrap().history, p.history);
        fs::write(&file, "{roto").unwrap();
        assert!(Profile::load(&file).unwrap().history.is_empty());
        assert_eq!(fs::read(dir.join("profile.json.bad")).unwrap(), b"{roto");
        fs::remove_dir_all(dir).unwrap();
    }
}
