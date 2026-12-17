# Ambylight

Ambient-подсветка монитора: демон захватывает экран (X11/Wayland), вычисляет
цвета зон и отправляет их на ESP32-C6, который управляет адресной лентой
(WS2812/SK6812). Опционально — TFT-экран и физические кнопки на плате.

## Структура

- `crates/protocol` — общий `no_std`-крейт: wire-протокол v2, CRC16, кодеки.
- `crates/core` — бизнес-логика: конфиг, валидация, режимы, state machine.
- `crates/strip-logic` — чистые расчёты ленты (chain/reverse, ток, позиции).
- `crates/daemon` — демон (API, захват экрана, серийный линк) и CLI-клиент.
- `crates/firmware` — прошивка ESP32-C6 (ESP-IDF, `esp-idf-hal`/`esp-idf-svc`).
- `scripts/` — udev-правило, systemd user unit, инсталлятор.
- `docs/` — протокол (`protocol-v2.md`), конфиг, производительность, железо.

План и обязательные правила — в `PLAN.md` и `AGENTS.md`.

## Сборка

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Прошивка собирается отдельно (вне workspace, свой toolchain):

```bash
cd crates/firmware
cargo build --release --target riscv32imac-esp-espidf
```

## Прошивка ESP32-C6

```bash
espflash flash --monitor crates/firmware/target/riscv32imac-esp-espidf/release/ambylight-firmware.bin
```

Пины, питание и чек-лист проверки — в `docs/hardware.md`.

## Конфиг

`~/.config/ambylight/config.toml` (XDG; на Windows — папка с `.exe`).
Полное описание полей — `docs/config.md`; пример — там же в §2. Минимальный
конфиг можно не создавать: валидируются все значения по умолчанию.

## Запуск

```bash
cargo run -p ambylight-daemon        # демон (foreground)
ambylight status                     # состояние демона и моста
ambylight mode set 1 ambilight       # сменить режим ленты
```

CLI — тонкий клиент над API демона; вся логика в `core`.

## Автозапуск

### Linux

`scripts/install-linux.sh` ставит демона в `~/.local/bin`, включает systemd
user unit (стартует вместе с графической сессией) и udev-правило для моста:

```bash
scripts/install-linux.sh
```

После этого достаточно войти в сессию — демон подключится к плате сам,
переподключится при переподключении USB и подхватит правки конфига по SIGHUP.

### Windows

Демон на Windows ещё не реализован (API — named pipe, в планах v0.3);
логика путей конфига описана в `docs/config.md` §1.

## Документация

| Документ | О чём |
|---|---|
| `docs/protocol-v2.md` | wire-протокол v2 (актуальный) |
| `docs/config.md` | формат конфига, defaults, валидация |
| `docs/hardware.md` | пины, питание, udev, чек-лист железа |
| `docs/performance.md` | бюджеты и замеры |
| `CHANGELOG.md` | история релизов |
