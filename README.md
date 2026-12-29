# Ráfaga

Navegador ligero para Windows y Linux. Rust + [wry](https://github.com/tauri-apps/wry)/[tao](https://github.com/tauri-apps/tao)
(la base de Tauri) sobre el motor del sistema: WebView2 (Chromium) en Windows y WebKitGTK en Linux.

## Compilar

**Windows** (toolchain `gnu`): el ejecutable necesita `WebView2Loader.dll` al lado.

```sh
cargo build --release
cp target/release/build/webview2-com-sys/*/out/x64/WebView2Loader.dll target/release/
```

**Linux** (Debian/Ubuntu):

```sh
sudo apt install build-essential pkg-config libgtk-3-dev libwebkit2gtk-4.1-dev libdbus-1-dev
cargo build --release
```

Pruebas: `cargo test`.

## Atajos

| | |
|---|---|
| Ctrl+T / Ctrl+Mayús+N | pestaña nueva / privada |
| Ctrl+W / Ctrl+Mayús+T | cerrar / reabrir |
| Ctrl+Tab, Ctrl+1…9 | cambiar de pestaña |
| Ctrl+L, Ctrl+D, Ctrl+H | dirección, favorito, historial |
| Alt+←/→, Ctrl+R, F11 | atrás/adelante, recargar, pantalla completa |

## Estructura

- `src/main.rs`: ventana, pestañas y órdenes.
- `src/native.rs`: lo específico de cada sistema.
- `src/ads.rs`: bloqueador de anuncios (de momento solo en Windows).
- `src/profile.rs`: ajustes, favoritos, historial y sesión.
- `src/ui.html`: toda la interfaz.

Los datos están en `%LOCALAPPDATA%\rafaga` o `~/.local/share/rafaga` (se cambia con `RAFAGA_DATA`).
Si un CSS propio rompe la interfaz, vacía `settings.css` en `profile.json` con el navegador cerrado.
