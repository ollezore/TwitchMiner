# Drops Miner (Twitch + Kick) на Rust

Одно нативное приложение `drops-miner` с вкладками Twitch и Kick (без веб-интерфейса — UI на [Slint](https://slint.dev) со стилем Material 3). Оба майнера работают одновременно.

| Вкладка | Основа | Вход |
|---|---|---|
| Twitch | [DevilXD/TwitchDropsMiner](https://github.com/DevilXD/TwitchDropsMiner) | вход в браузере → вставить адрес с `#access_token=` (токен Android-клиента) |
| Kick | [Frollir/KickDropsMiner](https://github.com/Frollir/KickDropsMiner) | `cookies.txt` с kick.com или значение cookie `session_token` |

Видео не скачивается: Twitch засчитывает просмотр по запросам к HLS-плейлисту (как в оригинале),
Kick — по событиям `tracking.user.watch.livestream` через вебсокет зрителя.

## Установка

Готовые сборки — на странице [Releases](https://github.com/ollezore/TwitchMiner/releases/latest):

| Система | Файл |
|---|---|
| Windows | `DropsMiner_*_x64-setup.exe` (установщик), `*.msi`, `*-portable.zip` |
| Linux (любой) | `DropsMiner_*_amd64.AppImage` |
| Ubuntu / Debian / Mint | `DropsMiner_*_amd64.deb` |
| Fedora / openSUSE | `DropsMiner-*.x86_64.rpm` |
| Arch / CachyOS / Manjaro | `drops-miner-*.pkg.tar.zst` |
| Flatpak | `DropsMiner_*_x86_64.flatpak` |

Установщики собирает GitHub Actions (`.github/workflows/release.yml`) при пуше тега `vX.Y.Z`.

## Сборка

```
cargo build --release
```

Готовый файл: `target/release/drops-miner.exe`.
Все данные (`settings-twitch.json`, `settings-kick.json`, `auth.json`, `session.json`, `log.txt`, `cache/`) лежат в папке `data` рядом с exe;
если туда писать нельзя (установка в Program Files, /usr/bin, Flatpak) — в `%APPDATA%\drops-miner` или `~/.local/share/drops-miner`.

## Использование

1. Войдите в аккаунт на главной странице.
2. **Настройки → Приоритет игр**: добавьте игры, которые нужно добывать (в режиме «Только приоритет»
   добываются только они), или выберите режим «Скоро закончатся» / «Низкая доступность».
3. Майнер сам выбирает канал, смотрит его, следит за прогрессом и забирает награды.
   Клик по каналу в списке — смотреть его вручную, «Авто» — вернуть автоматический выбор.

Twitch: для кампаний с привязкой аккаунта игры сначала привяжите аккаунт (кнопка «Привязать» в карточке кампании).

## Структура

```
crates/common   настройки, протокол UI <-> бэкенд, загрузка картинок, утилиты
crates/ui       Material 3 интерфейс (ui/*.slint) и его Rust-обвязка
crates/twitch   GQL/PubSub/авторизация Twitch и автомат майнера (библиотека)
crates/kick     REST/вебсокет Kick и автомат майнера (библиотека)
crates/login    встроенное окно входа в Twitch (wry); на Linux — отдельный бинарник drops-miner-login
crates/app      exe: окно с вкладками, запускает оба майнера
packaging/      установщики: NSIS и WiX (Windows), AppImage/deb/rpm, PKGBUILD, Flatpak
```

Проверка внешнего вида без окна (рендер в PNG):
`cargo run -p miner-ui --example preview -- <папка>`

Проверка живых API (без аккаунта):
`cargo test -p twitch-miner -- --ignored` и `cargo test -p kick-miner -- --ignored`
